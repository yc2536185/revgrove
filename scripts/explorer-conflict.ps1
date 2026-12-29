# Dot-source after checkout-probe.ps1. The caller supplies Confirm-ExplorerTarget
# and has already stopped the first private window.
function Invoke-ExplorerConflictChecks {
    # The checkout helpers resolve these variables in the caller's scope.
    # Keep the preceding window's evidence and do not reuse its disposed probe.
    $repo = Join-Path $sample '资源管理器 冲突仓库'
    $folder = Join-Path $repo '合并 目录'
    $file = Join-Path $folder '待解决, 冲突文件.txt'
    $relative = '合并 目录/待解决, 冲突文件.txt'
    $layout = Join-Path $run 'conflict-layout.json'
    $events = Join-Path $run 'conflict-events.tsv'
    $null = New-Item -ItemType Directory -Path $repo -ErrorAction Stop
    $null = New-Item -ItemType Directory -Path $folder -ErrorAction Stop
    $null = Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null = Invoke-CheckoutGit @('config','--local','user.name','Explorer fixture')
    $null = Invoke-CheckoutGit @('config','--local','user.email','explorer@example.invalid')
    $null = Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    foreach ($version in 'base','incoming','local') {
        if ($version -eq 'incoming') { $null = Invoke-CheckoutGit @('switch','-q','-c','incoming') }
        if ($version -eq 'local') { $null = Invoke-CheckoutGit @('switch','-q','main') }
        [IO.File]::WriteAllText($file, "合并测试$([char]10)$version$([char]10)")
        $null = Invoke-CheckoutGit @('add','--',$relative)
        $null = Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m',$version)
    }

    # Invoke-CheckoutGit expects exit 0. This local merge must instead
    # report a conflict and leave the original three stages in the index.
    $start = New-CheckoutProcess $git
    foreach ($arg in 'merge','--no-edit','--no-commit','incoming') { $start.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($start)
    try {
        $child.WaitForExit()
        if ($child.ExitCode -ne 1) { throw "Expected a merge conflict, got exit $($child.ExitCode)." }
    } finally { $child.Dispose() }
    $stages = Invoke-CheckoutGit @('ls-files','--unmerged','-z')
    $entries = $stages.Split([char]0, [StringSplitOptions]::RemoveEmptyEntries)
    if ($entries.Count -ne 3) { throw 'Expected one file with three conflict stages.' }
    foreach ($stage in 1..3) {
        if (!$entries[$stage-1].EndsWith(" $stage$([char]9)$relative", [StringComparison]::Ordinal)) {
            throw "Unexpected path or order for conflict stage $stage."
        }
    }
    $heads = Invoke-CheckoutGit @('rev-parse','HEAD','MERGE_HEAD')
    $hash = (Get-FileHash -LiteralPath $file).Hash
    $status = Invoke-CheckoutGit @('status','--porcelain=v1','-z')
    Test-CheckoutValue $status "UU $relative$([char]0)" 'fixture has one unresolved conflict'

    $report.ReadOnlyExitCode = $report.ExitCode
    $report.ExitCode = $null
    $probe = [RevGroveProbe]::new()
    try {
        Start-CheckoutWindow -Argument $repo
        Invoke-CheckoutStep 'sequence-banner' 'sequence-ready'
        Wait-CheckoutCondition 'current operation shows the unresolved file' {
            $v = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            $v.Contains('hub-state') -and $v.Contains('conflict-locate') -and
                $v.Contains('conflict-inspect') -and !$v.Contains('conflict-explorer')
        }
        Confirm-ExplorerTarget -Name 'conflict-locate' -Root $sample -Directory $folder -SelectedPath $file -Action {
            Invoke-CheckoutClick 'conflict-locate'
        }
        Invoke-CheckoutStep 'conflict-inspect' 'conflict-ready'
        Wait-CheckoutCondition 'conflict inspector finished painting' {
            $v = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            $v.Contains('conflict-explorer') -and $v.Contains('conflict-both') -and $v.Contains('conflict-close')
        }
        Confirm-ExplorerTarget -Name 'conflict-explorer' -Root $sample -Directory $folder -SelectedPath $file -Action {
            Invoke-CheckoutClick 'conflict-explorer'
        }
        Invoke-CheckoutClick 'conflict-close'
        Wait-CheckoutCondition 'returned to the unresolved conflict list' {
            $v = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
            $v.Contains('conflict-locate') -and !$v.Contains('conflict-explorer') -and !$v.Contains('conflict-close')
        }
    } catch {
        $report.Passed = $false
        $report.Failure = $_.Exception.Message
        throw
    } finally {
        Stop-CheckoutWindow
    }
    if ($report.Forced -or $report.ExitCode -ne 0) { throw 'The conflict window did not exit normally.' }
    $report.ConflictExitCode = $report.ExitCode
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD','MERGE_HEAD')) $heads 'conflict HEAD and MERGE_HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--unmerged','-z')) $stages 'all three conflict stages unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $file).Hash $hash 'conflict file bytes unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('status','--porcelain=v1','-z')) $status 'merge remains unresolved after both Explorer requests'
}
