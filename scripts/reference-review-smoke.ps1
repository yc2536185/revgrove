#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(10,300)] [int] $TimeoutSeconds=60
)
# All ref writes are inside the generated repository. WindowProbe never moves
# the interactive cursor, opens a browser, or writes the clipboard.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) {throw 'Requires a private Windows desktop'}
if (!('RevGroveProbe' -as [type])) {Add-Type -Path "$PSScriptRoot\WindowProbe.cs"}
$dir=Join-Path (Split-Path $PSScriptRoot) ('.local\reference-review-smoke\'+[guid]::NewGuid().ToString('N'))
$repo=Join-Path $dir 'main'
$sibling=Join-Path $dir 'sibling'
$profile=Join-Path $dir 'home'
$template=Join-Path $dir 'empty'
$null=New-Item -ItemType Directory -Path $repo,$profile,$template
Write-Host "Artifacts $dir"
$exe=(Copy-Item -LiteralPath $RustExe -Destination (Join-Path $dir 'revgrove.exe') -PassThru).FullName
$git=(Get-Command git.exe -CommandType Application|Select-Object -First 1).Source
$report=[ordered]@{
    SHA256=(Get-FileHash -LiteralPath $exe).Hash
    Controls=[Collections.Generic.List[string]]::new()
    Checks=[Collections.Generic.List[string]]::new()
    Passed=$false
}

function New-ReviewStart([string]$File){
    $info=[Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory=$repo
    $info.UseShellExecute=$false
    $info.CreateNoWindow=$true
    foreach ($key in @($info.Environment.Keys)){
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)'){$null=$info.Environment.Remove($key)}
    }
    $vars=$info.Environment
    $vars['HOME']=$profile
    $vars['TMP']=$profile
    $vars['TEMP']=$profile
    $vars['GIT_CEILING_DIRECTORIES']=$dir
    $vars['GIT_CONFIG_NOSYSTEM']='1'
    $vars['GIT_CONFIG_GLOBAL']='NUL'
    $vars['GIT_ATTR_NOSYSTEM']='1'
    $vars['GIT_TEMPLATE_DIR']=$template
    $vars['GIT_OPTIONAL_LOCKS']='0'
    $vars['GIT_TERMINAL_PROMPT']='0'
    $vars['GIT_ALLOW_PROTOCOL']='file'
    return $info
}

function Invoke-ReviewGit([string[]]$Arguments) {
    $info=New-ReviewStart $git
    foreach ($arg in $Arguments){$info.ArgumentList.Add($arg)}
    $info.RedirectStandardOutput=$true
    $info.StandardOutputEncoding=[Text.UTF8Encoding]::new($false)
    $info.RedirectStandardError=$true
    $child=[Diagnostics.Process]::Start($info)
    try {
        $stdout=$child.StandardOutput.ReadToEndAsync()
        $stderr=$child.StandardError.ReadToEndAsync()
        $child.WaitForExit()
        if($child.ExitCode){throw "Fixture Git $($Arguments[0]) failed. $($stderr.GetAwaiter().GetResult())"}
        return $stdout.GetAwaiter().GetResult().Trim()
    } finally {$child.Dispose()}
}

function Assert-Review([bool]$OK,[string]$Message){
    if (!$OK){throw $Message}
    $report.Checks.Add($Message)
    Write-Host "Verified $Message"
}

function Get-ReviewLayout {
    if(Test-Path -LiteralPath $layout){
        try{return [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable}
        catch [IO.IOException]{}
    }
    return @{}
}

function Invoke-ReviewButton([string]$Name,[switch]$Check){
    $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    $last=''
    while($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $frame=Get-ReviewLayout
        $bounds=$frame[$Name]
        if($Name -eq 'graph-relations'){
            # An overlay may close before its write has finished reloading
            # history. Never click the underlying stale toolbar.
            $rows=[RevGroveProbe]::ReadRecords($timing)
            $generation=-1
            $settled=-1
            for($i=0;$i -lt $rows.Count;$i++){
                $event=($rows[$i] -split '\t')[-1]
                if($event -in 'repository-open','watch-full','ref-review-applied','ref-review-restored'){$generation=$i}
                if($event -eq 'history-complete'){$settled=$i}
            }
            $selection=@($frame.Keys |Where-Object {$_ -like 'graph-selected-node-*'})
            $signature="$settled|$($selection -join ',')|$($bounds -join ',')"
            if(!$bounds -or $settled -le $generation -or $selection.Count -ne 1 -or
                $frame.Contains('ref-review-close') -or $frame.Contains('graph-close') -or !$frame.Contains('commit-0')) {
                $last=''
                $bounds=$null
            }elseif($last -cne $signature){
                $last=$signature
                $bounds=$null
            }
        }
        if ($null -ne $bounds -and $bounds[2] -gt 4 -and $bounds[3] -gt 4){
            if(!$Check){
                $probe.PlainClick($bounds[0],$bounds[1],$false)
                $report.Controls.Add($Name)
                # Controls below a dialog are also measured during painting.
                # Do not let a second click land on the closing overlay.
                if ($Name -eq 'ref-review-close') {
                    do {
                        $probe.Observe()
                        if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'Review did not close.'}
                        [Threading.Thread]::Sleep(45)
                        $ui=Get-ReviewLayout
                    } while (!$ui.Contains('graph-relations') -or $ui.Contains('ref-review-close'))
                }
            }
            return
        }
        [Threading.Thread]::Sleep(55)
    }
    throw "Control $Name not painted. $($probe.Diagnostics('reference-review',$layout)). See $layout"
}

function Read-Recovery([string]$Category) {
    @(Invoke-ReviewGit @('for-each-ref','--format=%(objectname)','--sort=refname',"refs/revgrove/recovery/$Category/")) -split '\r?\n' |
        Where-Object {$_}
}

function Open-Review([string]$Name) {
    Invoke-ReviewButton 'graph-relations'
    Invoke-ReviewButton $Name
    Invoke-ReviewButton 'ref-review-search' -Check
}

function Test-ReviewDesktop([bool]$ReadOnly){
    $label=if ($ReadOnly){'readonly'}else{'writable'}
    $data=(New-Item -ItemType Directory -Path (Join-Path $dir $label)).FullName
    $layout=Join-Path $data 'layout.json'
    $timing=Join-Path $data 'timing.tsv'
    $info=New-ReviewStart $exe
    $info.Environment['REVGROVE_DATA_DIR']=$data
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$timing
    $probe=[RevGroveProbe]::new()
    try{
        $probe.Start($info,$repo,$ReadOnly)
        Invoke-ReviewButton 'side-group-1'
        Invoke-ReviewButton 'ref-2' -Check
        if($ReadOnly){
            Invoke-ReviewButton 'graph-relations'
            Invoke-ReviewButton 'graph-close' -Check
            $ui=Get-ReviewLayout
            Assert-Review (!$ui.Contains('graph-move-branch') -and !$ui.Contains('graph-delete-tags')) 'write controls absent in read-only mode'
            Invoke-ReviewButton 'graph-close'
        }else{
            Open-Review 'graph-move-branch'
            Invoke-ReviewButton 'ref-choice-disabled-0' -Check
            Invoke-ReviewButton 'ref-choice-disabled-1' -Check
            Invoke-ReviewButton 'ref-choice-2'
            Invoke-ReviewButton 'ref-review-preview'
            Invoke-ReviewButton 'ref-ack-0' -Check
            $probe.Key(0x0D)
            Assert-Review ((Invoke-ReviewGit @('rev-parse','refs/heads/spare')) -eq $old -and !(Get-ReviewLayout).Contains('ref-review-apply')) 'Enter cannot publish a preview'
            Invoke-ReviewButton 'ref-review-close'
            Assert-Review (@(Read-Recovery 'branches').Count -eq 0) 'cancelled preview has no recovery writes'
            Open-Review 'graph-move-branch'
            Invoke-ReviewButton 'ref-choice-2'
            Invoke-ReviewButton 'ref-review-preview'
            Invoke-ReviewButton 'ref-ack-0'
            Invoke-ReviewButton 'ref-review-apply'
            Invoke-ReviewButton 'ref-review-undo' -Check
            Assert-Review ((Invoke-ReviewGit @('rev-parse','refs/heads/spare')) -eq $new) 'branch points to the reviewed target'
            Assert-Review ((Read-Recovery 'branches') -eq $old) 'original branch tip retained'
            Invoke-ReviewButton 'ref-review-undo'
            Invoke-ReviewButton 'ref-ack-0'
            Invoke-ReviewButton 'ref-review-apply'
            Invoke-ReviewButton 'ref-done-item-0' -Check
            Assert-Review ((Invoke-ReviewGit @('rev-parse','refs/heads/spare')) -eq $old) 'branch restored'
            Invoke-ReviewButton 'ref-review-close'

            Open-Review 'graph-delete-tags'
            Invoke-ReviewButton 'ref-choice-0'
            Invoke-ReviewButton 'ref-chosen-0' -Check
            Invoke-ReviewButton 'ref-choice-1'
            Invoke-ReviewButton 'ref-chosen-1' -Check
            Invoke-ReviewButton 'ref-review-preview'
            Invoke-ReviewButton 'ref-ack-0'
            Invoke-ReviewButton 'ref-checked-0' -Check
            Assert-Review (!(Get-ReviewLayout).Contains('ref-review-apply')) 'each tag must be acknowledged separately'
            Assert-Review ((Invoke-ReviewGit @('show-ref','--tags')) -ceq $tags) 'preview preserves all tags'
            Invoke-ReviewButton 'ref-ack-1'
            Invoke-ReviewButton 'ref-review-apply'
            Invoke-ReviewButton 'ref-review-undo' -Check
            Assert-Review ((Invoke-ReviewGit @('show-ref','--tags')) -ceq "$old refs/tags/额外保留") 'only selected local tags were removed'
            $saved=@(Read-Recovery 'tags')
            Assert-Review ($saved.Count -eq 2 -and $saved -contains $light -and $saved -contains $annotated) 'backups retain the full annotated object'
            Invoke-ReviewButton 'ref-review-undo'
            Invoke-ReviewButton 'ref-ack-0'
            Invoke-ReviewButton 'ref-checked-0' -Check
            Invoke-ReviewButton 'ref-ack-1'
            Invoke-ReviewButton 'ref-review-apply'
            Invoke-ReviewButton 'ref-done-item-1' -Check
            Assert-Review ((Invoke-ReviewGit @('show-ref','--tags')) -ceq $tags) 'restored exact local tag objects'
            Invoke-ReviewButton 'ref-review-close'
            # A policy appearing between preview and confirmation must
            # stop the write. This empty sentinel exists only in this fixture.
            Open-Review 'graph-move-branch'
            Invoke-ReviewButton 'ref-choice-2'
            Invoke-ReviewButton 'ref-review-preview'
            Invoke-ReviewButton 'ref-ack-0'
            $null=New-Item -ItemType Directory -Force -Path (Join-Path $repo '.git/hooks')
            $null=New-Item -ItemType File -Path (Join-Path $repo '.git/hooks/reference-transaction')
            Invoke-ReviewButton 'ref-review-apply'
            $deadline=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
            while([RevGroveProbe]::ReadShared($timing) -notmatch 'ref-review-error'){
                $probe.Observe()
                if($probe.Clock.Elapsed.TotalSeconds -gt $deadline){throw 'Missing reference policy rejection.'}
                [Threading.Thread]::Sleep(60)
            }
            Assert-Review ((Invoke-ReviewGit @('rev-parse','refs/heads/spare')) -eq $old -and
                @(Read-Recovery 'branches').Count -eq 1) 'new reference hook blocked the reviewed change without creating another recovery ref'
            Invoke-ReviewButton 'ref-review-close'
            $events=[RevGroveProbe]::ReadShared($timing)
            Assert-Review (([regex]::Matches($events,'ref-review-applied')).Count -eq 2 -and
                ([regex]::Matches($events,'ref-review-restored')).Count -eq 2) 'two confirmed changes and two confirmed restores'
        }
    }finally{
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose() -and $probe.Child.WaitForExit(20000)){
                $report[$label]=$probe.Child.ExitCode
            }
        } finally {$probe.Dispose()}
    }
    Assert-Review (!$probe.Forced -and $report[$label] -eq 0) "$label process exited normally"
}

