# Dot sourced by diff-smoke.ps1 on its isolated desktop only.
if (!(Get-Variable -Name probe -ErrorAction Ignore) -or !$probe.OwnsWindow()) {
    throw 'Run diff-smoke.ps1 -Case ExternalMerge.'
}
$file=Join-Path $repo 'conflict.txt'
$original=(Get-FileHash -LiteralPath $file).Hash
$unmerged=Invoke-SampleGit @('ls-files','--unmerged','-z')

function Test-MergeOriginal([string] $Label) {
    if ((Get-FileHash -LiteralPath $file).Hash -ne $original -or
        (Invoke-SampleGit @('ls-files','--unmerged','-z')) -cne $unmerged) {
        throw "Original checkout or stages changed at $Label."
    }
    $report.Checks[$Label]=$true
}
function Wait-MergeCleanup([string] $Label) {
    Wait-DiffCheck $Label {
        !(Get-ChildItem -LiteralPath $temporaryDir -Directory -Filter 'sg-merge-*')
    }
}
function Wait-MergeFrame([string]$Label,[string[]]$Required,[string[]]$Hidden=@(),[switch]$PathFocus) {
    # Events precede repaint. Match controls in a single frame and require
    # stable geometry before returning to the one-shot input or click.
    $seen=@{Previous=''}
    Wait-DiffCheck $Label {
        $previous=$seen.Previous
        $seen.Previous=''
        $frame=Get-DiffLayout
        foreach ($key in $Hidden) {
            if ($frame.Contains($key)) {return $false}
        }
        $client=$probe.ClientSizeDips()
        $bounds=@()
        foreach ($key in $Required) {
            $b=$frame[$key]
            if (!$b -or $b.Count -ne 4 -or $b[2] -le 4 -or $b[3] -le 4 -or
                $b[0] -lt 0 -or $b[1] -lt 0 -or $b[0] -ge $client[0] -or $b[1] -ge $client[1]) {return $false}
            $bounds+=$b
        }
        if ($PathFocus) {
            $field=$frame['merge-tool-path']
            $ready=$frame['text-input-ready']
            if (!$field -or !$ready -or $ready.Count -ne 4 -or $ready[2] -lt 3 -or $ready[3] -lt 3 -or
                [Math]::Abs($ready[0]-$field[0])+2 -gt $field[2]/2 -or
                [Math]::Abs($ready[1]-$field[1])+2 -gt $field[3]/2) {return $false}
            $bounds+=$ready
        }
        $seen.Previous=$bounds -join ','
        return $seen.Previous -ceq $previous
    }
}

$mergeEditor=@('merge-tool-path','merge-tool-check','merge-tool-browse','merge-tool-back')
$mergeReview=@('merge-tool-back','merge-tool-review')
$mergeCovered=@('plan-cancel','plan-confirm','plan-retry','plan-preview','conflict-keep','conflict-discard')
$mergeEmpty=$mergeCovered+@('merge-tool-clear','merge-tool-launch','merge-tool-review')

function Invoke-MergeMock([string] $Mode,[string] $Name,[int] $Count) {
    [IO.File]::WriteAllText((Join-Path $toolsDir 'mode.txt'),$Mode)
    if ($Mode -in 'nonzero','markers','save') {
        Wait-MergeFrame "remembered tool ready for $Mode" ($mergeEditor+'merge-tool-clear') $mergeCovered
    }
    Invoke-DiffButton 'merge-tool-check'
    Wait-DiffEvent 'merge-tool-checked' $Count
    Wait-DiffCheck "launch gated $Mode" {
        $view=Get-DiffLayout
        $view.Contains('merge-tool-launch') -and !$view.Contains('merge-tool-review') -and
            !$view.Contains('merge-tool-path') -and !$view.Contains('plan-confirm')
    }
    if ((Test-Path -LiteralPath (Join-Path $toolsDir "$Mode.ready")) -or
        (Get-ChildItem -LiteralPath $temporaryDir -Directory -Filter 'sg-merge-*')) {
        throw 'Executable check started a program or created merge copies before confirmation.'
    }
    if ($Mode -eq 'wait') { Save-ImageFrame 'merge-trust' }
    Invoke-DiffButton 'merge-tool-launch'
    Wait-DiffEvent 'merge-tool-started' $Count
    Wait-DiffCheck "mock checked arguments, bytes and environment $Mode" {
        $errorPath=Join-Path $toolsDir 'probe.error'
        if (Test-Path -LiteralPath $errorPath) { throw [IO.File]::ReadAllText($errorPath) }
        (Read-ProbeFile (Join-Path $toolsDir "$Mode.ready")) -ceq $Name
    }
}

