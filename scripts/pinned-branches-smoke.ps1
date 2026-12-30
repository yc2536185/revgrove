#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int] $TimeoutSeconds=60
)

# One isolated profile, a disposable local repository and private desktops.
# Each input is sent once to the child HWND. No desktop focus or clipboard.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'Windows is required.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
. "$PSScriptRoot\history-probe.ps1"
$root=Split-Path -Parent $PSScriptRoot
$tools=if ($env:REVGROVE_TOOLCHAIN_ROOT) {$env:REVGROVE_TOOLCHAIN_ROOT} else {Join-Path $root '.toolchain'}
$git=Join-Path $tools 'git\cmd\git.exe'
$id=[guid]::NewGuid().ToString('N')
$run=Join-Path $root ".local\pinned-branches-smoke\$id"
$sample=Join-Path ([IO.Path]::GetTempPath()) "sg-pinned-branches-window-$id"
$repo=Join-Path $sample '原始仓库'
$linked=Join-Path $sample 'linked'
$other=Join-Path $sample 'separate'
$data=Join-Path $run 'data'
$session=Join-Path $data 'session.json'
$exe=Join-Path $run 'revgrove.exe'
$null=New-Item -ItemType Directory -Path $sample,$run
$null=New-Item -ItemType Directory -Path $data,"$run\home","$run\empty","$run\temp"
Copy-Item -LiteralPath $RustExe -Destination $exe
$probe=$null
$report=[ordered]@{
    Passed=$false
    SHA256=(Get-FileHash -LiteralPath $exe).Hash
    Checks=[Collections.Generic.List[string]]::new()
    Clicks=[Collections.Generic.List[string]]::new()
    Exits=[ordered]@{}
}
Write-Host "Artifacts $run"

function New-PinProcess([string]$Program,[string]$Directory) {
    $info=[Diagnostics.ProcessStartInfo]::new($Program)
    $info.WorkingDirectory=$Directory
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    $vars=$info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_|EMAIL$)') { $null=$vars.Remove($key) }
    }
    $vars['HOME']=$vars['USERPROFILE']="$run\home"
    $vars['TEMP']=$vars['TMP']="$run\temp"
    $vars['GIT_ALLOW_PROTOCOL']='file'
    $vars['GIT_CONFIG_NOSYSTEM']=$vars['GIT_ATTR_NOSYSTEM']='1'
    $vars['GIT_OPTIONAL_LOCKS']=$vars['GIT_TERMINAL_PROMPT']='0'
    $vars['GIT_CONFIG_GLOBAL']='NUL'
    $vars['GIT_CEILING_DIRECTORIES']=$sample
    $vars['GIT_TEMPLATE_DIR']="$run\empty"
    $vars['PATH']="$(Split-Path $git);$env:SystemRoot\System32;$env:SystemRoot"
    return $info
}

function Invoke-PinGit([string]$Directory,[string[]]$Arguments,[string]$InputText='') {
    $info=New-PinProcess $git $Directory
    $info.RedirectStandardOutput=$true
    $info.RedirectStandardError=$true
    $info.RedirectStandardInput=[bool]$InputText
    $info.StandardOutputEncoding=[Text.UTF8Encoding]::new($false)
    $info.Environment['GIT_AUTHOR_DATE']=$info.Environment['GIT_COMMITTER_DATE']='2002-07-06T12:00:00+0000'
    foreach ($arg in $Arguments) {$info.ArgumentList.Add($arg)}
    $child=[Diagnostics.Process]::Start($info)
    try {
        $out=$child.StandardOutput.ReadToEndAsync()
        $err=$child.StandardError.ReadToEndAsync()
        if ($InputText) {
            $bytes=[Text.Encoding]::UTF8.GetBytes($InputText)
            $child.StandardInput.BaseStream.Write($bytes,0,$bytes.Length)
            $child.StandardInput.Close()
        }
        $child.WaitForExit()
        if ($child.ExitCode) {throw "Fixture command failed: $($err.GetAwaiter().GetResult())"}
        return $out.GetAwaiter().GetResult().TrimEnd()
    } finally {$child.Dispose()}
}

