#Requires -Version 7.2
# Verify against the matching scripts and the original JSON, offline. The
# fixture can already be gone, and the verifier may have a different TEMP.
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $ExplorerReport,
    [Parameter(Mandatory)] [string] $ExpectedExeSha256
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# JsonElement's typed readers reject coercions such as "false", null exit
# codes and fractional counts. GetProperty alone would accept duplicate keys.
function Assert-ExplorerObject([Text.Json.JsonElement] $Object) {
    $keys = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($property in $Object.EnumerateObject()) {
        if (!$keys.Add($property.Name)) { throw 'Ambiguous field' }
    }
}

function Test-ExplorerLeaf([string] $Leaf) {
    return $Leaf.Length -gt 0 -and $Leaf -cnotmatch '[. ]\z' -and
        $Leaf.IndexOfAny([IO.Path]::GetInvalidFileNameChars()) -lt 0
}

$stage = 'report'
$document = $null
try {
    $path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ExplorerReport)
    $run = [IO.Path]::GetDirectoryName($path)
    $id = [IO.Path]::GetFileName($run)
    if ($id -cnotmatch '\A[0-9a-f]{32}\z') { throw 'Invalid run ID' }
    $bytes = [IO.File]::ReadAllBytes($path)
    $document = [Text.Json.JsonDocument]::Parse([ReadOnlyMemory[byte]]$bytes, [Text.Json.JsonDocumentOptions]::new())
    $report = $document.RootElement
    Assert-ExplorerObject $report
    $ordinal = [StringComparer]::Ordinal
    $windows = [StringComparer]::OrdinalIgnoreCase
    $stage = 'executable hash'
    $sha = $report.GetProperty('SHA256').GetString()
    if ($ExpectedExeSha256 -cnotmatch '\A[A-Fa-f0-9]{64}\z' -or !$windows.Equals($sha, $ExpectedExeSha256)) {
        throw 'Unexpected SHA256'
    }
    $stage = 'probe inputs'
    $recorded = $report.GetProperty('Inputs')
    Assert-ExplorerObject $recorded
    $expected = & "$PSScriptRoot\window-inputs.ps1"
    if (@($recorded.EnumerateObject()).Count -ne $expected.Count) { throw 'Unexpected probe inventory' }
    foreach ($name in $expected.Keys) {
        if (!$recorded.GetProperty($name).ValueEquals($expected[$name])) { throw 'Changed probe script' }
    }
    $stage = 'application exit'
    $failure = [Text.Json.JsonElement]::new()
    if (!$report.GetProperty('Passed').GetBoolean() -or $report.GetProperty('Forced').GetBoolean() -or
        $report.TryGetProperty('Failure', [ref]$failure)) {
        throw 'Unsuccessful run'
    }
    foreach ($field in 'MainExitCode', 'ReadOnlyExitCode', 'ConflictExitCode', 'ExitCode') {
        if ($report.GetProperty($field).GetInt32() -ne 0) { throw 'Nonzero exit' }
    }

    $stage = 'fixture'
    $fixture = $report.GetProperty('Fixture').GetString()
    if ($fixture -cnotmatch '\A[A-Za-z]:\\' -or
        !$ordinal.Equals([IO.Path]::GetFileName($fixture), "sg-explorer-window-$id")) {
        throw 'Unexpected fixture'
    }
    foreach ($part in $fixture.Substring(3).Split('\')) {
        if (!(Test-ExplorerLeaf $part)) { throw 'Invalid component' }
    }
    $repo = "$fixture\中文 仓库"
    if (!$windows.Equals($report.GetProperty('GitRoot').GetString(), $repo.Replace('\','/'))) {
        throw 'Unexpected Git root'
    }
    $linked = "$fixture\关联 工作树 02"
    $conflict = "$fixture\资源管理器 冲突仓库\合并 目录"
    $data = "$run\data"
    $changed = "$repo\变更 100% & (1), 中文.cmd"
    $unmerged = "$conflict\待解决, 冲突文件.txt"

    # The declaration and the measured window must each match this table.
    # Removing a case after matching also rejects duplicates in any order.
    $targets = [hashtable]::new(@{
        'toolbar' = $repo
        'ctrl-e' = $repo
        'palette' = $repo
        'active-tab' = $repo
        'background-tab' = $linked
        'overview' = $linked
        'tree-explorer' = $linked
        'settings' = $data
        'file-reveal' = $repo
        'recovery-root' = "$data\recovery"
        'recovery-location' = "$data\recovery\sg-recovery-$id"
        'read-only-file' = $repo
        'conflict-locate' = $conflict
        'conflict-explorer' = $conflict
    }, $ordinal)
    $files = [hashtable]::new(@{
        'file-reveal' = $changed
        'read-only-file' = $changed
        'conflict-locate' = $unmerged
        'conflict-explorer' = $unmerged
    }, $ordinal)
    $denials = [hashtable]::new(@{
        'tree-replaced' = 'tree-reveal-rejected'
        'tree-missing' = 'tree-reveal-rejected'
        'missing-file' = 'explorer-item-rejected'
    }, $ordinal)
    $stage = 'case inventory'
    $positive = $report.GetProperty('ShellChecks')
    $negative = $report.GetProperty('Negatives')
    if ($positive.GetArrayLength() -ne $targets.Count -or $negative.GetArrayLength() -ne $denials.Count) {
        throw 'Unexpected number of cases'
    }
    $checks = [hashtable]::new($ordinal)
    foreach ($check in $report.GetProperty('Checks').EnumerateArray()) {
        $checks[$check.GetString()]++
    }
    $closed = $preserved = 0
    foreach ($case in $positive.EnumerateArray()) {
        $stage = 'target name'
        Assert-ExplorerObject $case
        $name = $case.GetProperty('Name').GetString()
        if (!$targets.ContainsKey($name)) { throw 'Unknown or duplicate name' }
        $directory = $targets[$name]
        $targets.Remove($name)
        $stage = "$name observation"
        $evidence = $case.GetProperty('Evidence')
        Assert-ExplorerObject $evidence
        if (!$evidence.GetProperty('Method').ValueEquals('Shell.Application.Windows') -or
            !$evidence.GetProperty('Confirmed').GetBoolean() -or $evidence.GetProperty('Hwnd').GetInt64() -le 0 -or
            !$windows.Equals($case.GetProperty('Expected').GetString(), $directory) -or
            !$windows.Equals($evidence.GetProperty('Directory').GetString(), $directory)) {
            throw 'Unexpected Shell window'
        }
        $stage = "$name selection"
        $requested = $case.GetProperty('Select').GetString()
        $selected = $evidence.GetProperty('SelectedPath').GetString()
        $count = $evidence.GetProperty('SelectedCount').GetInt32()
        if ($files.ContainsKey($name)) {
            $signal = 'explorer-file-accepted'
            if ($count -ne 1 -or !$windows.Equals($requested, $files[$name]) -or
                !$windows.Equals($selected, $files[$name])) { throw 'Wrong file' }
        } else {
            $signal = 'explorer-folder-accepted'
            if ($requested -or $count -lt 0) { throw 'Invalid directory request' }
            # Explorer may remember a selection. Only a single in-scope item
            # can have a reported path, and it must be a direct child.
            if ($selected) {
                $leaf = [IO.Path]::GetFileName($selected)
                if ($count -ne 1 -or !(Test-ExplorerLeaf $leaf) -or
                    !$windows.Equals($selected, "$directory\$leaf")) { throw 'Wrong child' }
            }
        }
        $stage = "$name acceptance"
        if ($checks["$name reached Shell through $signal"] -ne 1) { throw 'Missing acceptance' }
        $stage = "$name cleanup"
        $cleanup = $case.GetProperty('Cleanup')
        Assert-ExplorerObject $cleanup
        $newWindow = $evidence.GetProperty('NewWindow').GetBoolean()
        $c = $cleanup.GetProperty('Closed').GetInt32()
        $p = $cleanup.GetProperty('Preserved').GetInt32()
        if ($c -notin 0,1 -or $p -notin 0,1 -or $c + $p -ne 1 -or
            ($c -and (!$newWindow -or $count -gt 1 -or ($count -and !$selected)))) {
            throw 'Inconsistent cleanup'
        }
        $closed += $c
        $preserved += $p
    }
    foreach ($case in $negative.EnumerateArray()) {
        $stage = 'refusal name'
        Assert-ExplorerObject $case
        $name = $case.GetProperty('Name').GetString()
        if (!$denials.ContainsKey($name)) { throw 'Unknown or duplicate name' }
        $stage = "$name refusal"
        $evidence = $case.GetProperty('Evidence')
        Assert-ExplorerObject $evidence
        if (!$case.GetProperty('Signal').ValueEquals($denials[$name]) -or $checks["$name rejected"] -ne 1 -or
            !$evidence.GetProperty('Confirmed').GetBoolean() -or $evidence.GetProperty('Samples').GetInt32() -lt 2 -or
            $evidence.GetProperty('ElapsedMilliseconds').GetInt64() -lt 1800) { throw 'Insufficient refusal evidence' }
        $denials.Remove($name)
    }
    [pscustomobject]@{
        SHA256 = $sha.ToUpperInvariant()
        ReportSha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes))
        Targets = $positive.GetArrayLength()
        Files = $files.Count
        Denied = $negative.GetArrayLength()
        Closed = $closed
        Preserved = $preserved
    }
} catch {
    # Untrusted field values and local paths do not belong in the release log.
    throw "Explorer verification failed ($stage)."
} finally {
    if ($document) { $document.Dispose() }
}
