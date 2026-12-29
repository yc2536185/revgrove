# Run via diff-smoke.ps1. Only the private fixture and owned desktop are used.
if (!(Get-Variable -Name probe -ErrorAction Ignore) -or !$probe.OwnsWindow()) {
    throw 'Run diff-smoke.ps1 -Case ConflictDraft.'
}
$file=Join-Path $repo 'conflict.txt'
$original=(Get-FileHash -LiteralPath $file).Hash
$stages=Invoke-SampleGit @('ls-files','--unmerged','-z')
function Test-ConflictOriginal([string]$Label) {
    if ((Get-FileHash -LiteralPath $file).Hash -ne $original -or
        (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $stages) {
        throw "Conflict content changed at $Label."
    }
    $report.Checks[$Label]=$true
}
function Test-ConflictColumns([int]$Count,[int]$Height) {
    Wait-DiffCheck "logical lines share a baseline across $Count panes" {
        $v=Get-DiffLayout
        if (!$v.Contains('conflict-line-3')) {return $false}
        $first=$v['conflict-line-3'][1]
        for ($c=0;$c -lt $Count;$c++) {
            $a=$v["conflict-line-$(3+$c)"]
            $b=$v["conflict-line-$(6+$c)"]
            if (!$a -or !$b -or [math]::Abs($a[1]-$first) -gt 1 -or
                [math]::Abs($b[1]-$first-$Height) -gt 1) {return $false}
        }
        return $true
    }
}

Invoke-ConflictStep 'sequence-banner' 'sequence-ready'
Wait-DiffEvent 'sequence-ready'
Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
Wait-DiffEvent 'conflict-ready'
Wait-DiffCheck 'raw stage copy controls, without sending clipboard input' {
    $v=Get-DiffLayout
    $v.Contains('copy-conflict-2') -and $v.Contains('copy-conflict-3')
}
if ($ReadOnly) {
    Wait-DiffCheck 'no draft or resolution in a read-only window' {
        $v=Get-DiffLayout
        $v.Contains('conflict-close') -and !$v.Contains('conflict-blocks') -and
            !$v.Contains('conflict-merge-tool') -and !$v.Contains('resolve-ours')
    }
    Invoke-ConflictStep 'conflict-refresh' 'conflict-ready' -With 'conflict-both'
    Wait-DiffEvent 'conflict-ready' 2
    Invoke-ConflictStep 'conflict-close' -With 'conflict-both'
    Invoke-ConflictStep 'conflict-inspect' -ObserveOnly
    Test-ConflictOriginal 'read-only inspection left all bytes intact'
    return
}

Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
Test-ConflictColumns 2 44
Invoke-ConflictStep 'block-base' -With 'block-ours'
Test-ConflictColumns 3 66
Save-ImageFrame 'draft-columns'
Invoke-ConflictStep 'block-edit' 'conflict-edit-open' -With 'block-ours'
Wait-DiffEvent 'conflict-edit-open'
Send-ConflictText Block '保留草稿'
$probe.Key(0x1b)
Wait-DiffEvent 'conflict-protect edit'
Invoke-ConflictStep 'conflict-keep' -ObserveOnly
$probe.Key(0x1b)
Wait-DiffEvent 'conflict-keep'
Wait-DiffCheck 'Escape dismissed only the discard prompt' { (Get-DiffLayout).Contains('block-field') }
Invoke-ConflictStep 'block-field' -With 'block-save-edit' -ObserveOnly -Focused
if (!$probe.RequestClose()) {throw 'Cannot request private window close.'}
Wait-DiffEvent 'conflict-protect window'
Wait-DiffCheck 'window close requires an explicit decision' {
    $v=Get-DiffLayout
    $v.Contains('conflict-keep') -and $v.Contains('conflict-discard') -and !$v.Contains('plan-confirm')
}
Save-ImageFrame 'draft-protected'
Invoke-ConflictStep 'conflict-keep' 'conflict-keep'
Invoke-ConflictStep 'block-save-edit' 'conflict-block-chosen' -With 'block-field'
Wait-DiffEvent 'conflict-block-chosen'
Invoke-ConflictStep 'block-theirs' 'conflict-block-chosen' -With 'block-edit'
Invoke-ConflictStep 'block-reset' 'conflict-block-chosen' -With 'block-edit'
Wait-DiffCheck 'switching or resetting keeps the custom fragment' { (Get-DiffLayout).Contains('block-recover-edit') }
Save-ImageFrame 'draft-restore'
Invoke-ConflictStep 'block-recover-edit' 'conflict-block-chosen' -With 'block-edit'
Invoke-ConflictStep 'block-next' -With 'block-edit'
Invoke-ConflictStep 'block-ours' 'conflict-block-chosen' -With 'block-edit'
Invoke-ConflictStep 'block-next' -With 'block-edit'
Invoke-ConflictStep 'block-theirs' 'conflict-block-chosen' -With 'block-edit'
Wait-DiffCheck 'all three choices present' { (Get-DiffLayout).Contains('block-preview') }
Invoke-ConflictStep 'block-preview' -With 'block-edit' -ObserveOnly
$probe.Key(0x74)
Wait-DiffEvent 'conflict-protect reload'
Invoke-ConflictStep 'conflict-keep' 'conflict-keep'
Invoke-ConflictStep 'block-back' -With 'block-preview'
Invoke-ConflictStep 'resolve-theirs' -With 'conflict-blocks' -ObserveOnly
$probe.Key(0x1b)
Wait-DiffEvent 'conflict-protect close'
Invoke-ConflictStep 'conflict-keep' 'conflict-keep'
Invoke-ConflictStep 'resolve-theirs' 'conflict-protect other' -With 'conflict-blocks'
Wait-DiffEvent 'conflict-protect other'
Invoke-ConflictStep 'conflict-discard' 'conflict-accept other','plan-ready'
Wait-DiffCheck 'alternative has a separate approval' { (Get-DiffLayout).Contains('plan-confirm') }
Invoke-ConflictStep 'plan-cancel' -With 'plan-confirm','resolve-theirs' -Without 'plan-retry'
Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
Invoke-ConflictStep 'block-preview' 'conflict-block-preview' -With 'block-back' -Without 'block-draft'
Wait-DiffEvent 'conflict-block-preview'
Invoke-ConflictStep 'block-review' 'plan-ready' -With 'result-edit' -Without 'result-field'
Wait-DiffCheck 'original draft remains after alternative cancellation' { (Get-DiffLayout).Contains('plan-confirm') }
Invoke-ConflictStep 'plan-confirm' -With 'plan-cancel','block-review' -Without 'plan-retry' -ObserveOnly
if (!$probe.RequestClose()) {throw 'Cannot request close over the approval.'}
Wait-DiffEvent 'conflict-protect window' 2
Invoke-ConflictStep 'conflict-keep' 'conflict-keep'
Invoke-ConflictStep 'block-review' 'plan-ready' -With 'result-edit' -Without 'result-field'
Wait-DiffCheck 'cancelled proposal requires revalidation' { (Get-DiffLayout).Contains('plan-confirm') }
Test-ConflictOriginal 'close, reset, reload and cancelled proposals never staged a byte'
Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-ok','sequence-ready' -With 'plan-cancel','block-review' -Without 'plan-retry'
Wait-DiffEvent 'write-ok'
$expected=Get-ConflictContent @('保留草稿') @('mine2') @('in3')
if ([Convert]::ToHexString([IO.File]::ReadAllBytes($file)) -cne
    [Convert]::ToHexString([Text.Encoding]::UTF8.GetBytes($expected)) -or
    (Invoke-SampleGit @('rev-parse',':conflict.txt')) -cne (Invoke-SampleGit @('hash-object','--no-filters','--','conflict.txt'))) {
    throw 'Restored custom input or side choices were altered.'
}
$report.Checks['approved file and index exactly match retained custom input and two choices']=$true
Invoke-ConflictStep 'undo-resolution-0' 'plan-ready'
Invoke-ConflictStep 'plan-confirm' 'plan-confirmed','write-ok','sequence-ready' -With 'plan-cancel','undo-resolution-0' -Without 'plan-retry'
Wait-DiffEvent 'write-ok' 2
Test-ConflictOriginal 'undo exactly restored all stages and markers'
Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
Wait-DiffEvent 'conflict-ready' 2
Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
Invoke-ConflictStep 'block-ours' 'conflict-block-chosen' -With 'block-edit'
Invoke-ConflictStep 'conflict-refresh' 'conflict-protect reload' -With 'block-edit'
Wait-DiffEvent 'conflict-protect reload' 2
Invoke-ConflictStep 'conflict-discard' 'conflict-accept reload','conflict-ready'
Wait-DiffEvent 'conflict-ready' 3
Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
Invoke-ConflictStep 'block-theirs' 'conflict-block-chosen' -With 'block-edit'
Invoke-ConflictStep 'conflict-close' 'conflict-protect close' -With 'block-edit'
Wait-DiffEvent 'conflict-protect close' 2
Invoke-ConflictStep 'conflict-discard' 'conflict-accept close'
Wait-DiffEvent 'conflict-accept close'
Invoke-ConflictStep 'conflict-inspect' 'conflict-ready'
Wait-DiffEvent 'conflict-ready' 4
Invoke-ConflictStep 'conflict-blocks' 'conflict-blocks-open' -With 'conflict-both'
Invoke-ConflictStep 'block-edit' 'conflict-edit-open' -With 'block-ours'
Send-ConflictText Block '仅保留在内存'
if (!$probe.RequestClose()) {throw 'Unable to test confirmed exit.'}
Wait-DiffEvent 'conflict-protect window' 3
$expectDirectExit=$true
Invoke-ConflictStep 'conflict-discard'
if (!$probe.Child.WaitForExit(15000) -or $probe.Child.ExitCode -ne 0 -or
    (Read-ProbeFile $timing) -notmatch 'conflict-accept window') {
    throw 'The explicitly approved window close failed.'
}
Test-ConflictOriginal 'approved draft discard closed normally without changing the conflict'
