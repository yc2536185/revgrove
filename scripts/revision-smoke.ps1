#Requires -Version 7.2
[CmdletBinding()]
param(
    [string] $RustExe = (Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [string] $ProbeFile = (Join-Path $PSScriptRoot 'WindowProbe.cs'),
    [ValidateRange(10, 300)] [int] $TimeoutSeconds = 90
)

# Only an isolated fixture and a private Win32 desktop are used. Do not send
# physical input, invoke native pickers or alter the user's clipboard.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) { throw 'This test requires Windows.' }
if (!('RevGroveProbe' -as [type])) { Add-Type -Path $ProbeFile }
if (![RevGroveProbe].GetMethod('Click')) { throw 'The live-layout WindowProbe is required.' }
$root = Split-Path -Parent $PSScriptRoot
$dir = Join-Path $root ('.local\revision-smoke\' + [guid]::NewGuid().ToString('N'))
$repo = Join-Path $dir 'sample'
$data = Join-Path $dir 'data'
$homeDir = Join-Path $dir 'home'
$template = Join-Path $dir 'template'
$null = New-Item -ItemType Directory -Path $repo, $data, $homeDir, $template
Write-Host "Artifacts $dir"
$exe = Join-Path $dir 'revgrove.exe'
Copy-Item -LiteralPath $RustExe -Destination $exe
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$config = Join-Path $dir 'empty.gitconfig'
$null = New-Item -ItemType File -Path $config
$layout = Join-Path $dir 'layout.json'
$states = Join-Path $dir 'revision.jsonl'
$history = Join-Path $dir 'history.jsonl'
$timing = Join-Path $dir 'timings.tsv'

$report = [ordered]@{
    SHA256 = (Get-FileHash -LiteralPath $exe).Hash
    Passed = $false
    Controls = [Collections.Generic.List[string]]::new()
    Checks = [ordered]@{}
    Frames = [Collections.Generic.List[object]]::new()
}
$cursor = @{ Lines = 0; Page = 'history' }
$probe = [RevGroveProbe]::new()

function New-RevisionProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['TEMP'] = $homeDir
    $vars['TMP'] = $homeDir
    $vars['GIT_CEILING_DIRECTORIES'] = $dir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    return $info
}

function Invoke-RevisionGit([string[]] $Arguments) {
    $info = New-RevisionProcess $git
    $info.RedirectStandardOutput = $true
    $info.StandardOutputEncoding = [Text.UTF8Encoding]::new($false)
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    $child = [Diagnostics.Process]::Start($info)
    try {
        $output = $child.StandardOutput.ReadToEndAsync()
        $child.WaitForExit()
        if ($child.ExitCode) { throw "Fixture Git failed ($($child.ExitCode))" }
        return $output.GetAwaiter().GetResult().Trim()
    } finally { $child.Dispose() }
}


function Wait-RevisionState([string] $Event, [string] $Label) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        if (Test-Path -LiteralPath $states) {
            try { $lines = [RevGroveProbe]::ReadRecords($states) } catch [IO.IOException] { $lines = @() }
            while ($cursor.Lines -lt $lines.Count) {
                $line = $lines[$cursor.Lines]
                if (!$line.EndsWith('}')) { break }
                $cursor.Lines++
                $state = $line | ConvertFrom-Json
                if ($state.event -eq 'error' -and $Event -ne 'error') { throw "Revision read failed during $Label" }
                if ($state.event -ne $Event) { continue }
                switch ($Event) {
                    'closed'         { $cursor.Page='history' }
                    'tree'           { $cursor.Page='tree' }
                    'archive-closed' { $cursor.Page='tree' }
                    'reflog'         { $cursor.Page='reflog' }
                    'stats'          { $cursor.Page='stats' }
                    'stats-drill'    { $cursor.Page='drill' }
                    'stats-overview' { $cursor.Page='stats' }
                }
                $report.Checks[$Label] = $state
                Write-Host "$Label $Event visible=$($state.visible) depth=$($state.depth) commits=$($state.commits)"
                [Threading.Thread]::Sleep(140)
                return $state
            }
        }
        [Threading.Thread]::Sleep(60)
    }
    throw "No $Event event for $Label. See $states"
}
function Test-RevisionPage($View,[string]$Page) {
    # The sidebar is still painted under an occluding revision dialog.
    if ($Page -eq 'history') {
        return !($View.Keys -cmatch '^(revision-|archive-|stats-)') -and
            $View.Contains('history') -and $View.Contains('commit-0') -and
            $View.Contains('open-revision') -and $View.Contains('open-reflog') -and $View.Contains('open-stats')
    }
    if ($Page -eq 'archive') {return $View.Contains('archive-back') -and !$View.Contains('revision-close')}
    if ($Page -eq 'picker') {return $View.Contains('stats-ref-close') -and $View.Contains('stats-ref-filter') -and !$View.Contains('revision-close')}
    if (!$View.Contains('revision-close') -or $View.Contains('archive-back') -or $View.Contains('stats-ref-close')) {return $false}
    # Tree, log and author rows reuse the same revision-entry-N IDs.
    switch ($Page) {
        'tree' {return $View.Contains('revision-root') -and $View.Contains('revision-tree-search')}
        'reflog' {return $View.Contains('revision-jump') -and $View.Contains('revision-open-event')}
        default {
            $drill = $Page -eq 'drill'
            return $View.Contains('revision-head') -and $View.Contains('revision-all') -and
                $View.Contains('stats-all-authors') -and $View.Contains('stats-overview') -eq $drill -and
                $View.Contains('stats-commit-0') -eq $drill
        }
    }
}

