#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [Parameter(Mandatory)][string]$PreviousExe,
    [string]$OlderExe='',
    [switch]$MigrationOnly,
    [ValidateRange(10,180)] [int]$TimeoutSeconds=50
)

# Each window runs on its own private desktop. The only existing inputs are
# the two executables. Profiles, checkouts, metadata and evidence are local.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
if (!$IsWindows) {throw 'Windows is required.'}
. "$PSScriptRoot\release-baselines.ps1"
if (!('RevGroveProbe' -as [type])) {Add-Type -Path (Join-Path $PSScriptRoot 'WindowProbe.cs')}
$rootDir=Join-Path (Split-Path -Parent $PSScriptRoot) ('.local\legacy-checkout-smoke\'+[guid]::NewGuid().ToString('N'))
Write-Host "Artifacts $rootDir"
$repo=Join-Path $rootDir 'parent'
$inner=Join-Path $repo '内层'
$fresh=Join-Path $repo '新目录'
$homeDir=Join-Path $rootDir 'home'
$tempDir=Join-Path $rootDir 'temp'
$template=Join-Path $rootDir 'template'
$config=Join-Path $rootDir 'empty.gitconfig'
$null=New-Item -ItemType Directory -Path $repo,$inner,$fresh,$homeDir,$tempDir,$template
$null=New-Item -ItemType File -Path $config
$previous=Join-Path $rootDir 'previous.exe'
$current=Join-Path $rootDir 'candidate.exe'
$older=Join-Path $rootDir 'older.exe'
Copy-Item -LiteralPath $PreviousExe -Destination $previous
Copy-Item -LiteralPath $RustExe -Destination $current
$git=(Get-Command git.exe -CommandType Application|Select-Object -First 1).Source
$report=[ordered]@{
    Previous=(Assert-SgReleaseImage $previous '0.3.0')
    Rust=(Get-FileHash -LiteralPath $current).Hash
    Passed=$false
    Windows=[Collections.Generic.List[object]]::new()
}
if ($OlderExe -and !$MigrationOnly) {
    Copy-Item -LiteralPath $OlderExe -Destination $older
    $report.Older=Assert-SgReleaseImage $older '0.2.0'
}

function New-LegacyProcess([string] $File) {
    $info = [Diagnostics.ProcessStartInfo]::new($File)
    $info.WorkingDirectory = $repo
    $info.CreateNoWindow = $true
    $info.UseShellExecute = $false
    $vars = $info.Environment
    foreach ($key in @($vars.Keys)) {
        if ($key -match '^(GIT_|SOURCEGIT_|REVGROVE_|XDG_|SSH_|GPG|GNUPG)') { $null = $vars.Remove($key) }
    }
    $vars['HOME'] = $homeDir
    $vars['USERPROFILE'] = $homeDir
    $vars['TMP'] = $tempDir
    $vars['TEMP'] = $tempDir
    $vars['GIT_CEILING_DIRECTORIES'] = $rootDir
    $vars['GIT_CONFIG_GLOBAL'] = $config
    $vars['GIT_CONFIG_NOSYSTEM'] = '1'
    $vars['GIT_ATTR_NOSYSTEM'] = '1'
    $vars['GIT_TEMPLATE_DIR'] = $template
    $vars['GIT_TERMINAL_PROMPT'] = '0'
    $vars['GIT_ALLOW_PROTOCOL'] = 'file'
    $vars['GIT_OPTIONAL_LOCKS'] = '0'
    return $info
}

function Invoke-LegacyGit([string[]] $Arguments) {
    $info = New-LegacyProcess $git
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


function Wait-LegacySignal([string]$Event,[string]$Button='') {
    $end=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
    do {
        $probe.Observe()
        if (Test-Path -LiteralPath $layout) {
            try {$ui=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException] {$ui=@{}}
            if ($Button -and $ui.Contains($Button)) {
                $r=$ui[$Button]
                $probe.Click($r[0],$r[1],$false)
                return
            }
            if (!$Button -and (Test-Path -LiteralPath $timing)) {
                $rows=[RevGroveProbe]::ReadRecords($timing)
                while ($cursor.Line -lt $rows.Count) {
                    $row=$rows[$cursor.Line++]
                    if ($row -match "\t($Event)$") {
                        [Threading.Thread]::Sleep(130)
                        return $Matches[1]
                    }
                }
            }
        }
        [Threading.Thread]::Sleep(75)
    } while ($probe.Clock.Elapsed.TotalSeconds -lt $end)
    throw "No $Event $Button in $caseName"
}

function Test-LegacyWindow([string]$caseName,[string]$Location,[string]$Expected,
    [string]$Source='', [switch]$Old,[switch]$Old02,[switch]$ReadonlyWindow,[string]$Select='') {
    $dir=Join-Path $rootDir $caseName
    $data=Join-Path $dir 'data'
    $null=New-Item -ItemType Directory -Path $data
    $session=Join-Path $data 'session.json'
    if ($Source) {Copy-Item -LiteralPath $Source -Destination $session}
    $timing=Join-Path $dir 'events.tsv'
    $layout=Join-Path $dir 'layout.json'
    $history=Join-Path $dir 'history.jsonl'
    $info=New-LegacyProcess $(if($Old){$previous}elseif($Old02){$older}else{$current})
    $info.WorkingDirectory=$rootDir
    $info.Environment['REVGROVE_DATA_DIR']=$data
    $info.Environment['REVGROVE_TIMINGS']=$timing
    $info.Environment['REVGROVE_UI_LAYOUT']=$layout
    $info.Environment['REVGROVE_HISTORY_TRACE']=$history
    $info.Environment['GIT_TRACE2_EVENT']=(Join-Path $dir 'git.jsonl').Replace('\','/')
    $probe=[RevGroveProbe]::new()
    $cursor=@{Line=0}
    $record=[ordered]@{Case=$caseName;Expected=$Expected;ReadOnly=$ReadonlyWindow.IsPresent;Passed=$false}
    $report.Windows.Add($record)
    try {
        $probe.Start($info,$Location,$ReadonlyWindow.IsPresent)
        if ($Select) {
            if ($Location) {$null=Wait-LegacySignal 'history-complete'}
            Wait-LegacySignal '' $Select
        }
        $event=Wait-LegacySignal 'history-complete|checkout-unavailable|error Load'
        $record.Event=$event
        if ($event -eq 'history-complete') {
            $state=([RevGroveProbe]::ReadRecords($history)|ConvertFrom-Json|Where-Object event -eq 'complete'|Select-Object -Last 1)
            $record.Selected=$state.selected
        }
        if ($Expected -eq 'missing') {
            if ($event -ne 'checkout-unavailable') {throw "Restored an invalid historical root as another checkout ($caseName)."}
            $ui=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
            if ($ui.Contains('action-menu') -or $ui.Contains('commit-0')) {throw "Live checkout controls in $caseName"}
        } elseif ($event -ne 'history-complete' -or $record.Selected -ne $Expected) {
            throw "Unexpected checkout selected in $caseName"
        }
        if ($caseName -eq 'NewFile') {
            $until=$probe.Clock.Elapsed.TotalSeconds+$TimeoutSeconds
            while (!([RevGroveProbe]::ReadRecords($timing) -match '\tlaunch-file-history$')) {
                if ($probe.Clock.Elapsed.TotalSeconds -gt $until) {throw 'File launch was lost.'}
                $probe.Observe()
                [Threading.Thread]::Sleep(80)
            }
        }
        $record.Passed=$true
    } finally {
        try {
            if ($null -ne $probe.Child -and $probe.RequestClose()) {
                $null=$probe.Child.WaitForExit(30000)
                if ($probe.Child.HasExited) {$record.ExitCode=$probe.Child.ExitCode}
            }
        }finally{$probe.Dispose()}
        $record.Forced=$probe.Forced
        if ($record.Forced -or $record['ExitCode'] -ne 0) {$record.Passed=$false}
        $record|ConvertTo-Json|Set-Content -LiteralPath (Join-Path $dir 'results.json') -Encoding utf8NoBOM
    }
    if (!$record.Passed) {throw "Window failed in $caseName"}
    if ($ReadonlyWindow) {
        if ($Source -and (Get-FileHash $Source).Hash -ne (Get-FileHash $session).Hash) {throw "Read-only mode changed $caseName"}
        if (!$Source -and (Test-Path -LiteralPath $session)) {throw 'Read-only mode persisted a new profile.'}
    }
    Write-Host "PASS $caseName"
}

function Get-LegacySnapshot {
    $items=foreach ($root in $repo,$inner) {
        if ([IO.Path]::GetFullPath((Invoke-LegacyGit @('-C',$root,'rev-parse','--show-toplevel'))) -ne $root) {throw 'Wrong fixture root'}
        [ordered]@{
            Head=Invoke-LegacyGit @('-C',$root,'rev-parse','HEAD')
            Refs=Invoke-LegacyGit @('-C',$root,'show-ref')
            Index=(Get-FileHash "$root\.git\index").Hash
            Status=Invoke-LegacyGit @('-C',$root,'status','--porcelain=v1')
        }
    }
    return ($items|ConvertTo-Json -Compress)
}

function Write-LegacyProfile([string]$Name,$Value) {
    $file=Join-Path $rootDir "$Name.input.json"
    $Value|ConvertTo-Json -Depth 12|Set-Content -LiteralPath $file -Encoding utf8NoBOM
    return $file
}

function New-LegacyProfile($items,$tabs) {
    return @{schema=2;library=@{current=0;spaces=@(@{name='旧空间';repos=$items;tabs=$tabs;selected=0})}}
}

function Test-SavedLegacyPaths([string]$Case,[string[]]$Paths,[int]$space=0){
    $saved=Get-Content "$rootDir\$Case\data\session.json" -Raw|ConvertFrom-Json -AsHashtable
    $ws=$saved.library.spaces[$space]
    $normalized=@($ws.tabs|ForEach-Object {[IO.Path]::GetFullPath($_)})
    if ($saved.library.current -ne $space -or ($normalized -join '|') -ne ($Paths -join '|')) {
        throw "Rebound tabs in $Case"
    }
    foreach ($path in $Paths) {
        $items=@($ws.repos|Where-Object {[IO.Path]::GetFullPath($_.path) -eq $path})
        if($items.Count -ne 1 -or !$items[0].verified_root){throw "Missing root guard in $Case"}
    }
}

$meta=[IO.Path]::GetFullPath("$inner\.git")
$detached=[IO.Path]::GetFullPath("$rootDir\offline-inner.git")
foreach($p in $meta,$detached){
    if(!$p.StartsWith($rootDir+'\',[StringComparison]::OrdinalIgnoreCase)){throw 'Unexpected fixture path'}
}
try {
    foreach($root in $repo,$inner){
        $null=Invoke-LegacyGit @('-C',$root,'init','-q','-b','main','.')
        $null=Invoke-LegacyGit @('-C',$root,'config','user.name','Legacy fixture')
        $null=Invoke-LegacyGit @('-C',$root,'config','user.email','fixture@example.invalid')
        $null=Invoke-LegacyGit @('-C',$root,'config','core.autocrlf','false')
    }
    $relative='新目录/clean.txt'
    [IO.File]::WriteAllText((Join-Path $repo $relative),'parent')
    [IO.File]::WriteAllText("$inner\inside.txt",'inner')
    $null=Invoke-LegacyGit @('add','--',$relative)
    $null=Invoke-LegacyGit @('commit','-qm','Outer only')
    $null=Invoke-LegacyGit @('-C',$inner,'add','--','inside.txt')
    $null=Invoke-LegacyGit @('-C',$inner,'commit','-qm','Inner only')
    $parentHead=Invoke-LegacyGit @('rev-parse','HEAD')
    $innerHead=Invoke-LegacyGit @('-C',$inner,'rev-parse','HEAD')
    $report.Outer=$parentHead
    $report.Inner=$innerHead
    $before=Get-LegacySnapshot
    Test-LegacyWindow 'Real03' $inner $innerHead -Old
    $source=Join-Path $rootDir 'Real03\data\session.json'
    $old=Get-Content $source -Raw|ConvertFrom-Json -AsHashtable
    if($old.schema -ne 2 -or $old.library.spaces[0].repos[0].Contains('verified_root') -or
       [IO.Path]::GetFullPath($old.library.spaces[0].tabs[0]) -ne $inner) {throw 'Expected an authentic v0.3.0 session.'}
    if ($report.Contains('Older')) {
        Test-LegacyWindow 'Real02' $inner $innerHead -Old02
        $source02=Join-Path $rootDir 'Real02\data\session.json'
        $old02=Get-Content $source02 -Raw|ConvertFrom-Json -AsHashtable
        if ($old02.library.spaces[0].repos[0].Contains('verified_root') -or
            [IO.Path]::GetFullPath($old02.library.spaces[0].tabs[0]) -ne $inner) {throw 'Unexpected v0.2.0 session.'}
    }
    [IO.Directory]::Move($meta,$detached)
    try{
        Test-LegacyWindow 'Migrated03' '' 'missing' $source
        Test-SavedLegacyPaths 'Migrated03' @($inner)
        if (!$MigrationOnly) {
            if ($report.Contains('Older')) {
                Test-LegacyWindow 'Migrated02' '' 'missing' $source02
                Test-SavedLegacyPaths 'Migrated02' @($inner)
            }
            Test-LegacyWindow 'ReadOnly03' '' 'missing' $source -ReadonlyWindow
            $flat=Write-LegacyProfile 'flat' @{active=0;tabs=@($inner)}
            Test-LegacyWindow 'FlatSession' '' 'missing' $flat
            Test-SavedLegacyPaths 'FlatSession' @($inner)
            $workspaces=New-LegacyProfile @() @()
            $workspaces.library.spaces+=@{name='待恢复';tabs=@($inner);selected=0}
            $spaces=Write-LegacyProfile 'spaces' $workspaces
            Test-LegacyWindow 'UnopenedSpace' '' 'missing' $spaces -Select 'workspace-1'
            Test-SavedLegacyPaths 'UnopenedSpace' @($inner) 1
            Test-LegacyWindow 'OtherSpacePath' $inner 'missing' $spaces
            Test-SavedLegacyPaths 'OtherSpacePath' @($inner)
            $unversioned=Write-LegacyProfile 'pre-schema' @{library=@{current=0;spaces=@(@{name='旧工作空间';tabs=@($inner)})}}
            Test-LegacyWindow 'WorkspaceNoSchema' '' 'missing' $unversioned
            Test-SavedLegacyPaths 'WorkspaceNoSchema' @($inner)
            $catalog=New-LegacyProfile @(@{path=$inner;alias='失效仓库';pinned=$true;group='团队'}) @()
            $only=Write-LegacyProfile 'catalog' $catalog
            Test-LegacyWindow 'CatalogOnly' '' 'missing' $only -Select 'library-0'
            Test-SavedLegacyPaths 'CatalogOnly' @($inner)
            $preserved=(Get-Content "$rootDir\CatalogOnly\data\session.json" -Raw|ConvertFrom-Json -AsHashtable).library.spaces[0].repos[0]
            if ($preserved.alias -cne '失效仓库' -or $preserved.group -cne '团队' -or !$preserved.pinned) {throw 'Lost catalog metadata.'}
            $both=New-LegacyProfile @(@{path=$inner;alias='内层'},@{path=$repo;alias='外层'}) @($inner,$repo)
            $joint=Write-LegacyProfile 'both' $both
            Test-LegacyWindow 'BothCold' '' 'missing' $joint
            Test-SavedLegacyPaths 'BothCold' @($inner,$repo)
            Test-LegacyWindow 'ParentFirst' $repo 'missing' $joint -Select 'tab-1'
            Test-SavedLegacyPaths 'ParentFirst' @($repo,$inner)
            $spelling=$inner.ToLowerInvariant().Replace('\','/')
            Test-LegacyWindow 'SpellingOffline' $spelling 'missing' $source -ReadonlyWindow
            $variant=($fresh+'\..').ToLowerInvariant().Replace('\','/')
            $caseOnly=Write-LegacyProfile 'spelling' (New-LegacyProfile @(@{path=$variant}) @($variant))
            Test-LegacyWindow 'CanonicalRoot' '' $parentHead $caseOnly -ReadonlyWindow
            $pending=Write-LegacyProfile 'pending' (New-LegacyProfile @(@{path=$fresh;verified_root=$false}) @($fresh))
            Test-LegacyWindow 'ExplicitPending' '' $parentHead $pending
            Test-SavedLegacyPaths 'ExplicitPending' @($repo)
            Test-LegacyWindow 'NewFolder' $fresh $parentHead
            Test-SavedLegacyPaths 'NewFolder' @($repo)
            Test-LegacyWindow 'NewFile' (Join-Path $repo $relative) $parentHead
            Test-SavedLegacyPaths 'NewFile' @($repo)
            $recent=Write-LegacyProfile 'recent' @{schema=2;recent=@($inner)}
            Test-LegacyWindow 'RecentOnly' '' 'missing' $recent -Select 'recent-0'
            $rolled=Get-Content "$rootDir\RecentOnly\data\session.json" -Raw|ConvertFrom-Json -AsHashtable
            $rolled.recent=@()
            $copy=Write-LegacyProfile 'aged-recent' $rolled
            Test-LegacyWindow 'RecentExpired' '' 'missing' $copy
            Test-SavedLegacyPaths 'RecentOnly' @($inner)
            Test-SavedLegacyPaths 'RecentExpired' @($inner)
        }
    }finally{
        if ((Test-Path -LiteralPath $detached) -and !(Test-Path -LiteralPath $meta)) {[IO.Directory]::Move($detached,$meta)}
    }
    if (!$MigrationOnly) {
        Test-LegacyWindow 'Restored03' '' $innerHead $source
        Test-SavedLegacyPaths 'Restored03' @($inner)
    }
    if ((Get-LegacySnapshot) -cne $before) {throw 'The sample checkout changed.'}
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report|ConvertTo-Json -Depth 7|Set-Content -LiteralPath "$rootDir\results.json" -Encoding utf8NoBOM
}
Write-Host "Profile images SHA256 $($report.Previous) $($report.Rust)"
Write-Host "PASS $($report.Windows.Count) isolated legacy checkout windows"
