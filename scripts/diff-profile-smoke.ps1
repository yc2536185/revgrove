#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int] $TimeoutSeconds=60
)

# Private desktops and disposable repositories from the standard checkout
# probe. No user checkout, interactive clipboard or external transport.
. "$PSScriptRoot\checkout-probe.ps1" -Suite diff-profile -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='DiffProfile'
$report.Windows=[ordered]@{}
$data=Join-Path $run 'data'
$session=Join-Path $data 'session.json'
$otherParent=Join-Path $sample 'unrelated'
$other=Join-Path $otherParent ([IO.Path]::GetFileName($repo))
$patch=Join-Path $run '原始差异.patch'
$phase='fixture'
$live=$false
$profileMarkers='diff-profile-unset','diff-profile-current','diff-profile-other',
    'diff-profile-readonly','diff-profile-save','diff-profile-clear','diff-reset','diff-full-exit'

function Get-ProfileFrame(
    [string[]]$With,[string[]]$Without=@(),[string]$Focused=''
) {
    $sampled=@{Last=''}
    Wait-CheckoutCondition "$phase painted [$With] without [$Without]" {
        $previous=$sampled.Last
        $sampled.Last=''
        if ($null -eq $probe.WindowMs) {return $false}
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if (!$frame.Count) {return $false}
        foreach ($name in $Without) {if ($frame.Contains($name)) {return $false}}
        $client=$probe.ClientSizeDips()
        $sig=$client -join ','
        foreach ($name in $With) {
            $box=$frame[$name]
            if (!$box -or $box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4 -or
                $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {return $false}
            $sig+='/'+($box -join ',')
        }
        if ($Focused) {
            $field=$frame[$Focused]
            $handler=$frame['text-input-ready']
            if (!$field -or !$handler -or $handler[2] -le 0 -or $handler[3] -le 0 -or
                [math]::Abs($handler[0]-$field[0])+2 -ge $field[2]/2 -or
                [math]::Abs($handler[1]-$field[1])+2 -ge $field[3]/2) {return $false}
            $sig+='/'+($handler -join ',')
        }
        $sampled.Last=$sig
        if ($sig -cne $previous) {return $false}
        $sampled.Frame=$frame
        return $true
    }
    return $sampled.Frame
}

function Wait-ProfileEvent([string]$Expected,[int]$Offset) {
    Wait-CheckoutCondition "$phase received $Expected" {
        $records=[RevGroveProbe]::ReadRecords($events)
        for ($i=$Offset; $i -lt $records.Count; $i++) {
            $eventName=($records[$i] -split [char]9)[-1]
            if ($eventName -ceq $Expected -or
                ($Expected.StartsWith('diff-options-ready ') -and $eventName.StartsWith($Expected) -and $eventName.EndsWith(' partial=false'))) {return $true}
            if ($eventName -cmatch '^(diff-profile-|diff-options-ready |patch-failed|write-|error |checkout-unavailable)') {
                throw "$phase expected $Expected but received $eventName. Inspect $run"
            }
        }
        return $false
    }
}

function Invoke-ProfileClick(
    [string]$Control,[string]$Expected='',[string[]]$With=@(),[string[]]$Without=@(),[string]$Focused=''
) {
    if ($Control -in 'patch-path','patch-submit','patch-close') {
        $With+='patch-close','patch-current','patch-submit'
        $Without+='patch-confirm','patch-worktree','patch-index','patch-lines'
    } else {
        $Without+='patch-close','patch-submit','patch-confirm','plan-cancel','dismiss-palette','commit-info'
    }
    $ui=Get-ProfileFrame (@($Control)+$With) $Without $Focused
    $box=$ui[$Control]
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    $probe.Click($box[0],$box[1],$false)
    $report.Clicks.Add("$phase/$Control")
    if ($Expected) {Wait-ProfileEvent $Expected $offset}
}

function Assert-ProfileView(
    [ValidateSet('unset','current','other')][string]$State,[int]$Lines,[switch]$Temporary
) {
    $needed=@("diff-profile-$State","diff-context-current-$Lines",'diff-settings','diff-cr')
    if ($Lines -ne 3) {$needed+='diff-reset'}
    if ($Lines -eq 500000) {$needed+='diff-full-exit'}
    if ($Temporary) {$needed+='diff-profile-readonly'}
    else {
        if ($State -ne 'unset') {$needed+='diff-profile-clear'}
        if ($State -ne 'current' -and $Lines -ne 500000) {$needed+='diff-profile-save'}
    }
    $missing=@($profileMarkers | Where-Object {$_ -notin $needed})+@('patch-close','plan-cancel','diff-loading')
    $null=Get-ProfileFrame $needed $missing
}

function Assert-ProfileBook([int]$Count) {
    $book=[RevGroveProbe]::ReadShared($session) | ConvertFrom-Json -AsHashtable
    if (!$Count) {
        Test-CheckoutValue ($book.Contains('diff_profiles')) $false "$phase has no saved Diff profiles"
        return
    }
    $entries=$book.diff_profiles
    Test-CheckoutValue $entries.Count $Count "$phase exact profile count"
    $owner=@($entries.Keys)[0]
    Test-CheckoutValue ($owner -cmatch '^[a-f0-9]{64}$') $true 'owner is a digest'
    $reading=$entries[$owner]
    Test-CheckoutValue (($reading.Keys | Sort-Object) -join ',') 'ignore_cr_at_eol,ignore_whitespace,unified' 'only the three reading options are saved'
    Test-CheckoutValue $reading.unified 4 'four context lines'
    Test-CheckoutValue $reading.ignore_cr_at_eol $true 'ignore CR at EOL'
    Test-CheckoutValue $reading.ignore_whitespace $true 'ignore space changes and blank lines'
    Test-CheckoutValue (($book.library | ConvertTo-Json -Depth 16).Contains($owner)) $false 'profile is outside workspace data'
}

function Assert-ProfileRead([int]$Lines,[bool]$Filtered) {
    # Git Trace2 confirms the reader actually used the displayed options.
    # Raw exports deliberately use a different command without this marker.
    $latest=$null
    foreach ($record in [RevGroveProbe]::ReadRecords($trace)) {
        if (!$record.EndsWith('}') -or !$record.Contains('"event":"start"') -or !$record.Contains('--submodule=short')) {continue}
        $argv=($record|ConvertFrom-Json -AsHashtable).argv
        if ($argv -ccontains '--patch' -and $argv -ccontains 'tracked.txt') {$latest=$argv}
    }
    if (!$latest) {throw "No Git patch read for $phase"}
    Test-CheckoutValue ($latest -ccontains "--unified=$Lines") $true "$phase Git context $Lines"
    foreach ($arg in '--ignore-cr-at-eol','--ignore-space-change','--ignore-blank-lines') {
        Test-CheckoutValue ($latest -ccontains $arg) $Filtered "$phase Git $arg"
    }
}

function Start-ProfileWindow(
    [string]$Name,[string]$RootPath,[ValidateSet('normal','readonly','separate','demo')][string]$Mode='normal'
) {
    if ($live) {throw 'The previous fixture is still running.'}
    if ($report.Windows.Count) {$script:probe=[RevGroveProbe]::new()}
    $script:phase=$Name
    $script:layout=Join-Path $run "$Name.layout.json"
    $script:events=Join-Path $run "$Name.tsv"
    $script:trace=Join-Path $run "$Name.git.jsonl"
    $info=New-CheckoutProcess $exe
    $info.Environment['REVGROVE_DATA_DIR']=$data
    $info.Environment['REVGROVE_TIMINGS']=$events
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
    $script:live=$true
    if ($Mode -eq 'separate') {$probe.StartDetached($info,$RootPath,$false,'')}
    elseif ($Mode -eq 'demo') {$probe.Start($info,'--demo')}
    else {$probe.Start($info,$RootPath,($Mode -eq 'readonly'))}
    Wait-CheckoutCondition "$phase private window" {$null -ne $probe.WindowMs}
    $probe.Resize([int](1460*$probe.PixelScale()),[int](980*$probe.PixelScale()))
    Wait-ProfileEvent 'diff-ready' 0
    if ($Mode -eq 'demo') {
        $null=Get-ProfileFrame @('diff-focus','commit-0') ($profileMarkers+'diff-settings')
        return
    }
    Wait-ProfileEvent 'history-complete' 0
    Invoke-ProfileClick 'diff-settings' -With 'commit-0','file-0','diff-first-change' -Without 'diff-cr'
}

function Test-ProfileGitRead([string[]]$Argv) {
    # Match the fixed Windows command prefix from revgrove-git/process.rs. Never
    # accept a second command or extra configuration before the subcommand.
    $prefix=@('git.exe','-c','core.longpaths=true','--no-pager','--no-optional-locks','--literal-pathspecs',
        '-c','core.fsmonitor=false','-c','core.quotepath=false','-c','color.ui=false')
    if (!$Argv -or $Argv.Count -le $prefix.Count) {return $false}
    for ($i=0; $i -lt $prefix.Count; $i++) {
        if (![string]::Equals($Argv[$i],$prefix[$i],[StringComparison]::Ordinal)) {return $false}
    }
    $verb=$Argv[$prefix.Count]
    if ($verb -ceq 'apply') {
        # patch_export.rs verifies paths by streaming the patch to numstat.
        # Git's --apply can re-enable writes alongside --numstat, so require
        # every argument in its original position, including the stdin dash.
        $exact=@('apply','--numstat','-z','--binary','-p1','-')
    } elseif ($verb -ceq 'worktree') {
        $exact=@('worktree','list','--porcelain','-z')
    } elseif ($verb -ceq 'hash-object') {
        $exact=@('hash-object','--no-filters','--','tracked.txt')
    } else {
        # Only the local inspection commands needed by these windows.
        if ($verb -cnotin 'rev-parse','status','for-each-ref','log','diff','diff-tree','check-attr',
            'ls-files','ls-tree','cat-file','rev-list','show-ref') {return $false}
        return !($Argv -cmatch '^(add|apply|commit|reset|restore|update-ref|switch|checkout|fetch|pull|push|clone|worktree)$') -and
            !($Argv -cmatch '^--(output|ext-diff|textconv|filters)(=|$)')
    }
    if ($Argv.Count -ne $prefix.Count+$exact.Count) {return $false}
    for ($i=0; $i -lt $exact.Count; $i++) {
        if (![string]::Equals($Argv[$prefix.Count+$i],$exact[$i],[StringComparison]::Ordinal)) {return $false}
    }
    return $true
}

function Assert-ProfileTraceGuard {
    # Synthetic vectors only. No Git process is started by these checks.
    $prefix=@('git.exe','-c','core.longpaths=true','--no-pager','--no-optional-locks','--literal-pathspecs',
        '-c','core.fsmonitor=false','-c','core.quotepath=false','-c','color.ui=false')
    $stats=@('apply','--numstat','-z','--binary','-p1')
    if (!(Test-ProfileGitRead ($prefix+$stats+'-'))) {throw 'Export statistics command not recognized.'}
    foreach ($extra in '--apply','--index','--cached','--3way','--unsafe-paths','--reject','--build-fake-ancestor=other') {
        if ((Test-ProfileGitRead ($prefix+$stats+$extra+'-')) -or
            (Test-ProfileGitRead ($prefix+$stats+'-'+$extra))) {throw "Unexpected apply option accepted ($extra)."}
    }
    foreach ($bad in @(
        ($prefix+@('apply','-')),
        ($prefix+@('apply','--numstat','--apply','--binary','-p1','-')),
        ($prefix+@('apply','--index','-z','--binary','-p1','-')),
        ($prefix+@('apply','--numstat','-z','--binary','-p0','-')),
        ($prefix+$stats+'other.patch'),
        ($prefix+@('-c','core.other=true')+$stats+'-'),
        ($prefix+@('fetch','--numstat')),
        ($prefix+@('push','origin')),
        ($prefix+@('ls-remote','origin')),
        ($prefix+@('update-ref','refs/heads/other')),
        ($prefix+@('hash-object','-w','--','tracked.txt')),
        ($prefix+@('worktree','remove','list')),
        ($prefix+@('diff','--output=other.patch'))
    )) {
        if (Test-ProfileGitRead $bad) {throw 'An out-of-scope command passed the Diff profile trace guard.'}
    }
}

function Stop-ProfileWindow {
    if (!$live) {return}
    try {
        $report.ExitCode=Close-CheckoutPhase $phase
        $report.Windows[$phase]=$report.ExitCode
    } finally {
        $probe.Dispose()
        $script:live=$false
        $report.Forced=$probe.Forced
        if ($probe.Forced) {throw "Forced exit during $phase"}
    }
    if ([RevGroveProbe]::ReadRecords($events) -match '\t(?:write-|plan-confirmed|patch-applied|patch-restored)') {
        throw "Unexpected Git write attempt during $phase"
    }
    if ($phase -eq 'demo' -and !(Test-Path -LiteralPath $trace)) {return}
    $statistics=0
    foreach ($record in [RevGroveProbe]::ReadRecords($trace)) {
        if (!$record.EndsWith('}') -or !$record.Contains('"event":"start"')) {continue}
        $argv=($record|ConvertFrom-Json -AsHashtable).argv
        if (!(Test-ProfileGitRead $argv)) {throw "Unexpected Git mutation, transport or command in $phase"}
        if ($argv -ccontains 'apply') {$statistics++}
    }
    Test-CheckoutValue $statistics ([int]($phase -ceq 'initial')) "$phase exact read-only patch statistics count"
}

function Get-ProfileGitProof {
    $trees=foreach ($path in $repo,$linked,$other) {
        $indexPath=Invoke-CheckoutGit @('-C',$path,'rev-parse','--path-format=absolute','--git-path','index')
        $common=Invoke-CheckoutGit @('-C',$path,'rev-parse','--path-format=absolute','--git-common-dir')
        [ordered]@{
            Head=Invoke-CheckoutGit @('-C',$path,'rev-parse','HEAD')
            Branch=Invoke-CheckoutGit @('-C',$path,'symbolic-ref','HEAD')
            Index=(Get-FileHash -LiteralPath $indexPath).Hash
            Config=(Get-FileHash -LiteralPath (Join-Path $common 'config')).Hash
            File=(Get-FileHash -LiteralPath (Join-Path $path 'tracked.txt')).Hash
            Status=Invoke-CheckoutGit @('-C',$path,'status','--porcelain')
            Refs=Invoke-CheckoutGit @('-C',$path,'show-ref')
            Log=Invoke-CheckoutGit @('-C',$path,'reflog','show','--all','--format=%H %gs')
        }
    }
    return ([ordered]@{
        Trees=$trees
        Linked=(Get-FileHash -LiteralPath (Join-Path $linked '.git')).Hash
        List=Invoke-CheckoutGit @('worktree','list','--porcelain')
    } | ConvertTo-Json -Depth 6 -Compress)
}

function Get-OriginalPatch {
    # Compare the raw bytes, including CR and final newlines. Do not use
    # PowerShell's pipeline text conversion or any interactive clipboard.
    $info=New-CheckoutProcess $git
    $info.RedirectStandardOutput=$true
    $info.RedirectStandardError=$true
    foreach ($arg in '--literal-pathspecs','diff','--patch','--binary','--full-index','--no-color',
        '--no-ext-diff','--no-textconv','--no-relative','--no-renames','--src-prefix=a/','--dst-prefix=b/',
        '--unified=3','--output-indicator-new=+','--output-indicator-old=-','--output-indicator-context= ','--','tracked.txt') {
        $info.ArgumentList.Add($arg)
    }
    $stream=[IO.MemoryStream]::new()
    $child=[Diagnostics.Process]::Start($info)
    try {
        $copy=$child.StandardOutput.BaseStream.CopyToAsync($stream)
        $err=$child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        $null=$copy.GetAwaiter().GetResult()
        $null=$err.GetAwaiter().GetResult()
        if ($child.ExitCode -or !$stream.Length) {throw 'Could not generate the original reference patch.'}
        return ,$stream.ToArray()
    } finally {
        $child.Dispose()
        $stream.Dispose()
    }
}

function Test-ProfilePatch {
    Invoke-ProfileClick 'patch-tools' 'patch-dialog' -With 'diff-profile-current','diff-reset'
    Invoke-ProfileClick 'patch-submit' 'patch-exported' -Without 'patch-path','patch-clipboard'
    Invoke-ProfileClick 'patch-path' -With 'patch-clipboard'
    $null=Get-ProfileFrame @('patch-path','patch-current','patch-submit','patch-clipboard') @('patch-confirm','patch-lines') 'patch-path'
    Send-CheckoutFieldText 'patch-path' 'patch-submit' $patch
    Invoke-ProfileClick 'patch-submit' 'patch-saved' -With 'patch-path','patch-clipboard' -Focused 'patch-path'
    $actual=[IO.File]::ReadAllBytes($patch)
    Test-CheckoutValue ([Convert]::ToBase64String($actual) -ceq [Convert]::ToBase64String($original)) $true 'unfiltered Git patch matches byte for byte'
    Invoke-ProfileClick 'patch-close' -With 'patch-path','patch-clipboard'
    $null=Get-ProfileFrame @('diff-profile-current','diff-reset') @('patch-close','patch-submit')
}

function Test-ProfileLifecycle {
    Start-ProfileWindow 'initial' $repo
    Assert-ProfileView unset 3
    Assert-ProfileRead 3 $false
    Invoke-ProfileClick 'diff-original' 'diff-options-ready lines=4 cr=true space=false ' -With 'diff-context-current-3','diff-profile-unset'
    Invoke-ProfileClick 'whitespace' 'diff-options-ready lines=4 cr=true space=true ' -With 'diff-context-current-4','diff-profile-save'
    Invoke-ProfileClick 'diff-full' 'diff-options-ready lines=500000 cr=true space=true ' -With 'diff-context-current-4','diff-profile-save'
    Assert-ProfileView unset 500000
    Assert-ProfileBook 0
    Invoke-ProfileClick 'diff-full' 'diff-options-ready lines=4 cr=true space=true ' -With 'diff-full-exit' -Without 'diff-profile-save'
    Assert-ProfileView unset 4
    $lock=[IO.File]::Open((Join-Path $data 'session.lock'),[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::None)
    try {
        Invoke-ProfileClick 'diff-profile-save' 'diff-profile-rejected' -With 'diff-profile-unset'
        Assert-ProfileBook 0
        Assert-ProfileView unset 4
    } finally {$lock.Dispose()}
    Invoke-ProfileClick 'diff-profile-save' 'diff-profile-saved' -With 'diff-profile-unset'
    Assert-ProfileView current 4
    Assert-ProfileBook 1

    # The first change is line 3. In two panes its new line is visual row
    # seven (four preamble rows, one hunk header and two context rows).
    Invoke-ProfileClick 'local' 'local-open'
    Invoke-ProfileClick 'diff-cell-23' -With 'toolbar-branch','file-0','diff-profile-current','diff-first-change' -Without 'history-search'
    $null=Get-ProfileFrame @('diff-selection-menu','diff-reset') @('暂存选区','暂存此块')
    Assert-ProfileRead 4 $true
    Test-ProfilePatch
    Invoke-ProfileClick 'diff-reset' 'diff-options-ready lines=3 cr=false space=false ' -With 'diff-profile-current','diff-context-current-4'
    Assert-ProfileView other 3
    $null=Get-ProfileFrame @('diff-cell-23') @('暂存选区','暂存此块','diff-selection-menu')
    Invoke-ProfileClick 'diff-cell-23' -With 'diff-profile-other','diff-context-current-3' -Without 'diff-reset','diff-selection-menu'
    $null=Get-ProfileFrame @('暂存选区','暂存此块','diff-selection-menu') @('diff-reset')
    Assert-ProfileBook 1
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    $probe.Key(116)
    Wait-ProfileEvent 'repository-open' $offset
    Wait-ProfileEvent 'diff-ready' $offset
    Assert-ProfileView other 3
    Assert-ProfileRead 3 $false

    Invoke-ProfileClick 'tab-1' 'diff-ready' -With 'tab-0','tab-2'
    Invoke-ProfileClick 'diff-settings' -With 'history-search','commit-0' -Without 'diff-cr','toolbar-branch'
    Assert-ProfileView current 4
    Assert-ProfileRead 4 $true
    Invoke-ProfileClick 'diff-context-10' 'diff-options-ready lines=10 cr=true space=true ' -With 'diff-profile-current','diff-context-current-4'
    Assert-ProfileView other 10
    Invoke-ProfileClick 'tab-0'
    Assert-ProfileView other 3
    # A and B are warm. Selecting the separate same-name repository retires B.
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    Invoke-ProfileClick 'tab-2' 'diff-ready' -With 'toolbar-branch'
    Wait-ProfileEvent 'tab-evicted' $offset
    Invoke-ProfileClick 'diff-settings' -With 'history-search','commit-0' -Without 'diff-cr','toolbar-branch'
    Assert-ProfileView unset 3
    Assert-ProfileRead 3 $false
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    Invoke-ProfileClick 'tab-1' 'tab-resumed'
    Wait-ProfileEvent 'diff-ready' $offset
    Assert-ProfileView other 10
    Assert-ProfileRead 10 $true
    Assert-ProfileBook 1
    Stop-ProfileWindow

    $unchanged=(Get-FileHash -LiteralPath $session).Hash
    foreach ($mode in 'readonly','separate','demo') {
        Start-ProfileWindow $mode $linked $mode
        if ($mode -ne 'demo') {
            Assert-ProfileView current 4 -Temporary
            Assert-ProfileRead 4 $true
            Invoke-ProfileClick 'diff-reset' 'diff-options-ready lines=3 cr=false space=false ' -With 'diff-profile-current','diff-profile-readonly'
            Assert-ProfileView other 3 -Temporary
        }
        Stop-ProfileWindow
        Test-CheckoutValue (Get-FileHash -LiteralPath $session).Hash $unchanged "$mode left the shared session untouched"
    }
    Start-ProfileWindow 'reopened' $repo
    Assert-ProfileView current 4
    Assert-ProfileRead 4 $true
    Assert-ProfileBook 1
    Invoke-ProfileClick 'diff-profile-clear' 'diff-profile-cleared' -With 'diff-profile-current'
    Assert-ProfileBook 0
    Assert-ProfileView unset 4
    Stop-ProfileWindow
    Start-ProfileWindow 'cleared' $linked
    Assert-ProfileView unset 3
    Assert-ProfileRead 3 $false
    Assert-ProfileBook 0
    Stop-ProfileWindow
}

try {
    Assert-ProfileTraceGuard
    $report.Checks.Add('exact export statistics accepted, extra apply options, writes and transports rejected')
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Diff Profile Fixture')
    $null=Invoke-CheckoutGit @('config','--local','user.email','diff-profile@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $lines=@(1..30 | ForEach-Object {"line $_"})
    $tracked=Join-Path $repo 'tracked.txt'
    foreach ($subject in 'first','second') {
        $lines[2]=$subject
        [IO.File]::WriteAllText($tracked,($lines -join [char]10)+[char]10)
        $null=Invoke-CheckoutGit @('add','--','tracked.txt')
        $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m',$subject)
    }
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','reader','--',$linked,'HEAD')
    $null=New-Item -ItemType Directory -Path $otherParent
    $null=Invoke-CheckoutGit @('clone','-q','--template=','--no-local','--no-recurse-submodules','--',$repo,$other)
    $lines[2]='local'
    $lines[16]='line   17'
    $lines[24]+=[char]13
    [IO.File]::WriteAllText($tracked,($lines -join [char]10)+[char]10)
    $original=Get-OriginalPatch
    $raw=[Text.Encoding]::UTF8.GetString($original)
    if (!$raw.Contains('+line   17') -or !$raw.Contains('+line 25'+[char]13)) {throw 'Whitespace and CR edits are required.'}
    $before=Get-ProfileGitProof
    $space=@{name='Diff';selected=0;tabs=@($repo,$linked,$other);repos=@(
        @{path=$repo;verified_root=$true},@{path=$linked;verified_root=$true},@{path=$other;verified_root=$true}
    )}
    @{schema=2;warm_tabs=2;unified=$false;library=@{current=0;spaces=@($space)}} |
        ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $session -Encoding utf8NoBOM
    Test-ProfileLifecycle
    Test-CheckoutValue ((Get-ProfileGitProof) -ceq $before) $true 'all worktrees, indexes, files, config, refs and reflogs unchanged'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {Stop-ProfileWindow}
    finally {$report|ConvertTo-Json -Depth 8|Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM}
}
Write-Host "PASS DiffProfile $($report.Checks.Count) checks across $($report.Windows.Count) private windows."