try {
    $null=Invoke-ReviewGit @('init','-q','-b','main','.')
    Assert-Review ([IO.Path]::GetFullPath((Invoke-ReviewGit @('rev-parse','--show-toplevel'))) -eq $repo) 'fixture repository root'
    $null=Invoke-ReviewGit @('config','--local','user.name','Ref Fixture')
    $null=Invoke-ReviewGit @('config','--local','user.email','review@example.invalid')
    $null=Invoke-ReviewGit @('config','--local','core.autocrlf','false')
    $file=Join-Path $repo '中文.txt'
    [IO.File]::WriteAllText($file,'old')
    $null=Invoke-ReviewGit @('add','--','中文.txt')
    $null=Invoke-ReviewGit @('commit','-qm','base')
    $old=Invoke-ReviewGit @('rev-parse','HEAD')
    $null=Invoke-ReviewGit @('branch','spare')
    $null=Invoke-ReviewGit @('config','--local','branch.spare.description','keep')
    $null=Invoke-ReviewGit @('tag','-a','中文/v1','-m','preserve this annotation')
    $annotated=Invoke-ReviewGit @('rev-parse','refs/tags/中文/v1')
    $null=Invoke-ReviewGit @('tag','额外保留')
    [IO.File]::WriteAllText($file,'new')
    $null=Invoke-ReviewGit @('commit','-qam','next')
    $new=Invoke-ReviewGit @('rev-parse','HEAD')
    $null=Invoke-ReviewGit @('tag','light')
    $light=Invoke-ReviewGit @('rev-parse','refs/tags/light')
    $tags=Invoke-ReviewGit @('show-ref','--tags')
    $null=Invoke-ReviewGit @('worktree','add','-q','-b','occupied',$sibling,$old)
    $heads=Invoke-ReviewGit @('show-ref','--heads')
    [IO.File]::WriteAllText($file,'staged')
    $null=Invoke-ReviewGit @('add','--','中文.txt')
    [IO.File]::WriteAllText($file,'unstaged')
    $other=Join-Path $sibling '中文.txt'
    [IO.File]::WriteAllText($other,'other dirty')
    $index=(Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash
    $otherIndex=Join-Path (Invoke-ReviewGit @('-C',$sibling,'rev-parse','--absolute-git-dir')) 'index'
    $beforeOther=(Get-FileHash -LiteralPath $otherIndex).Hash
    $config=(Get-FileHash -LiteralPath (Join-Path $repo '.git/config')).Hash
    Test-ReviewDesktop $true
    Test-ReviewDesktop $false
    Assert-Review ((Invoke-ReviewGit @('show-ref','--heads')) -ceq $heads -and (Invoke-ReviewGit @('symbolic-ref','HEAD')) -eq 'refs/heads/main') 'main HEAD and branch tips preserved'
    Assert-Review ((Invoke-ReviewGit @('-C',$sibling,'symbolic-ref','HEAD')) -eq 'refs/heads/occupied') 'linked worktree remains on occupied branch'
    Assert-Review ((Get-FileHash -LiteralPath (Join-Path $repo '.git/config')).Hash -eq $config) 'branch settings unchanged'
    Assert-Review ((Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash -eq $index -and
        (Get-FileHash -LiteralPath $otherIndex).Hash -eq $beforeOther) 'both index files unchanged'
    Assert-Review ([IO.File]::ReadAllText($file) -ceq 'unstaged' -and [IO.File]::ReadAllText($other) -ceq 'other dirty') 'both worktrees retain unsaved data'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
}
Write-Host "PASS $($report.Checks.Count) local reference checks, $($report.Controls.Count) interactions"