function New-PinRepository([string]$Directory) {
    if ($Directory -cnotin @($repo,$other) -or (Test-Path -LiteralPath $Directory)) {throw 'Refusing an existing or unrelated path.'}
    $null=New-Item -ItemType Directory -Path $Directory
    $null=Invoke-PinGit $Directory @('init','--quiet','-b','main','.')
    $null=Invoke-PinGit $Directory @('config','--local','user.name','Pin Fixture')
    $null=Invoke-PinGit $Directory @('config','--local','user.email','pins@example.invalid')
    $null=Invoke-PinGit $Directory @('config','--local','core.autocrlf','false')
    foreach ($message in 'base','tip') {
        [IO.File]::WriteAllText("$Directory\seed.txt",$message)
        $null=Invoke-PinGit $Directory @('add','--','seed.txt')
        $null=Invoke-PinGit $Directory @('commit','-q','--no-gpg-sign','-m',$message)
    }
    $null=Invoke-PinGit $Directory @('update-ref','refs/heads/team/frequent','HEAD^')
    $null=Invoke-PinGit $Directory @('update-ref','refs/remotes/team/frequent','HEAD')
    $null=Invoke-PinGit $Directory @('update-ref','refs/tags/team/frequent','HEAD')
}

function Get-PinNames([string]$Directory) {
    return (Invoke-PinGit $Directory @('for-each-ref','--sort=refname','--format=%(refname)','refs/heads','refs/remotes','refs/tags')) -split '\r?\n'
}
function Find-PinIndex([string[]]$Names,[string]$FullName) {
    $i=[array]::IndexOf($Names,$FullName)
    if ($i -lt 0) {throw "Missing fixture reference $FullName"}
    return $i
}
function Get-PinSnapshot([string]$Directory) {
    $paths=@($Directory)
    if ($Directory -ceq $repo) {$paths+=$linked}
    $state=foreach ($path in $paths) {
        $index=Invoke-PinGit $path @('rev-parse','--path-format=absolute','--git-path','index')
        [ordered]@{
            Branch=Invoke-PinGit $path @('symbolic-ref','HEAD')
            HEAD=Invoke-PinGit $path @('rev-parse','HEAD')
            Index=(Get-FileHash -LiteralPath $index).Hash
            File=(Get-FileHash -LiteralPath "$path\seed.txt").Hash
            Status=Invoke-PinGit $path @('status','--porcelain')
        }
    }
    return ([ordered]@{
        Trees=$state
        Config=(Get-FileHash -LiteralPath "$Directory\.git\config").Hash
        Refs=Invoke-PinGit $Directory @('show-ref')
        Reflog=Invoke-PinGit $Directory @('reflog','show','--all','--format=%H %gs')
    }|ConvertTo-Json -Compress -Depth 5)
}

function Assert-PinResult([bool]$Passed,[string]$Name) {
    if (!$Passed) {throw "Pin check failed ($Name). See $run"}
    $report.Checks.Add($Name)
}
function Wait-PinFrame([string[]]$Present,[string[]]$Absent=@(),[string]$Focused='') {
    Wait-SgHistoryFrame $probe $layout ($probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds) -Present $Present -Absent $Absent -Focused $Focused
}
function Get-PinCount([string]$Event) {
    if (!(Test-Path -LiteralPath $events)) {return 0}
    return @([RevGroveProbe]::ReadRecords($events)|Where-Object {$_.EndsWith(([string][char]9)+$Event)}).Count
}
function Wait-PinEvent([string]$Event,[int]$Number=1) {
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        if ((Get-PinCount $Event) -ge $Number) {return}
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    throw "Missing $Event #$Number in $phase"
}
function Read-PinLayout {
    return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
}

function Wait-PinOutcome([string]$Name,[string]$Expected,[int]$From) {
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        $lines=[RevGroveProbe]::ReadRecords($events)
        for ($i=$From; $i -lt $lines.Count; $i++) {
            $observed=($lines[$i] -split [char]9)[-1]
            if ($observed -ceq $Expected) {return}
            if ($observed -cmatch '^branch-(pin|unpin)' -or $observed -cin 'plan-ready','plan-rejected','write-ok','write-error') {
                throw "$phase/$Name received $observed, expected $Expected. See $run"
            }
        }
        [Threading.Thread]::Sleep(60)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $deadline)
    throw "Missing $Expected for $phase/$Name. See $run"
}