function Invoke-RevisionButton([string] $Id, [switch] $CheckOnly) {
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    $page = if ($Id -like 'archive-*') {'archive'} elseif ($Id -like 'stats-ref-*') {'picker'} else {$cursor.Page}
    $prior = ''
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        $observed = ''
        if ($probe.OwnsWindow() -and !$probe.Minimized() -and (Test-Path -LiteralPath $layout)) {
            try { $view = [RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable }
            catch [IO.IOException] { $view = @{} }
            $bounds = $view[$Id]
            if ($bounds -and $bounds.Count -eq 4 -and $bounds[2] -gt 4 -and $bounds[3] -gt 4 -and
                (Test-RevisionPage $view $page)) {
                $size = $probe.ClientSizeDips()
                if ($bounds[0] -ge 0 -and $bounds[0] -lt $size[0] -and $bounds[1] -ge 0 -and $bounds[1] -lt $size[1]) {
                    $observed = $bounds -join ','
                }
            }
        }
        if ($observed -and $observed -ceq $prior) {
            $report.Frames.Add([ordered]@{Control=$Id;Page=$page;Bounds=$bounds;CheckOnly=$CheckOnly.IsPresent
                EventLine=$cursor.Lines;AtMs=[Math]::Round($probe.Clock.Elapsed.TotalMilliseconds,2)})
            if ($CheckOnly) { return }
            $probe.Click($bounds[0], $bounds[1], $false)
            $report.Controls.Add($Id)
            return
        }
        $prior = $observed
        [Threading.Thread]::Sleep(60)
    }
    throw "No stable $Id control on $page. See $layout"
}

function Wait-RevisionJump([int]$Before,[string]$Target) {
    # close_revision emits 'closed' before jump updates the main history.
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    while ($probe.Clock.Elapsed.TotalSeconds -lt $until) {
        $probe.Observe()
        try { $rows = [RevGroveProbe]::ReadRecords($history) } catch [IO.IOException] { $rows = @() }
        foreach ($line in ($rows | Select-Object -Skip $Before)) {
            $entry = $line | ConvertFrom-Json
            if ($entry.event -ne 'jump') { continue }
            if ($entry.selected -cne $Target) {throw 'Revision jump selected a different commit.'}
            return
        }
        [Threading.Thread]::Sleep(60)
    }
    throw "No new history jump to $Target. See $history"
}

function Read-ArchiveText($Zip,[string]$Name) {
    $entry=$Zip.GetEntry($Name)
    if (!$entry) { throw "Archive entry missing: $Name" }
    $reader=[IO.StreamReader]::new($entry.Open(),[Text.Encoding]::UTF8)
    try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
}

