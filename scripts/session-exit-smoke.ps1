#Requires -Version 7.2
# All profile changes, lock contention and Git writes are in disposable folders.
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
. "$PSScriptRoot\env.ps1"
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
$root=Join-Path (Split-Path $PSScriptRoot) ('.local\session-exit\'+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $root,"$root\empty","$root\home"
$env:GIT_CONFIG_GLOBAL="$root\empty.gitconfig"
$null=New-Item -ItemType File $env:GIT_CONFIG_GLOBAL
$env:GIT_CONFIG_NOSYSTEM='1'
$env:GIT_ATTR_NOSYSTEM='1'
$env:GIT_TEMPLATE_DIR="$root\empty"
$env:GIT_ALLOW_PROTOCOL='file'
$env:GIT_TERMINAL_PROMPT='0'
$repo="$root\临时 工作树"
git.exe init -q -b main $repo
if ($LASTEXITCODE){throw 'Could not initialize fixture'}
[IO.File]::WriteAllText("$repo\file.txt",'test')
git.exe -C $repo add -- file.txt
if ($LASTEXITCODE){throw 'Could not set up an index'}
git.exe -C $repo -c user.name=Test -c user.email=test@example.invalid commit -q --no-gpg-sign -m 'initial'
if ($LASTEXITCODE){throw 'Could not set up an initial commit'}
[IO.File]::WriteAllText("$repo\file.txt",'staged')
git.exe -C $repo add -- file.txt
if ($LASTEXITCODE){throw 'Could not stage the sample'}
$head=(git.exe -C $repo rev-parse HEAD)
$idx=(Get-FileHash -LiteralPath "$repo\.git\index").Hash
$exe="$root\revgrove.exe"
Copy-Item -LiteralPath $RustExe -Destination $exe
Write-Host "Artifacts $root"
$cases=[Collections.Generic.List[object]]::new()
function Read-ExitLayout {
    if (Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {}
    }
    return @{}
}
function Wait-ExitState([scriptblock]$Ready,[string]$Label) {
    $stop=$probe.Clock.Elapsed.TotalSeconds+30
    do {
        $probe.Observe()
        if (& $Ready) {return}
        Start-Sleep -Milliseconds 50
    } while($probe.Clock.Elapsed.TotalSeconds -lt $stop)
    throw "Timed out on $Label in $work"
}
function Get-ExitEvent([string]$Name) {
    if (!(Test-Path $events)){return 0}
    ([regex]::Matches([RevGroveProbe]::ReadShared($events),[regex]::Escape($Name))).Count
}
function Click-ExitControl([string]$Name, [switch]$Staged) {
    $state=@{Last='';Point=$null}
    Wait-ExitState {
        $last=$state.Last
        $state.Last=''
        $view=Read-ExitLayout
        # Both local panes expose Commit. Switching to the index adds an
        # Unstage button and moves Commit before the Diff has finished loading.
        if ($Staged -and (!$view.Contains('取消暂存文件') -or !$view.Contains('file-0') -or
                !$view.Contains('diff-last-change') -or $view.Contains('recovery'))) {return $false}
        $c=$view[$Name]
        if (!$c -or $c.Count -ne 4 -or $c[2] -lt 4 -or $c[3] -lt 4) {return $false}
        $client=$probe.ClientSizeDips()
        if ($c[0] -lt 0 -or $c[0] -ge $client[0] -or $c[1] -lt 0 -or $c[1] -ge $client[1]) {return $false}
        $state.Last=($c -join ',')+'/'+($client -join ',')
        if ($last -cne $state.Last) {return $false}
        $state.Point=$c
        return $true
    } $Name
    $c=$state.Point
    if ($Mode -eq 'draft') {
        Write-Host "Draft control $Name at $($c[0]),$($c[1]) staged=$Staged"
    }
    $probe.Click($c[0],$c[1],$false)
    Start-Sleep -Milliseconds 200
}
function Request-Exit {
    if (!$probe.RequestClose()){throw 'No private window to close'}
}
function Test-ExitCase([string]$Mode) {
    Write-Host "Testing $Mode"
    $work=Join-Path $root $Mode
    $null=New-Item -ItemType Directory -Path $work,"$work\data"
    $layout="$work\layout.json"
    $events="$work\events.tsv"
    $profilePath="$work\data\session.json"
    $seed=switch($Mode){
        'malformed' {'{"invalid":'}
        'future' {'{"schema":999,"do_not_replace":"外部版本"}'}
        default {'{"schema":2,"light":false}'}
    }
    [IO.File]::WriteAllText($profilePath,$seed)
    $probe=[RevGroveProbe]::new()
    $info=[Diagnostics.ProcessStartInfo]::new()
    $info.FileName=$exe
    $info.WorkingDirectory=$work
    $info.Environment['REVGROVE_DATA_DIR']="$work\data"
    $info.Environment['HOME']="$root\home"
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_TIMINGS']=$events
    $guard=$null
    $copies=@()
    $private='不要保存这份草稿'
    try {
        $probe.Start($info,$repo,$Mode -eq 'readonly')
        Wait-ExitState { (Read-ExitLayout).Contains('theme') -and (Get-ExitEvent 'history-complete') -gt 0 } 'loaded repository'
        if ($Mode -in 'retry','cancel','discard','draft') {
            $guard=[IO.File]::Open("$work\data\session.lock",'OpenOrCreate','ReadWrite','None')
        }
        if ($Mode -eq 'external'){
            $seed='{"schema":2,"library":{"spaces":[{"name":"另一个进程的原始配置"}]}}'
            [IO.File]::WriteAllText($profilePath,$seed)
        }
        $before=(Get-FileHash -LiteralPath $profilePath).Hash
        Click-ExitControl 'theme'
        if ($Mode -eq 'draft'){
            Click-ExitControl 'local'
            Click-ExitControl '已暂存'
            Click-ExitControl '提交已暂存的修改' -Staged
            Wait-ExitState { (Read-ExitLayout).Contains('commit-message') } 'draft field'
            $probe.Text($private)
            Start-Sleep -Milliseconds 200
        }
        Request-Exit
        if ($Mode -ne 'readonly' -and $Mode -ne 'normal') {
            if ($Mode -eq 'draft'){ Click-ExitControl 'draft-quit' }
            Wait-ExitState { (Read-ExitLayout).Contains('session-exit-retry') } 'blocked exit'
            if ($before -ne (Get-FileHash -LiteralPath $profilePath).Hash){throw 'Blocked profile changed'}
            Request-Exit
            $probe.Key(13)
            Start-Sleep -Milliseconds 180
            $probe.Observe()
            if (!(Read-ExitLayout).Contains('session-exit-unsaved')){throw 'Repeat close or Enter bypassed the warning'}
            if ($Mode -in 'cancel','draft'){
                $probe.Key(27)
                Wait-ExitState { !(Read-ExitLayout).Contains('session-exit-retry') } 'return from warning'
                Request-Exit
                if ($Mode -eq 'draft'){Click-ExitControl 'draft-quit'}
                Wait-ExitState { (Read-ExitLayout).Contains('session-exit-retry') } 'second warning'
            }
            if ($Mode -in 'retry','cancel') {
                $blocked=Get-ExitEvent 'session-save-blocked'
                Click-ExitControl 'session-exit-retry'
                Wait-ExitState { (Get-ExitEvent 'session-save-blocked') -gt $blocked } 'second blocked attempt'
                $guard.Dispose()
                Click-ExitControl 'session-exit-retry'
            } else {
                if ($Mode -ne 'discard') {
                    Click-ExitControl 'session-save-copy'
                    Wait-ExitState { (Read-ExitLayout).Contains('session-copy-path') } 'path to a separate session copy'
                    $copies=@(Get-ChildItem -LiteralPath "$work\data" -Filter 'session-copy-*.json')
                    if ($copies.Count -ne 1) {throw 'Exactly one copy expected'}
                    $raw=[IO.File]::ReadAllText($copies[0].FullName)
                    $copy=$raw|ConvertFrom-Json -AsHashtable
                    if (!$copy.light -or $copy.schema -ne 2 -or $copy.library.spaces[0].tabs.Count -ne 1 -or [IO.Path]::GetFullPath($copy.library.spaces[0].tabs[0]) -ne $repo -or $raw.Contains($private)) {
                        throw 'Wrong copy payload'
                    }
                    if ($Mode -eq 'external') {
                        $blocked=Get-ExitEvent 'session-save-blocked'
                        Click-ExitControl 'session-exit-retry'
                        Wait-ExitState { (Get-ExitEvent 'session-save-blocked') -gt $blocked -and (Read-ExitLayout).Contains('session-copy-path') } 'external edit still blocks replacement'
                    }
                }
                Click-ExitControl 'session-exit-unsaved'
            }
        }
        if (!$probe.Child.WaitForExit(10000) -or $probe.Child.ExitCode -ne 0) {throw 'Expected a clean voluntary exit'}
        if ($Mode -in 'normal','retry','cancel') {
            if (!(Get-Content -Raw -LiteralPath $profilePath|ConvertFrom-Json).light) {throw 'New theme was not saved'}
        } elseif ($before -ne (Get-FileHash -LiteralPath $profilePath).Hash) {throw 'Original profile was replaced'}
        if ($Mode -in 'readonly','malformed','future','external' -and [IO.File]::ReadAllText($profilePath) -cne $seed){throw 'Protected session bytes changed'}
        if (@(Get-ChildItem -LiteralPath "$work\data" -Filter 'session-copy-*.json').Count -ne $copies.Count){throw 'Unexpected session copy'}
        if ((Get-Content -LiteralPath $events -Raw).Contains($private)){throw 'A draft leaked to events'}
        $cases.Add([ordered]@{Case=$Mode;Warnings=(Get-ExitEvent 'session-save-blocked');Copies=$copies.Count;Exit=$probe.Child.ExitCode})
    } finally {
        if ($guard){$guard.Dispose()}
        $probe.Dispose()
    }
    if ($probe.Forced){throw 'Forced termination in profile test'}
}
foreach($case in 'normal','retry','cancel','discard','external','malformed','future','readonly','draft') { Test-ExitCase $case }
if ((git.exe -C $repo rev-parse HEAD) -cne $head -or (Get-FileHash -LiteralPath "$repo\.git\index").Hash -cne $idx -or
    [IO.File]::ReadAllText("$repo\file.txt") -cne 'staged') {throw 'Unexpected Git change'}
[ordered]@{Passed=$true;SHA256=(Get-FileHash -LiteralPath $exe).Hash;Cases=$cases.ToArray()} |
    ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$root\results.json" -Encoding utf8NoBOM
Write-Host "PASS $($cases.Count) private profile sessions with contention, copy, retry, conflict and draft protection"