function Invoke-PinClick([string]$Name,[string]$Event='',[switch]$Double) {
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $last=''
    do {
        Wait-SgHistoryFrame $probe $layout $deadline -Present $Name
        $box=(Read-PinLayout)[$Name]
        if ($box -and $box[2] -gt 4 -and $box[3] -gt 4 -and ($box -join ',') -ceq $last) {break}
        $last=$box -join ','
        [Threading.Thread]::Sleep(75)
        if ($probe.Clock.Elapsed.TotalSeconds -ge $deadline) {throw "Unstable hit target $Name"}
    } while ($true)
    $pinAction=$Event -cin 'branch-pinned','branch-unpinned','branch-pin-located'
    if ($pinAction) {$offset=[RevGroveProbe]::ReadRecords($events).Count}
    elseif ($Event) {$before=Get-PinCount $Event}
    if ($Double) {
        $probe.DoubleClick($box[0],$box[1])
        $report.Clicks.Add("$phase/double=$Name")
    } else {
        $probe.Click($box[0],$box[1],$false)
        $report.Clicks.Add("$phase/$Name")
    }
    if ($pinAction) {Wait-PinOutcome $Name $Event $offset}
    elseif ($Event) {Wait-PinEvent $Event ($before+1)}
}
function Open-SavedPinGroup([int[]]$Indexes) {
    # Loading a saved pin order never reveals it automatically. Check the
    # collapsed state in the new tab before opening the shortcuts explicitly.
    $items=@($Indexes | ForEach-Object { "pinned-branch-$_" })
    Wait-PinFrame -Present 'side-group-4','side-group-0','side-group-1' -Absent ($items+'side-clear')
    $frame=Read-PinLayout
    Assert-PinResult (@($frame.Keys -cmatch '^pinned-branch-\d+$').Count -eq 0) "$phase restored shortcuts start folded"
    Invoke-PinClick 'side-group-4'
    Wait-PinFrame -Present $items -Absent 'side-clear'
}
function Open-PinLocalGroup([int]$MainIndex,[switch]$OnlyMain) {
    Wait-PinFrame -Present 'side-group-1' -Absent "ref-$MainIndex",'side-clear'
    Invoke-PinClick 'side-group-1'
    Wait-PinFrame -Present "ref-$MainIndex"
    if ($OnlyMain) {return}
    # team/ is the first folder. The large fixture also has zz/ and
    # child before main, so use the group header rather than main's neighbour.
    $frame=Read-PinLayout
    $header=$frame['side-group-1']
    $mainY=$frame["ref-$MainIndex"][1]
    $folder=@($frame.Keys | Where-Object {
        $_ -cmatch '^ref-folder-\d+$' -and $frame[$_][1] -gt $header[1] -and $frame[$_][1] -lt $mainY
    } | Sort-Object {$frame[$_][1]})
    Assert-PinResult ($folder.Count -gt 0) "$phase folded team directory before main"
    $first=$frame[$folder[0]]
    Assert-PinResult ([math]::Abs($first[1]-$header[1]-$first[3]) -le 1) "$phase first local row is a folder"
    Invoke-PinClick $folder[0]
}
function Send-PinFilter([string]$Text) {
    Invoke-PinClick 'side-filter'
    Wait-PinFrame -Present 'side-filter' -Focused 'side-filter'
    $probe.Text($Text)
}
function Read-PinBook {
    $saved=[RevGroveProbe]::ReadShared($session)|ConvertFrom-Json -AsHashtable
    if (!$saved.Contains('branch_pins')) {return @{}}
    return $saved.branch_pins
}
function Assert-PinBook([string]$Key,[string[]]$Names,[string]$Label) {
    $book=Read-PinBook
    Assert-PinResult ($book.Contains($Key) -and ($book[$Key] -join '|') -ceq ($Names -join '|')) $Label
}