function Test-HostedLinks {
    # Do not click copy controls. No host, browser or clipboard interaction.
    Invoke-RevisionButton 'details'
    Invoke-RevisionButton 'commit-hosted'
    foreach ($id in 'hosted-commit','hosted-request','hosted-issue-0','hosted-issue-1') {
        Invoke-RevisionButton $id -CheckOnly
    }
    $current=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
    if ($current.Contains('hosted-issue-2')) {throw 'Duplicate or cross-provider issue in first preview.'}
    $report.Checks['project preview']=@{Issues=2;HasCurrentBranch=$true}
    Invoke-RevisionButton 'hosted-next'
    Invoke-RevisionButton 'hosted-issue-2' -CheckOnly
    Invoke-RevisionButton 'hosted-request' -CheckOnly
    foreach ($path in $layout,$history,$timing) {
        if ([RevGroveProbe]::ReadShared($path) -match 'sg-link-fixture|sg-denied-marker|merge_request%5B|expand=1') {
            throw 'A remote or generated URL reached telemetry.'
        }
    }
    $report.Checks['nested project preview']=@{Issues=3;HasCurrentBranch=$true}
    Invoke-RevisionButton 'hosted-back'
    Invoke-RevisionButton 'show-commit-files'
}

function Test-Archive([string]$Case,[string]$Oid) {
    $destination=Join-Path $exportDir "$Case-提交 [归档].zip"
    Invoke-RevisionButton 'revision-archive'
    $open=Wait-RevisionState 'archive-open' "$Case open"
    if ($open.commit -ne $Oid) { throw 'Archive started on the wrong commit.' }
    Invoke-RevisionButton 'archive-choose' -CheckOnly
    Invoke-RevisionButton 'archive-path' -CheckOnly
    $probe.Text($destination)
    if ($Case -eq 'cancel') {
        # Both close requests race a real Git process on the private desktop.
        # The window must wait for cancellation, keep the destination absent
        # and permit a fresh preview of the same scope.
        foreach ($close in 'window','escape') {
            Invoke-RevisionButton 'archive-preview'
            if ($close -eq 'window') {
                if (!$probe.RequestClose()) { throw 'Could not post WM_CLOSE to the test window' }
            } else { $probe.Key(0x1B) }
            $null=Wait-RevisionState 'cancelled' "pending $close"
            if ((Test-Path -LiteralPath $destination) -or !$probe.OwnsWindow()) { throw 'An in-flight preview published or lost its window' }
        }
    }
    Invoke-RevisionButton 'archive-preview'
    $preview=Wait-RevisionState 'archive-ready' "$Case preview"
    if ($Case -eq 'whole') {
        Invoke-RevisionButton 'archive-edit'
        Invoke-RevisionButton 'archive-all'
        Invoke-RevisionButton 'archive-preview'
        $preview=Wait-RevisionState 'archive-ready' "$Case scope changed"
    }
    $full= $Case -in 'whole','logged'
    $expected=if ($full) {6} else {4}
    if ($preview.commit -ne $Oid -or $preview.archive.files -ne $expected -or
        $preview.archive.directories -ne 1 -or $preview.archive.scope_depth -ne [int](!$full) -or
        $preview.archive.bytes -le 0 -or (Test-Path -LiteralPath $destination)) {
        throw 'Archive preview did not match the committed export rules.'
    }
    $probe.Key(0x0D)
    Invoke-RevisionButton 'archive-confirm' -CheckOnly
    if (Test-Path -LiteralPath $destination) { throw 'Enter must not publish an archive.' }
    if ($Case -eq 'cancel') {
        $probe.Key(0x1B)
        $null=Wait-RevisionState 'archive-closed' "$Case escape"
        if (Test-Path -LiteralPath $destination) { throw 'Cancellation published a file.' }
        return
    }
    if ($Case -eq 'collision') {
        [IO.File]::WriteAllText($destination,'existing data')
        Invoke-RevisionButton 'archive-confirm'
        $null=Wait-RevisionState 'error' "$Case blocked"
        if ([IO.File]::ReadAllText($destination) -cne 'existing data') { throw 'Destination was overwritten.' }
    } else {
        Invoke-RevisionButton 'archive-confirm'
        $saved=Wait-RevisionState 'archive-saved' "$Case saved"
        $bytes=[IO.File]::ReadAllBytes($destination)
        if ($bytes.Length -ne $preview.archive.bytes -or $bytes.Length -ne $saved.archive.bytes -or
            [Text.Encoding]::ASCII.GetString($bytes,$bytes.Length-$Oid.Length,$Oid.Length) -cne $Oid) {
            throw 'The published ZIP does not match the preview size and commit.'
        }
        $zip=[IO.Compression.ZipFile]::OpenRead($destination)
        try {
            if ($zip.Entries.Count -ne ($expected+1) -or
                [bool]$zip.GetEntry('binary.bin') -ne $full -or
                $zip.GetEntry('中文目录/secret.txt') -or
                (Read-ArchiveText $zip $name) -cne [Text.Encoding]::UTF8.GetString($original) -or
                (Read-ArchiveText $zip '中文目录/meta.txt') -cne $Oid -or
                (Read-ArchiveText $zip '中文目录/pointer.dat') -cne $pointer) {
                throw 'Archive content, scope, LFS pointer or export attributes are wrong.'
            }
        } finally { $zip.Dispose() }
    }
    Invoke-RevisionButton 'archive-back'
    $null=Wait-RevisionState 'archive-closed' "$Case return"
}