Invoke-DiffButton 'sequence-banner'
Wait-DiffEvent 'sequence-ready'
Invoke-DiffButton 'conflict-inspect'
Wait-DiffEvent 'conflict-ready'
if ($ReadOnly) {
    Wait-DiffCheck 'read-only has no external program settings, launch or approval' {
        $v=Get-DiffLayout
        $v.Contains('conflict-both') -and !$v.Contains('conflict-merge-tool') -and
            !$v.Contains('merge-tool-check') -and !$v.Contains('merge-tool-launch') -and !$v.Contains('plan-confirm')
    }
    Save-ImageFrame 'merge-readonly'
    Invoke-DiffButton 'conflict-close'
    Test-MergeOriginal 'read-only preserved original bytes and stages'
    Wait-MergeCleanup 'read-only created no tool copies'
    if (Test-Path -LiteralPath (Join-Path $data 'session.json')) { throw 'Read-only mode wrote settings.' }
    return
}

# Compile our own fixture with project-local LLVM/CRT and pinned rustup.
$toolsDir=Join-Path $run '模拟 & tools'
$null=New-Item -ItemType Directory -Path $toolsDir
$kd=Join-Path $toolsDir 'KDiff3.exe'
$bc=Join-Path $toolsDir 'BComp.exe'
$build=New-DiffProcess (Join-Path $PSHOME 'pwsh.exe')
$build.WorkingDirectory=$root
$build.Environment['REVGROVE_TOOLCHAIN_ROOT']=$toolRoot
$build.Environment['REVGROVE_PROBE_OUTPUT']=$kd
$build.RedirectStandardError=$true
$code={
    $ErrorActionPreference='Stop'
    . .\scripts\env.ps1
    & "$env:CARGO_HOME\bin\rustc.exe" --edition=2024 --target=x86_64-pc-windows-msvc -C codegen-units=1 -C "linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER" .\scripts\merge-tool-probe.rs -o $env:REVGROVE_PROBE_OUTPUT
    exit $LASTEXITCODE
}
foreach ($arg in '-NoLogo','-NoProfile','-NonInteractive','-Command',$code.ToString()) { $build.ArgumentList.Add($arg) }
$compiler=[Diagnostics.Process]::Start($build)
try {
    $err=$compiler.StandardError.ReadToEndAsync()
    $compiler.WaitForExit()
    if ($compiler.ExitCode -ne 0) { throw $err.GetAwaiter().GetResult() }
} finally { $compiler.Dispose() }
Copy-Item -LiteralPath $kd -Destination $bc
Copy-Item -LiteralPath $file -Destination (Join-Path $toolsDir 'initial.bin')
Invoke-DiffButton 'conflict-merge-tool'
Wait-DiffEvent 'merge-tool-open'
Wait-DiffCheck 'program selector and path field' {
    $v=Get-DiffLayout
    $v.Contains('merge-tool-path') -and $v.Contains('merge-tool-browse') -and !$v.Contains('merge-tool-launch')
}
Wait-MergeFrame 'first path editor has input focus' $mergeEditor $mergeEmpty -PathFocus
$probe.Text('not-a-tool.cmd')
Invoke-DiffButton 'merge-tool-check'
Wait-DiffEvent 'merge-tool-rejected'
Wait-MergeFrame 'rejected tool returned to configuration' $mergeEditor $mergeEmpty
Invoke-DiffButton 'merge-tool-back'
Wait-DiffEvent 'merge-tool-back'
Invoke-DiffButton 'conflict-merge-tool'
Wait-DiffEvent 'merge-tool-open' 2
Wait-MergeFrame 'reopened KDiff3 path editor has input focus' $mergeEditor $mergeEmpty -PathFocus
$probe.Text($kd)
Save-ImageFrame 'merge-configure'
Invoke-MergeMock 'wait' 'KDiff3.exe' 1
if (!$probe.RequestClose()) { throw 'Could not request private window close.' }
Wait-DiffEvent 'merge-tool-close-blocked'
Wait-DiffCheck 'running program protects inspector and application close' {
    $v=Get-DiffLayout
    $probe.OwnsWindow() -and $v.Contains('merge-tool-abandon') -and !$v.Contains('conflict-close') -and
        !$v.Contains('merge-tool-back') -and !$v.Contains('merge-tool-review')
}
Save-ImageFrame 'merge-running'
Invoke-DiffButton 'merge-tool-abandon'
Wait-DiffEvent 'merge-tool-abandoned'
Save-ImageFrame 'merge-abandoned'
[IO.File]::WriteAllText((Join-Path $toolsDir 'release'),'finish')
Wait-MergeCleanup 'abandoned result ignored and released after mock exit'
Test-MergeOriginal 'abandon preserved original conflict'
Invoke-DiffButton 'merge-tool-back'
Wait-DiffEvent 'merge-tool-back' 2
Invoke-DiffButton 'conflict-merge-tool'
Wait-DiffEvent 'merge-tool-open' 3
Wait-DiffCheck 'remembered path can be cleared' { (Get-DiffLayout).Contains('merge-tool-clear') }
Invoke-MergeMock 'nonzero' 'KDiff3.exe' 2
Wait-DiffEvent 'merge-tool-failed'
Wait-MergeCleanup 'nonzero exit discarded copies'
Invoke-MergeMock 'markers' 'KDiff3.exe' 3
Wait-DiffEvent 'merge-tool-failed' 2
Wait-MergeCleanup 'unresolved markers discarded copies'
Test-MergeOriginal 'invalid results preserve the original conflict'
Wait-MergeFrame 'failed tool settings ready to clear' ($mergeEditor+'merge-tool-clear') $mergeCovered
Invoke-DiffButton 'merge-tool-clear'
# Clearing removes a button, resizes the editor and does not itself focus it.
Wait-MergeFrame 'cleared path and resized editor painted' $mergeEditor $mergeEmpty
Invoke-DiffButton 'merge-tool-path'
Wait-MergeFrame 'cleared BComp path editor has input focus' $mergeEditor $mergeEmpty -PathFocus
$probe.Text($bc)
Invoke-MergeMock 'stale' 'BComp.exe' 4
Wait-DiffEvent 'merge-tool-preview'
Invoke-DiffButton 'merge-tool-review'
Wait-DiffCheck 'plan before changed result' { (Get-DiffLayout).Contains('plan-confirm') }
$folders=@(Get-ChildItem -LiteralPath $temporaryDir -Directory -Filter 'sg-merge-*')
if ($folders.Count -ne 1) { throw 'Expected one live detached review folder.' }
[IO.File]::AppendAllText((Join-Path $folders[0].FullName 'result.txt'),'changed')
Invoke-DiffButton 'plan-confirm'
Wait-DiffEvent 'write-error'
Test-MergeOriginal 'stale detached result cannot be staged'
Wait-MergeFrame 'failed plan ready to cancel' @('plan-cancel','plan-retry') @('plan-confirm')
Invoke-DiffButton 'plan-cancel'
# A covered conflict inspector still reports its controls while a plan is open.
Wait-MergeFrame 'cancelled plan uncovered the stale tool result' $mergeReview $mergeCovered
Invoke-DiffButton 'merge-tool-back'
Wait-DiffEvent 'conflict-protect tool'
Invoke-DiffButton 'conflict-keep'
Wait-MergeFrame 'kept stale result available again' $mergeReview $mergeCovered
Invoke-DiffButton 'merge-tool-back'
Invoke-DiffButton 'conflict-discard'
Wait-DiffEvent 'conflict-accept tool'
Wait-MergeCleanup 'closing stale review released all files'
Invoke-DiffButton 'conflict-blocks'
Invoke-DiffButton 'block-ours'
Invoke-DiffButton 'block-back'
Invoke-DiffButton 'conflict-merge-tool'
Wait-DiffEvent 'merge-tool-open' 4
Invoke-MergeMock 'save' 'BComp.exe' 5
Wait-DiffEvent 'merge-tool-preview' 2
Wait-DiffCheck 'tool output is read-only until separate approval' {
    $v=Get-DiffLayout
    $v.Contains('merge-tool-review') -and !$v.Contains('result-edit') -and !$v.Contains('plan-confirm')
}
Save-ImageFrame 'merge-review'
Invoke-DiffButton 'merge-tool-review'
Wait-DiffEvent 'conflict-protect other'
Invoke-DiffButton 'conflict-keep'
Wait-DiffCheck 'rejecting an alternative keeps the tool result and prior block selections' {
    $v=Get-DiffLayout
    $v.Contains('merge-tool-review') -and !$v.Contains('plan-confirm')
}
Wait-MergeFrame 'kept alternative available for fresh review' $mergeReview $mergeCovered
Invoke-DiffButton 'merge-tool-review'
Invoke-DiffButton 'conflict-discard'
Wait-DiffCheck 'final approval separate from review' { (Get-DiffLayout).Contains('plan-confirm') }
Test-MergeOriginal 'no write before approval'
Save-ImageFrame 'merge-confirm'
Invoke-DiffButton 'plan-confirm'
Wait-DiffEvent 'write-ok'
Wait-MergeCleanup 'success released files before undo'
$text=@('头部','三方合并结果','尾行') -join [Environment]::NewLine
$expected=[byte[]]([Text.Encoding]::UTF8.GetPreamble()+[Text.Encoding]::UTF8.GetBytes($text))
$oid=Invoke-SampleGit @('hash-object','--no-filters','--','conflict.txt')
if ([Convert]::ToHexString([IO.File]::ReadAllBytes($file)) -cne [Convert]::ToHexString($expected) -or
    !$oid -or (Invoke-SampleGit @('rev-parse',':conflict.txt')) -cne $oid -or
    (Invoke-SampleGit @('ls-files','--unmerged','-z'))) {throw 'Unexpected staged conflict result.'}
$report.Checks['exact approved bytes and index preserve BOM and CRLF without final newline']=$true
Invoke-DiffButton 'undo-resolution-0'
Invoke-DiffButton 'plan-confirm'
Wait-DiffEvent 'write-ok' 2
Test-MergeOriginal 'undo restored three stages and conflict markers'
