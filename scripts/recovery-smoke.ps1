#Requires -Version 7.2
[CmdletBinding()]
param([string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'))
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$script:checks=0
$head="fn main() {`n    example();`n"
$body="    new_line();`n    another();`n"
$original=$head+$body+"}`n"
foreach ($case in @('selection','hunk','files','stale','restore-stale')) {
    $testStale=$case -eq 'stale'
    $testRecover=$case -eq 'restore-stale'
    $steps=@('local','event=1,local-open','expect=diff-cell-23','diff-cell-23','recovery','expect=discard-hunk','expect=discard-selection')
    $steps+=if ($testStale -or $testRecover){'discard-files'}else{"discard-$case"}
    $steps+='expect=plan-confirm'
    if ($testStale) {$steps+='edit-outside'}
    $steps+='plan-confirm'
    if (!$testStale) {
        # The result event precedes the reopened checkout and the next
        # paint. Never send a second operation while the old plan overlaps.
        $steps+=@('event=1,write-ok','event=2,history-complete','absent=plan-cancel','absent=recovery-close',
            'snapshot-edits','expect=recovery','recovery','expect=recover-0','recover-0','expect=plan-confirm')
        if ($testRecover) {$steps+='edit-outside'}
        $steps+='plan-confirm'
    }
    if ($testStale -or $testRecover) {$steps+=@('event=1,write-error','expect=plan-retry','absent=plan-confirm')}
    else {
        # Observe the restored local pane before letting the normal close
        # path run. Record window destruction and process exit independently.
        $steps+=@('event=2,write-ok','event=3,repository-open','event=3,history-complete',
            'absent=plan-cancel','absent=recovery-close','expect=local','expect=file-0')
    }
    $steps+='close-checked'
    $dir=& "$PSScriptRoot\ui-inspect.ps1" -RustExe $RustExe -Sample edits -Steps $steps -ReportDirectory -NoCapture
    $closed=Get-Content -Raw -LiteralPath "$dir\close.json"|ConvertFrom-Json -AsHashtable
    if (!$closed.Passed -or !$closed.WindowReleased -or !$closed.ExitCodeReady -or !$closed.KernelSignaled -or
        !$closed.ProcessCompleted -or $closed.Forced -or $closed.KernelResult -ne 0 -or
        $null -eq $closed.ExitCode -or $closed.ExitCode -ne 0 -or $closed.FinalExitCode -ne 0 -or
        $null -eq $closed.WindowMs -or $closed.WindowMs -gt 3000 -or
        $null -eq $closed.ExitCodeMs -or $closed.ExitCodeMs -gt 8500 -or
        $null -eq $closed.KernelWaitMs -or $closed.KernelWaitMs -gt 30000) {
        throw "$case incomplete window or process shutdown"
    }
    Write-Host "Closed $case window_ms=$($closed.WindowMs) exit_ms=$($closed.ExitCodeMs) kernel_ms=$($closed.KernelWaitMs) exit=$($closed.FinalExitCode)"
    $records=[RevGroveProbe]::ReadRecords("$dir\events.tsv")
    $wanted=if ($testStale) {'write-error'} elseif ($testRecover) {'write-ok,write-error'} else {'write-ok,write-ok'}
    $writes=@($records -match '\twrite-(ok|error)$' | ForEach-Object {($_ -split '\t')[-1]})
    if (($writes -join ',') -cne $wanted -or @($records -match '\tplan-confirmed$').Count -ne $writes.Count) {
        throw "$case unexpected write or duplicate confirmation. Inspect $dir"
    }
    if (!$testStale -and !$testRecover) {
        $tail=($records -join "`n" -split '\twrite-ok')[-1]
        if ($tail -notmatch '(?s)\trepository-open\r?\n.*\thistory-complete') {
            throw "$case did not reload the restored checkout before close. Inspect $dir"
        }
    }
    $script:checks+=$steps.Count
    $root="$dir\main"
    $edited=if ($case -eq 'selection') {$head+"    another();`n}`n"}else{$head+"}`n"}
    if (!$testStale -and [IO.File]::ReadAllText("$dir\discarded.txt") -cne $edited) { throw "$case discarded the wrong edits" }
    $want=if ($testRecover) {$edited}else{$original}
    if ($testStale -or $testRecover) {$want+="// changed externally`n"}
    if ([IO.File]::ReadAllText("$root\main.rs") -cne $want) {throw "$case unexpected file content"}
    if ([IO.File]::ReadAllText("$root\新文件.txt") -cne 'user-created') {throw "$case lost untracked changes"}
    if (((git.exe -C $root show :main.rs) -join "`n") -cne ($head+'}') -or $LASTEXITCODE) {throw "$case index was changed"}
    $session=Get-Content -Raw "$dir\data\session.json" | ConvertFrom-Json
    if ($testStale) {
        if ($session.recovery.Count -ne 0) {throw 'Stale plan unexpectedly created a recovery point'}
    } elseif ($session.recovery.Count -ne 1 -or $session.recovery[0].restored -eq $testRecover -or
        !(Test-Path -LiteralPath "$dir\data\recovery\$($session.recovery[0].id)\contents.bin")) {throw "$case inconsistent recovery metadata"}
}
Write-Host "PASS $script:checks private desktop steps covering discard, recovery, external edits and index isolation"