try {
    $null = Invoke-RevisionGit @('init', '--quiet', '-b', 'main', '.')
    $actual = Invoke-RevisionGit @('rev-parse', '--show-toplevel')
    if ([IO.Path]::GetFullPath($actual) -ne $repo) { throw 'Unexpected sample repository.' }
    $null = Invoke-RevisionGit @('config','--local','user.name','Revision UI')
    $null = Invoke-RevisionGit @('config','--local','user.email','ui@example.invalid')
    $null = Invoke-RevisionGit @('config','--local','core.autocrlf','false')
    $null = New-Item -ItemType Directory -Path (Join-Path $repo '中文目录')
    $name = '中文目录/-历史 [x].txt'
    $source = Join-Path $repo $name
    $exportDir=Join-Path $dir 'archives'
    while ($exportDir.Length -lt 310) { $exportDir=Join-Path $exportDir '中文目录-123456789' }
    $null=New-Item -ItemType Directory -Path $exportDir
    $pointer="version https://git-lfs.github.com/spec/v1"+[char]10+"oid sha256:$('b'*64)"+[char]10+'size 4096'+[char]10
    [IO.File]::WriteAllText((Join-Path $repo '中文目录/.gitattributes'),"secret.txt export-ignore"+[char]10+"meta.txt export-subst"+[char]10+"*.dat filter=lfs"+[char]10)
    [IO.File]::WriteAllText((Join-Path $repo '中文目录/secret.txt'),'omit this')
    [IO.File]::WriteAllText((Join-Path $repo '中文目录/meta.txt'),'$Format:%H$')
    [IO.File]::WriteAllText((Join-Path $repo '中文目录/pointer.dat'),$pointer)
    $original = [Text.Encoding]::UTF8.GetBytes("原始字节" + [char]10 + 'version one')
    [IO.File]::WriteAllBytes($source, $original)
    [IO.File]::WriteAllBytes((Join-Path $repo 'binary.bin'), [byte[]]@(0,255,7,8,65))
    [IO.File]::WriteAllText((Join-Path $repo 'large.txt'), ('a' * 1048591))
    $null = Invoke-RevisionGit @('add','-A')
    $null = Invoke-RevisionGit @('commit','-qm','first','--date=2001-01-05T00:01:00+00:00')
    $rootId = Invoke-RevisionGit @('rev-parse','HEAD')
    $null = Invoke-RevisionGit @('switch','-q','-c','other')
    $null = Invoke-RevisionGit @('commit','-qm','side','--allow-empty','--author=Side <side@example.invalid>','--date=2001-02-12T03:00:00+00:00')
    $sideId=Invoke-RevisionGit @('rev-parse','HEAD')
    $null = Invoke-RevisionGit @('switch','-q','main')
    $null = Invoke-RevisionGit @('commit','-qm','main #42 #42 #7 !3','--allow-empty')
    $null = Invoke-RevisionGit @('config','--local','remote.origin.url','git@github.com:sg-link-fixture/demo.git')
    $null = Invoke-RevisionGit @('config','--local','remote.lab.url','https://gitlab.com/sg-link-fixture/section/demo.git')
    $null = Invoke-RevisionGit @('config','--local','remote.deny.url','https://github.com/sg-link-fixture/blocked?key=sg-denied-marker')
    $id = Invoke-RevisionGit @('rev-parse','HEAD')
    $blob = Invoke-RevisionGit @('rev-parse',"HEAD:$name")
    $logBefore = Invoke-RevisionGit @('reflog','show','--format=%H','HEAD')
    [IO.File]::WriteAllText($source, 'unsaved checkout bytes')
    $statusBefore = Invoke-RevisionGit @('status','--porcelain=v1')
    $refsBefore = Invoke-RevisionGit @('show-ref')
    $indexBefore = (Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash

    $info = New-RevisionProcess $exe
    $info.Environment['REVGROVE_DATA_DIR'] = $data
    $info.Environment['REVGROVE_TIMINGS'] = $timing
    $info.Environment['REVGROVE_REVISION_TRACE'] = $states
    $info.Environment['REVGROVE_HISTORY_TRACE'] = $history
    $info.Environment['REVGROVE_UI_LAYOUT'] = $layout
    $probe.Start($info, $repo)
    $null = $probe.Child.Handle
    $until = $probe.Clock.Elapsed.TotalSeconds + $TimeoutSeconds
    do {
        $probe.Observe()
        if ($probe.Clock.Elapsed.TotalSeconds -gt $until) { throw 'No history-ready event.' }
        [Threading.Thread]::Sleep(100)
    } until ((Test-Path -LiteralPath $timing) -and ([RevGroveProbe]::ReadShared($timing) -match '\thistory-complete'))

    Test-HostedLinks
    Invoke-RevisionButton 'open-revision'
    $rootTree = Wait-RevisionState 'tree' 'root'
    if ($rootTree.entries -ne 3 -or $rootTree.depth -ne 0 -or $rootTree.commit -ne $id) { throw 'Incorrect pinned tree.' }
    Invoke-RevisionButton 'revision-tree-search'
    $tree=Wait-RevisionState 'catalog' 'recursive tree'
    if ($tree.entries -ne 8 -or $tree.commit -ne $id) {throw 'Incorrect recursive tree scope.'}
    $null=Wait-RevisionState 'file' 'first recursive preview'
    $probe.Text('-历史 [x]')
    $hit=Wait-RevisionState 'file' 'nested preview'
    if ($hit.visible -ne 1 -or $hit.file -ne $blob -or $hit.bytes -ne $original.Length) {throw 'Search failed to read the stored nested blob.'}
    Invoke-RevisionButton 'revision-tree-search'
    $local=Wait-RevisionState 'tree' 'return to directory'
    if ($local.entries -ne 3 -or $local.visible -ne 0) {throw 'A nested item appeared among the root entries.'}
    Invoke-RevisionButton 'revision-clear'
    Invoke-RevisionButton 'revision-entry-0'
    $folder = Wait-RevisionState 'tree' 'Chinese folder'
    $text = Wait-RevisionState 'file' 'stored blob'
    if ($folder.depth -ne 1 -or $text.file -ne $blob -or $text.bytes -ne $original.Length -or $text.hex) {
        throw 'The file preview must come from the commit, not the working tree.'
    }
    Invoke-RevisionButton 'revision-copy' -CheckOnly
    Invoke-RevisionButton 'revision-save' -CheckOnly
    foreach ($scenario in 'cancel','collision','folder','whole') { Test-Archive $scenario $id }
    Invoke-RevisionButton 'revision-up'
    $null = Wait-RevisionState 'tree' 'parent'
    Invoke-RevisionButton 'revision-entry-1'
    $binary = Wait-RevisionState 'file' 'binary'
    if (!$binary.hex -or $binary.bytes -ne 5) { throw 'Binary classification failed.' }
    Invoke-RevisionButton 'revision-entry-2'
    $large = Wait-RevisionState 'file' 'prefix'
    if (!$large.prefix -or $large.bytes -ne 1048591) { throw 'Incorrect preview cap.' }
    Invoke-RevisionButton 'revision-tab-log'
    $log = Wait-RevisionState 'reflog' 'HEAD log'
    if ($log.log -ne @($logBefore -split '\r?\n').Count) { throw 'HEAD log count mismatch.' }
    Invoke-RevisionButton 'revision-entry-2'
    $logged = ($logBefore -split '\r?\n')[2]
    if ((Wait-RevisionState 'selected' 'select older event').log_selection -ne $logged) { throw 'Wrong log record selected.' }
    Invoke-RevisionButton 'revision-open-event'
    if ((Wait-RevisionState 'tree' 'open logged commit').commit -ne $logged) { throw 'Wrong event commit.' }
    Invoke-RevisionButton 'revision-tab-stats'
    $current = Wait-RevisionState 'stats' 'HEAD stats'
    if ($current.all -or $current.commits -ne 2 -or $current.authors -ne 1) { throw 'Incorrect HEAD statistics.' }
    Invoke-RevisionButton 'stats-branch'
    Invoke-RevisionButton 'stats-ref-filter'
    [Threading.Thread]::Sleep(180)
    $probe.Text('refs/heads/other')
    [Threading.Thread]::Sleep(240)
    Invoke-RevisionButton 'stats-ref-item-1'
    $branch=Wait-RevisionState 'stats' 'specific branch'
    if ($branch.statistics.branch_tip -ne $sideId -or $branch.commits -ne 2 -or $branch.authors -ne 2) {
        throw 'Branch statistics did not use the selected snapshot.'
    }
    Invoke-RevisionButton 'revision-entry-1'
    $individual=Wait-RevisionState 'stats' 'branch author'
    if ($individual.statistics.total -ne 1 -or $individual.statistics.branch_tip -ne $sideId) {throw 'Author changed the selected branch.'}
    Invoke-RevisionButton 'stats-bar-0'
    if ((Wait-RevisionState 'stats-drill' 'branch commit').statistics.first -ne $sideId) {throw 'Branch drill-down used HEAD.'}
    Invoke-RevisionButton 'stats-overview'
    $null=Wait-RevisionState 'stats-overview' 'branch return'
    Invoke-RevisionButton 'stats-branch'
    Invoke-RevisionButton 'stats-ref-close'
    Invoke-RevisionButton 'revision-head'
    $again=Wait-RevisionState 'stats' 'restore HEAD'
    if ($again.statistics.branch_tip -or $again.authors -ne 1 -or $again.commits -ne 2) {throw 'HEAD retained the branch selection.'}
    Invoke-RevisionButton 'revision-all'
    $all = Wait-RevisionState 'stats' 'all refs'
    if (!$all.all -or $all.commits -ne 3 -or $all.authors -ne 2) { throw 'Incorrect all-ref statistics.' }
    if ($all.statistics.bars -ne 3 -or $all.statistics.total -ne 3) {throw 'Wrong number of active months.'}
    Invoke-RevisionButton 'stats-weeks'
    $weekly=Wait-RevisionState 'stats' 'weekly buckets'
    if ($weekly.statistics.period -ne 'weeks' -or $weekly.statistics.bars -ne 3) {throw 'Wrong active weeks.'}
    Invoke-RevisionButton 'revision-entry-1'
    $author=Wait-RevisionState 'stats' 'author trend'
    if ($author.statistics.total -ne 1 -or $author.statistics.author -ne 1) {throw 'Wrong author chart.'}
    Invoke-RevisionButton 'stats-bar-0'
    $drill=Wait-RevisionState 'stats-drill' 'author details'
    if ($drill.statistics.rows -ne 1 -or $drill.statistics.first -ne $sideId) {throw 'Author drill-down selected a different commit.'}
    $probe.Key(0x1B)
    $null=Wait-RevisionState 'stats-overview' 'return to author'
    Invoke-RevisionButton 'stats-all-authors'
    $null=Wait-RevisionState 'stats' 'all authors'
    foreach ($period in 'week','month') {
        Invoke-RevisionButton "stats-$period"
        $now=Wait-RevisionState 'stats' "this $period"
        if ($now.statistics.period -ne $period -or $now.statistics.total -ne 1) {throw "Unexpected current $period count."}
    }
    Invoke-RevisionButton 'stats-months'
    $null=Wait-RevisionState 'stats' 'restore months'
    Invoke-RevisionButton 'stats-path'
    # Let GPUI publish the focused editor's text-input handler before WM_CHAR.
    [Threading.Thread]::Sleep(180)
    $probe.Text($name)
    $probe.Key(0x0D)
    $byPath=Wait-RevisionState 'stats' 'literal Chinese path'
    if (!$byPath.statistics.path -or $byPath.statistics.total -ne 1) {throw 'Literal path scope was not applied.'}
    Invoke-RevisionButton 'stats-bar-0'
    if ((Wait-RevisionState 'stats-drill' 'path details').statistics.first -ne $rootId) {throw 'Wrong path commit.'}
    Invoke-RevisionButton 'stats-overview'
    $null=Wait-RevisionState 'stats-overview' 'return to chart'
    Invoke-RevisionButton 'stats-path-clear'
    if ((Wait-RevisionState 'stats' 'reset path').statistics.total -ne 3) {throw 'Clearing path failed.'}
    Invoke-RevisionButton 'stats-tip'
    $fixed=Wait-RevisionState 'stats' 'logged tip stats'
    if ($fixed.commits -ne [int](Invoke-RevisionGit @('rev-list','--count',$logged))) {throw 'Wrong pinned statistics scope.'}
    Invoke-RevisionButton 'revision-tab-tree'
    if ((Wait-RevisionState 'tree' 'pinned event commit').commit -ne $logged) { throw 'The inspected commit changed across tabs.' }
    if ($logged -eq $id) { throw 'Expected an older commit for this archive.' }
    Test-Archive 'logged' $logged
    Invoke-RevisionButton 'revision-close'
    $null = Wait-RevisionState 'closed' 'close'
    Invoke-RevisionButton 'open-reflog'
    $direct = Wait-RevisionState 'reflog' 'direct log'
    $beforeJump = [RevGroveProbe]::ReadRecords($history).Count
    Invoke-RevisionButton 'revision-jump'
    $null = Wait-RevisionState 'closed' 'jump'
    Wait-RevisionJump $beforeJump $direct.log_selection
    Invoke-RevisionButton 'open-stats'
    $null = Wait-RevisionState 'stats' 'direct stats'
    Invoke-RevisionButton 'revision-all'
    $null = Wait-RevisionState 'stats' 'all refs for navigation'
    Invoke-RevisionButton 'revision-entry-1'
    $null=Wait-RevisionState 'stats' 'side author for navigation'
    Invoke-RevisionButton 'stats-bar-0'
    $null=Wait-RevisionState 'stats-drill' 'side author commit list'
    $beforeJump = [RevGroveProbe]::ReadRecords($history).Count
    Invoke-RevisionButton 'stats-commit-0'
    $null=Wait-RevisionState 'closed' 'locate stats commit'
    Wait-RevisionJump $beforeJump $sideId
    $events=@([RevGroveProbe]::ReadRecords($history) | ConvertFrom-Json | Where-Object { $_.event -eq 'jump' })
    if (!$events.Count -or $events[-1].selected -ne $sideId) {throw 'The main history lost the selected chart commit.'}
    Invoke-RevisionButton 'open-stats'
    $null=Wait-RevisionState 'stats' 'reopened stats'
    $probe.Key(0x1B)
    $null = Wait-RevisionState 'closed' 'escape'
    Invoke-RevisionButton 'open-stats' -CheckOnly
    if ((Invoke-RevisionGit @('status','--porcelain=v1')) -ne $statusBefore -or
        (Invoke-RevisionGit @('show-ref')) -ne $refsBefore -or
        (Get-FileHash -LiteralPath (Join-Path $repo '.git/index')).Hash -ne $indexBefore -or
        @(Get-ChildItem -LiteralPath $exportDir -File -Force).Count -ne 4 -or
        @(Get-ChildItem -LiteralPath $homeDir -Filter 'sg-archive-*').Count -ne 0 -or
        (Invoke-RevisionGit @('rev-parse','HEAD')) -ne $id -or
        (Invoke-RevisionGit @('reflog','show','--format=%H','HEAD')) -ne $logBefore -or
        [IO.File]::ReadAllText($source) -ne 'unsaved checkout bytes') {
        throw 'The repository or working file changed.'
    }
    $report.Passed = $true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child -and $probe.RequestClose()) {
            $null = $probe.Child.WaitForExit(30000)
            if ($probe.Child.HasExited) { $report.ExitCode = $probe.Child.ExitCode }
        }
    } finally { $probe.Dispose() }
    $report.Forced = $probe.Forced
    if ($probe.Forced -or $report['ExitCode'] -ne 0) { $report.Passed = $false }
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
}
if (!$report.Passed) { throw 'Revision process failed to close cleanly.' }
Write-Host "PASS $($report.Checks.Count) revision checks"