function Get-PinMoves {
    return @([RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object {$_.event -in 'visit','jump'}).Count
}

function Test-PinHeldFilter([string]$Old,[string]$New,[string]$Append='') {
    # The same screen point must hit a different branch after filtering.
    # Releasing off a button would not exercise the stale press.
    Wait-PinFrame -Present 'side-filter',$Old -Focused 'side-filter'
    $point=(Read-PinLayout)[$Old]
    $offset=[RevGroveProbe]::ReadRecords($events).Count
    $moves=Get-PinMoves
    $filtered=Get-PinCount 'refs-filtered'
    $probe.Pointer(0x200,$point[0],$point[1],0)
    $probe.Pointer(0x201,$point[0],$point[1],1)
    try {
        Wait-PinFrame -Present 'side-filter',$Old -Focused 'side-filter'
        if ($Append) {$probe.Text($Append)} else {$probe.Key(8)}
        Wait-PinEvent 'refs-filtered' ($filtered+1)
        $absent=@('plan-cancel','close-hub')
        if ($Append) {$absent+=$Old}
        Wait-PinFrame -Present 'side-clear',$New -Absent $absent -Focused 'side-filter'
        $after=(Read-PinLayout)[$New]
        Assert-PinResult ($Old -cne $New -and
            2*[math]::Abs($point[0]-$after[0]) -lt $after[2] -and
            2*[math]::Abs($point[1]-$after[1]) -lt $after[3]) "$Old changed to $New under the held pointer"
    } finally {
        $probe.Pointer(0x202,$point[0],$point[1],0)
    }
    $report.Clicks.Add("$phase/hold-$Old-to-$New")
    Wait-PinFrame -Present 'side-clear',$New -Absent 'plan-cancel','close-hub' -Focused 'side-filter'
    Invoke-PinClick 'side-clear'
    Wait-PinFrame -Present 'wt-1',"pinned-branch-$main","pinned-branch-$topic" -Absent 'side-clear','plan-cancel','close-hub'
    $unexpected=@([RevGroveProbe]::ReadRecords($events) | Select-Object -Skip $offset |
        Where-Object {($_ -split [char]9)[-1] -cin 'branch-pinned','branch-unpinned','branch-pin-located',
            'plan-ready','plan-rejected','worktree-open-verified','write-ok','write-error'})
    Assert-PinResult (!$unexpected.Count -and (Get-PinMoves) -eq $moves) "$Old release neither toggled nor activated another row"
    Assert-PinBook $owner @($topicName,$mainName) "$Old release kept both original pins in order"
}

function Start-PinWindow([string]$Name,[string]$Path,[ValidateSet('normal','readonly','separate')][string]$Mode='normal') {
    $script:phase=$Name
    $script:layout="$run\$Name.layout.json"
    $script:events="$run\$Name.tsv"
    $script:trace="$run\$Name.git.jsonl"
    $script:history="$run\$Name.history.jsonl"
    $script:probe=[RevGroveProbe]::new()
    $start=New-PinProcess $exe $repo
    $start.Environment['REVGROVE_DATA_DIR']=$data
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_HISTORY_TRACE']=$history
    $start.Environment['GIT_TRACE2_EVENT']=$trace.Replace('\','/')
    if ($Mode -eq 'separate') {$probe.StartDetached($start,$Path,$false,'')}
    else {$probe.Start($start,$Path,($Mode -eq 'readonly'))}
    Wait-PinEvent 'history-complete'
    $probe.Resize(1200,910)
    Wait-PinFrame -Present 'side-filter','commit-0','history-head'
}
function Stop-PinWindow {
    if ($null -eq $probe) {return}
    try {
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode -ne 0) {
            throw "Window $phase did not exit cleanly."
        }
        $report.Exits[$phase]=$probe.Child.ExitCode
    } finally {
        $probe.Dispose()
        $forced=$probe.Forced
        $script:probe=$null
        if ($forced) {throw "Forced close of $phase"}
    }
    $calls=@([RevGroveProbe]::ReadRecords($trace) | Where-Object {$_.Contains('"event":"start"')} | ForEach-Object {$_|ConvertFrom-Json})
    $writes=@('switch','checkout','merge','fetch','pull','push','ls-remote','update-ref','reset','commit','add','tag','branch','remote')
    $bad=@($calls|Where-Object {
        $command=$_.argv
        ($command -contains 'worktree' -and $command -notcontains 'list') -or
            @($command | Where-Object {$_ -cin $writes}).Count -gt 0
    })
    Assert-PinResult ($calls.Count -gt 0 -and !$bad.Count -and !(Get-PinCount 'write-ok') -and !(Get-PinCount 'write-error')) "$phase no write or transport"
}
function Assert-PinnedJump([string]$Expected) {
    Wait-PinEvent 'branch-pin-located'
    $visits=@([RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object event -eq 'jump')
    Assert-PinResult ($visits.Count -eq 1 -and $visits[0].selected -ceq $Expected -and !$visits[0].compared) "$phase pinned shortcut selected the exact local tip"
}

try {
    New-PinRepository $repo
    $tip=Invoke-PinGit $repo @('rev-parse','HEAD')
    $baseId=Invoke-PinGit $repo @('rev-parse','HEAD^')
    $topicName='refs/heads/team/frequent'
    $mainName='refs/heads/main'
    $null=Invoke-PinGit $repo @('worktree','add','-q','-b','child','--',$linked,'HEAD')
    $batch=[Text.StringBuilder]::new()
    foreach ($n in 0..4199) {
        $null=$batch.AppendLine(('create refs/heads/zz/desk/{0:D4} {1}' -f $n,$baseId))
    }
    $null=Invoke-PinGit $repo @('-c','core.logAllRefUpdates=false','update-ref','--stdin') $batch.ToString().Replace([Environment]::NewLine,[string][char]10)
    $null=Invoke-PinGit $repo @('pack-refs','--all')
    $names=Get-PinNames $repo
    $main=Find-PinIndex $names $mainName
    $topic=Find-PinIndex $names $topicName
    $child=Find-PinIndex $names 'refs/heads/child'
    $remote=Find-PinIndex $names 'refs/remotes/team/frequent'
    $tag=Find-PinIndex $names 'refs/tags/team/frequent'
    $late=Find-PinIndex $names 'refs/heads/zz/desk/4199'
    $near=Find-PinIndex $names 'refs/heads/zz/desk/4190'
    Assert-PinResult ($late -gt 4096 -and $topic -gt $main) 'large namespace and reverse pin order'
    $before=Get-PinSnapshot $repo

    Start-PinWindow 'first' $repo
    Wait-PinEvent 'refs-filtered'
    Invoke-PinClick 'side-group-0'
    Wait-PinFrame -Present 'wt-1'
    Open-PinLocalGroup $main
    Wait-PinFrame -Present "pin-local-$topic","pin-local-$main","open-linked-$child" -Absent 'side-group-4'
    Invoke-PinClick "pin-local-$topic" 'branch-pinned'
    Wait-PinFrame -Present 'side-group-4',"pinned-branch-$topic","unpin-local-$topic","pin-local-$main"
    # These two branch pins can land on the very same screen pixel after
    # insertion. Fold the group between gestures and check its independence.
    Invoke-PinClick 'side-group-4'
    Wait-PinFrame -Present 'side-group-4',"pin-local-$main" -Absent "pinned-branch-$topic"
    Invoke-PinClick "pin-local-$main" 'branch-pinned'
    Wait-PinFrame -Present 'side-group-4',"unpin-local-$main" -Absent "pinned-branch-$main","pinned-branch-$topic"
    Invoke-PinClick 'side-group-4'
    Wait-PinFrame -Present "pinned-branch-$main","pinned-branch-$topic","unpin-local-$main","unpin-local-$topic",'wt-1'
    $frame=Read-PinLayout
    Assert-PinResult ($frame["pinned-branch-$topic"][1] -lt $frame["pinned-branch-$main"][1] -and
        $frame["pinned-branch-$main"][1] -lt $frame['wt-0'][1]) 'shortcuts use insertion order above worktrees'
    Assert-PinResult (@([RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object {$_.event -in 'visit','jump'}).Count -eq 0) 'pin controls did not activate a branch'
    $book=Read-PinBook
    $owner=@($book.Keys)[0]
    Assert-PinResult ($book.Count -eq 1 -and $owner -cmatch '^[a-f0-9]{64}$') 'one repository key without checkout paths'
    Assert-PinBook $owner @($topicName,$mainName) 'ordered fully qualified local refs saved'

    Invoke-PinClick 'side-group-1'
    Wait-PinFrame -Present "pinned-branch-$topic","pinned-branch-$main",'side-group-4' -Absent "ref-$main","ref-$topic"
    Invoke-PinClick 'side-group-4'
    Wait-PinFrame -Present 'side-group-4' -Absent "pinned-branch-$topic","pinned-branch-$main","ref-$main"
    Send-PinFilter 'team/frequent'
    Wait-PinFrame -Present 'side-clear',"pinned-branch-$topic","unpin-local-$topic","ref-$tag","ref-$remote" -Absent "pinned-branch-$main","pin-local-$tag","pin-local-$remote","pinned-branch-$tag","pinned-branch-$remote"
    Assert-PinBook $owner @($topicName,$mainName) 'folding and filtering preserved hidden pins'
    Invoke-PinClick "pinned-branch-$topic" 'branch-pin-located'
    Assert-PinnedJump $baseId
    Invoke-PinClick 'history-head' 'history-head'
    Wait-PinFrame -Present 'side-current-selected',"ref-$main",'side-group-4',"unpin-local-$main" -Absent 'side-clear',"pinned-branch-$main"
    $frame=Read-PinLayout
    Assert-PinResult (($frame['side-current-selected'] -join ',') -ceq ($frame["ref-$main"] -join ',')) 'HEAD reveals the original branch while shortcut group stays folded'
    Invoke-PinClick 'side-group-4'
    Wait-PinFrame -Present "pinned-branch-$main","pinned-branch-$topic"
    Invoke-PinClick 'side-filter'
    Test-PinHeldFilter "unpin-shortcut-$topic" "unpin-shortcut-$main" 'main'
    Send-PinFilter 'zz/desk/4199'
    Wait-PinFrame -Present 'side-clear',"pin-local-$late" -Absent "ref-$($late-1)",'side-group-4' -Focused 'side-filter'
    $oldPin=(Read-PinLayout)["pin-local-$late"]
    $moves=Get-PinMoves
    Invoke-PinClick "pin-local-$late" 'branch-pinned'
    Wait-PinFrame -Present "unpin-shortcut-$late","pinned-branch-$late","unpin-local-$late" -Focused 'side-filter'
    $afterPin=Read-PinLayout
    $shortcut=$afterPin["unpin-shortcut-$late"]
    $localPin=$afterPin["unpin-local-$late"]
    $shortcutRow=$afterPin["pinned-branch-$late"]
    Assert-PinResult ($shortcut[2] -ge 20 -and $shortcut[3] -ge 20 -and
        [math]::Abs($shortcut[1]-$oldPin[1]) -le 1 -and
        $shortcut[0]-$shortcut[2]/2 -ge $shortcutRow[0]-$shortcutRow[2]/2 -and
        $shortcut[0]+$shortcut[2]/2 -lt $shortcutRow[0] -and
        $oldPin[0]-$oldPin[2]/2 -gt $shortcutRow[0] -and
        [math]::Abs($localPin[0]-$oldPin[0]) -le 1) 'matching shortcut and original occupy separate hit areas on the reused row'
    Assert-PinBook $owner @($topicName,$mainName,$names[$late]) 'last matching ref kept its original full name'
    Invoke-PinClick "unpin-shortcut-$late" 'branch-unpinned'
    Wait-PinFrame -Present "pin-local-$late",'side-clear' -Absent 'side-group-4','plan-cancel','close-hub' -Focused 'side-filter'
    Assert-PinResult ((Get-PinMoves) -eq $moves -and (Get-PinCount 'branch-pin-located') -eq 1) 'the two pin buttons did not activate the underlying branch'
    Assert-PinBook $owner @($topicName,$mainName) 'one click on the leading shortcut pin removed the filtered branch'
    # Removing the final 9 broadens the query from just 4199 to 4190..4199.
    Test-PinHeldFilter "pin-local-$late" "pin-local-$near"

    Invoke-PinClick 'wt-1' 'worktree-open-verified' -Double
    Wait-PinEvent 'history-complete' 2
    Open-SavedPinGroup @($topic,$main)
    Open-PinLocalGroup $main -OnlyMain
    Wait-PinFrame -Present 'tab-1',"pinned-branch-$main","pinned-branch-$topic","open-linked-$main","unpin-local-$main" -Absent "open-linked-$child"
    Invoke-PinClick "unpin-local-$main" 'branch-unpinned'
    Wait-PinFrame -Present "pin-local-$main","pinned-branch-$topic" -Absent "pinned-branch-$main"
    Invoke-PinClick 'tab-0'
    Wait-PinFrame -Present "open-linked-$child","pin-local-$main","pinned-branch-$topic" -Absent "pinned-branch-$main"
    Assert-PinBook $owner @($topicName) 'unpin propagated from linked checkout to main'
    Stop-PinWindow
    Assert-PinResult ((Get-PinSnapshot $repo) -ceq $before) 'pin sessions preserved Git data in both worktrees'

    Start-PinWindow 'restarted' ''
    Open-SavedPinGroup $topic
    Open-PinLocalGroup $main
    Wait-PinFrame -Present "open-linked-$child","unpin-shortcut-$topic","unpin-local-$topic","pin-local-$main" -Absent "pinned-branch-$main"
    $complete=Get-PinCount 'history-complete'
    $indexed=Get-PinCount 'refs-filtered'
    $probe.Key(116)
    Wait-PinEvent 'history-complete' ($complete+1)
    Wait-PinEvent 'refs-filtered' ($indexed+1)
    Wait-PinFrame -Present "pinned-branch-$topic","unpin-local-$topic","pin-local-$main" -Absent 'side-clear'
    Assert-PinBook $owner @($topicName) 'cold restart restored pin order for the selected checkout'
    Stop-PinWindow
    $profileHash=(Get-FileHash -LiteralPath $session).Hash
    foreach ($mode in 'readonly','separate') {
        Start-PinWindow $mode $repo $mode
        Open-SavedPinGroup $topic
        Open-PinLocalGroup $main
        Wait-PinFrame -Present "unpin-shortcut-$topic","pin-local-$main"
        Invoke-PinClick "unpin-shortcut-$topic" 'branch-unpinned'
        Wait-PinFrame -Present "pin-local-$topic","pin-local-$main" -Absent 'side-group-4'
        Invoke-PinClick "pin-local-$main" 'branch-pinned'
        Wait-PinFrame -Present "pinned-branch-$main","pin-local-$topic" -Absent "pinned-branch-$topic"
        Stop-PinWindow
        Assert-PinResult ((Get-FileHash -LiteralPath $session).Hash -ceq $profileHash) "$mode changes stayed in memory"
    }
    Assert-PinResult ((Get-PinSnapshot $repo) -ceq $before) 'restart and temporary windows preserved Git state'

    # Only the fixture driver moves and deletes the local branch. The two
    # identically named nonlocal refs are left in place throughout.
    $null=Invoke-PinGit $repo @('update-ref',$topicName,$tip,$baseId)
    $moved=Get-PinSnapshot $repo
    Start-PinWindow 'advanced' $repo
    Open-SavedPinGroup $topic
    Open-PinLocalGroup $main
    Wait-PinFrame -Present "pinned-branch-$topic","unpin-local-$topic"
    Invoke-PinClick "pinned-branch-$topic" 'branch-pin-located'
    Assert-PinnedJump $tip
    Stop-PinWindow
    Assert-PinResult ((Get-PinSnapshot $repo) -ceq $moved) 'shortcut followed the moved branch without changing it'

    # Tag manager loads all refs, even though its list still contains the
    # identically named tag. Issue F5 immediately after the fixture deletion.
    # A native watch can also start a new checkout load while F5 is reading.
    Start-PinWindow 'manager' $repo
    Open-SavedPinGroup $topic
    Open-PinLocalGroup $main
    Wait-PinFrame -Present "unpin-local-$topic"
    Wait-PinFrame -Present "pinned-branch-$topic",'manage-tags'
    Invoke-PinClick 'manage-tags' 'refs-ready'
    Wait-PinFrame -Present 'hub-row-0','reload-hub','close-hub'
    $null=Invoke-PinGit $repo @('update-ref','-d',$topicName,$tip)
    $probe.Key(116)
    Wait-PinEvent 'branch-pins-pruned'
    $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    while ((Get-PinCount 'refs-ready') -lt 2) {
        $probe.Observe()
        if (Get-PinCount 'manager-topology-stale') {
            # The watcher superseded the in-flight F5. The fresh list must
            # still be obtainable and the old result must stay discarded.
            Invoke-PinClick 'reload-hub' 'refs-ready'
            break
        }
        if ($probe.Clock.Elapsed.TotalSeconds -ge $deadline) {throw 'Tag manager did not finish F5'}
        [Threading.Thread]::Sleep(60)
    }
    Assert-PinResult ((Read-PinBook).Count -eq 0) 'manager open when deletion observed, matching tag did not keep the pin'
    $null=Invoke-PinGit $repo @('update-ref',$topicName,$tip,('0'*$tip.Length))
    $managerRestored=Get-PinSnapshot $repo
    Invoke-PinClick 'close-hub'
    Wait-PinFrame -Present 'manage-branches' -Absent 'close-hub'
    $indexed=Get-PinCount 'refs-filtered'
    $complete=Get-PinCount 'history-complete'
    $probe.Key(116)
    Wait-PinEvent 'history-complete' ($complete+1)
    Wait-PinEvent 'refs-filtered' ($indexed+1)
    Wait-PinFrame -Present "pin-local-$topic","pin-local-$main" -Absent 'side-group-4'
    Assert-PinResult ((Read-PinBook).Count -eq 0) 'same name and tip recreated before manager close did not revive the pin'
    Invoke-PinClick "pin-local-$topic" 'branch-pinned'
    Stop-PinWindow
    Assert-PinBook $owner @($topicName) 'explicitly pinned again for cold-start deletion'
    Assert-PinResult ((Get-PinSnapshot $repo) -ceq $managerRestored) 'manager and repin left both checkouts untouched'

    $null=Invoke-PinGit $repo @('update-ref','-d',$topicName,$tip)
    $missing=Get-PinSnapshot $repo
    $current=Get-PinNames $repo
    $tagNow=Find-PinIndex $current 'refs/tags/team/frequent'
    $remoteNow=Find-PinIndex $current 'refs/remotes/team/frequent'
    Start-PinWindow 'deleted' $repo
    Wait-PinEvent 'branch-pins-pruned'
    Open-PinLocalGroup $main -OnlyMain
    Wait-PinFrame -Present "pin-local-$main" -Absent 'side-group-4'
    Assert-PinResult ((Read-PinBook).Count -eq 0) 'successful full refresh pruned only the deleted local branch'
    Send-PinFilter 'team/frequent'
    Wait-PinFrame -Present 'side-clear',"ref-$tagNow","ref-$remoteNow" -Absent 'side-group-4',"pin-local-$tagNow","pin-local-$remoteNow"
    Stop-PinWindow
    Assert-PinResult ((Get-PinSnapshot $repo) -ceq $missing) 'no writes while pruning display preferences'

    $null=Invoke-PinGit $repo @('update-ref',$topicName,$baseId)
    $restored=Get-PinSnapshot $repo
    Start-PinWindow 'recreated' $repo
    Open-PinLocalGroup $main
    Wait-PinFrame -Present "pin-local-$topic","pin-local-$main" -Absent 'side-group-4'
    Invoke-PinClick "pin-local-$main" 'branch-pinned'
    Wait-PinFrame -Present "pinned-branch-$main","pin-local-$topic"
    Stop-PinWindow
    Assert-PinBook $owner @($mainName) 'recreating a deleted name did not silently pin it again'

    # Independent repositories have identical commit IDs and branch names.
    # Close the original tab first so the session checkout protection is not
    # what prevents a replacement repository from inheriting its shortcuts.
    New-PinRepository $other
    $otherNames=Get-PinNames $other
    $otherMain=Find-PinIndex $otherNames $mainName
    $otherTopic=Find-PinIndex $otherNames $topicName
    Assert-PinResult ((Invoke-PinGit $other @('rev-parse','HEAD')) -ceq $tip) 'independent checkout has the same HEAD'
    $otherBefore=Get-PinSnapshot $other
    Start-PinWindow 'other' $other
    Open-PinLocalGroup $otherMain
    # Starting with another path prepends it to the two restored tabs.
    # Keep both original checkouts, including the linked one opened above.
    Wait-PinFrame -Present "pin-local-$otherMain","pin-local-$otherTopic",'tab-current-0','tab-1','tab-2' -Absent 'side-group-4','tab-3'
    Invoke-PinClick "pin-local-$otherTopic" 'branch-pinned'
    Wait-PinFrame -Present "pinned-branch-$otherTopic","pin-local-$otherMain" -Absent "pinned-branch-$otherMain"
    $book=Read-PinBook
    $unrelated=@($book.Keys | Where-Object {$_ -cne $owner})
    Assert-PinResult ($book.Count -eq 2 -and $unrelated.Count -eq 1) 'same OIDs in another repository use a separate key'
    Assert-PinBook $owner @($mainName) 'primary pin was untouched'
    Assert-PinBook $unrelated[0] @($topicName) 'second repository has its own shortcut'
    Invoke-PinClick 'remove-0'
    Wait-PinFrame -Present 'side-group-4','tab-current-0','tab-1' -Absent 'tab-2'
    Open-SavedPinGroup $main
    Open-PinLocalGroup $main
    Wait-PinFrame -Present "open-linked-$child","pinned-branch-$main","pin-local-$topic"
    Stop-PinWindow
    Assert-PinResult ((Get-PinSnapshot $other) -ceq $otherBefore) 'second checkout stayed clean'
    $saved=[RevGroveProbe]::ReadShared($session)|ConvertFrom-Json -AsHashtable
    Assert-PinResult (@($saved.tab_checkouts|Where-Object {$_.path -eq $other}).Count -eq 0) 'closed tab did not mask the replacement test'
    $remaining=$saved.library.spaces[$saved.library.current].tabs
    Assert-PinResult ($remaining.Count -eq 2 -and
        [IO.Path]::GetFullPath($remaining[0]) -eq [IO.Path]::GetFullPath($repo) -and
        [IO.Path]::GetFullPath($remaining[1]) -eq [IO.Path]::GetFullPath($linked)) 'closing only the independent checkout preserved both restored slots'
    $expected=Join-Path ([IO.Path]::GetTempPath()) "sg-pinned-branches-window-$id"
    $held=Join-Path $sample 'prior-checkout'
    if ($id -cnotmatch '^[0-9a-f]{32}$' -or $sample -cne $expected -or
        [IO.Path]::GetFullPath($other) -cne (Join-Path $expected 'separate') -or
        [IO.Path]::GetFullPath($held) -cne (Join-Path $expected 'prior-checkout') -or
        (Test-Path -LiteralPath $held)) {throw 'Unexpected fixture substitution paths'}
    foreach ($path in $sample,$other,"$other\.git") {
        if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {throw 'Unexpected fixture redirection'}
    }
    Rename-Item -LiteralPath $other -NewName 'prior-checkout'
    New-PinRepository $other
    $replacement=Get-PinSnapshot $other
    Assert-PinResult ((Invoke-PinGit $other @('rev-parse','HEAD')) -ceq $tip -and
        ((Get-PinNames $other) -join '|') -ceq ($otherNames -join '|')) 'replacement also has the same path, HEAD and ref names'
    Start-PinWindow 'replacement' $other
    Open-PinLocalGroup $otherMain
    Wait-PinFrame -Present "pin-local-$otherMain","pin-local-$otherTopic" -Absent 'side-group-4'
    Invoke-PinClick "pin-local-$otherMain" 'branch-pinned'
    Wait-PinFrame -Present "pinned-branch-$otherMain","pin-local-$otherTopic"
    Stop-PinWindow
    $final=Read-PinBook
    Assert-PinResult ($final.Count -eq 3) 'same-path replacement acquired a third independent repository identity'
    Assert-PinBook $unrelated[0] @($topicName) 'the prior repository retained its original preference'
    Assert-PinResult ((Get-PinSnapshot $other) -ceq $replacement -and (Get-PinSnapshot $repo) -ceq $restored) 'all checkouts stayed unchanged during final checks'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe) {Stop-PinWindow}
    } finally {
        $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw 'Pinned branch verification failed'}
Write-Host "PASS $($report.Checks.Count) pinned branch checks in $($report.Exits.Count) isolated windows"
