#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe = (Join-Path $PSScriptRoot '..\target\diagnostics\release\revgrove.exe'),
    [string]$Sample = '--demo',
    [string]$ReferenceRepo = (Join-Path $PSScriptRoot '..\..\SourceGit'),
    [string[]]$Steps = @(),
    [switch]$NoCapture,
    [switch]$ReadOnly,
    [switch]$Light,
    [ValidateRange(0,16)][int]$WarmTabs=0,
    [switch]$ReportDirectory
)

# For layout and rendering regression checks on a private Windows desktop.
# Never opens arbitrary existing working copies. Only a demo or isolated clone
# with local protocols, no remotes, no external config and a disposable index.
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$root = Split-Path $PSScriptRoot
. "$PSScriptRoot\env.ps1"
if (!('RevGroveProbe' -as [type])) { Add-Type -Path "$PSScriptRoot\WindowProbe.cs" }
$dir=Join-Path $root ('.local\ui-inspect\'+[guid]::NewGuid().ToString('N'))
$null=New-Item -ItemType Directory -Path $dir,"$dir\data","$dir\home","$dir\empty"
$exe="$dir\revgrove.exe"
Copy-Item -LiteralPath $RustExe -Destination $exe
Write-Host "Artifacts $dir"
if ($ReportDirectory) { Write-Output $dir }
$layout=Join-Path $dir 'layout.json'
$timing=Join-Path $dir 'events.tsv'
$env:GIT_CONFIG_GLOBAL="$dir\empty.gitconfig"
$null=New-Item -ItemType File $env:GIT_CONFIG_GLOBAL
$env:GIT_CONFIG_NOSYSTEM='1'
$env:GIT_ATTR_NOSYSTEM='1'
$env:GIT_TEMPLATE_DIR="$dir\empty"
$env:GIT_ALLOW_PROTOCOL='file'
$env:GIT_TERMINAL_PROMPT='0'
if ($Sample -eq 'unborn-files') {
    $fixtureKind='unborn-files'
    $Sample="$dir\main"
    git.exe init --quiet -b main $Sample
    if ($LASTEXITCODE){throw 'Could not initialize the empty repository'}
    [IO.File]::WriteAllText("$Sample\首个文件.txt",'first content')
    [IO.File]::WriteAllText("$Sample\未提交.txt",'added byte string')
    git.exe -C $Sample add -- 首个文件.txt
    if ($LASTEXITCODE){throw 'Could not stage the first file'}
    (Get-FileHash -LiteralPath "$Sample\.git\index").Hash|Set-Content -LiteralPath "$dir\index.before"
} elseif ($Sample -eq 'source') {
    $Sample="$dir\ui-sample"
    $reference=(Resolve-Path -LiteralPath $ReferenceRepo).ProviderPath
    git.exe clone --quiet --local --no-hardlinks --no-recurse-submodules -- $reference $Sample
    if ($LASTEXITCODE) { throw 'Cannot create sample' }
    $id=git.exe -C $Sample rev-parse --verify HEAD
    if ($LASTEXITCODE -or $id -cne '50d7101d461be04c6871f8fbe9a2ed53c7633689') {
        throw 'The SourceGit fixture must be checked out at v2026.26.'
    }
    Write-Host "Workspace source $id"
    git.exe -C $Sample remote set-url origin "$dir\offline"
    if ($LASTEXITCODE) { throw 'Cannot isolate sample' }
    git.exe -C $Sample worktree add -q --detach "$dir\feature" 'HEAD~7'
    if ($LASTEXITCODE) { throw 'Failed to create linked worktree' }
    Add-Content -LiteralPath "$Sample\README.md" -Value 'Only in a disposable worktree'
    'hello 中文' | Set-Content -LiteralPath "$Sample\示例文件.rs" -Encoding utf8NoBOM
} elseif ($Sample -in @('workflow','edits','divergent','topic','graphstyle','mergeinfo','tabset','nestedrepo','checkqueue','references','migration','filepaths','relocate','changefinder')) {
    $fixtureKind=$Sample
    $Sample="$dir\main"
    git.exe init --quiet -b main "$Sample"
    if ($LASTEXITCODE) { throw "Cannot initialize isolated workflow test" }
    function Invoke-WorkflowGit([string[]]$Arguments) {
        git.exe -C $Sample @Arguments
        if ($LASTEXITCODE) { throw "Cannot prepare Git workflow fixture" }
    }
    Invoke-WorkflowGit @('config','--local','user.name','UI Test')
    Invoke-WorkflowGit @('config','--local','user.email','ui@example.invalid')
    [IO.File]::WriteAllText("$Sample\main.rs","fn main() {}\n".Replace('\n',"`n"))
    Invoke-WorkflowGit @('add','--','main.rs')
    Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-m','Initial UI fixture')
    Invoke-WorkflowGit @('branch','spare')
    Invoke-WorkflowGit @('worktree','add','--quiet','--detach',"$dir\feature",'HEAD')
    Invoke-WorkflowGit @('tag','demo-tag')
    if ($fixtureKind -eq 'nestedrepo') {
        $innerRoot=Join-Path $Sample 'inner'
        git.exe init --quiet --template= -b inside $innerRoot
        if ($LASTEXITCODE) {throw 'Nested repository initialization failed'}
        [IO.File]::WriteAllText("$innerRoot\inside.txt","nested")
        $innerChild=Join-Path $innerRoot '空目录'
        $null=[IO.Directory]::CreateDirectory($innerChild)
        git.exe -C $innerRoot add -- inside.txt
        if ($LASTEXITCODE) {throw 'Nested fixture index failed'}
        git.exe -C $innerRoot -c user.name=Test -c user.email=test@example.invalid commit -q --no-gpg-sign -m 'Nested repository only'
        if ($LASTEXITCODE) {throw 'Nested fixture commit failed'}
        $privateRoot=[IO.Path]::GetFullPath($dir)
        $innerMeta=[IO.Path]::GetFullPath("$innerRoot\.git")
        $savedMeta=[IO.Path]::GetFullPath("$dir\original-inner.git")
        $substitute=[IO.Path]::GetFullPath("$dir\copy-inner.git")
        foreach ($full in $innerMeta,$savedMeta,$substitute) {
            if (!$full.StartsWith($privateRoot+'\',[StringComparison]::OrdinalIgnoreCase)) {throw 'Invalid fixture path'}
        }
    }
    if ($fixtureKind -eq 'checkqueue') {
        $entries=@(
            @{path=$Sample;alias='0000'}
            @{path="$dir\feature";alias='0001'}
        )
        # Real empty repositories followed by metadata-only missing paths.
        # A temporarily missing checkout becomes available solely for retry.
        $entries+=@(foreach ($number in 2..4095) {
            $alias='{0:D4}' -f $number
            $entry="$dir\样本-$alias"
            if ($number -lt 34) {
                $null=[IO.Directory]::CreateDirectory("$entry\.git\objects")
                $null=[IO.Directory]::CreateDirectory("$entry\.git\refs\heads")
                [IO.File]::WriteAllText("$entry\.git\HEAD","ref: refs/heads/b-$alias"+[char]10)
                if ($number -eq 28) { [IO.File]::WriteAllText("$entry\dirty.txt","local") }
            }
            @{path=$entry;alias=$alias}
        })
        $space=@{name='大型工作空间';repos=$entries;tabs=@($Sample);selected=0}
        @{schema=2;library=@{current=0;spaces=@($space)}}|ConvertTo-Json -Depth 9 |
            Set-Content -LiteralPath "$dir\data\session.json" -Encoding utf8NoBOM
    }
    if ($fixtureKind -eq 'relocate') {
        [IO.File]::WriteAllText("$Sample\second.md","Changed head for the relocation preview")
        Invoke-WorkflowGit @('add','--','second.md')
        Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-m','Second local HEAD')
        $old="$dir\迁移前 目录"
        $bookmark=@{path=$old;alias='已移动项目';group='工作 / 开发';pinned=$true;bookmark=5}
        $original=@{name='活动空间';repos=@(@{path=$Sample},$bookmark);tabs=@($Sample,$old);selected=0;groups=@('工作','工作 / 开发')}
        $unrelated=@{name='其他空间';repos=@($bookmark);tabs=@($old)}
        @{schema=2;library=@{current=0;spaces=@($original,$unrelated)}}|ConvertTo-Json -Depth 9 |
            Set-Content -LiteralPath "$dir\data\session.json" -Encoding utf8NoBOM
        $null=New-Item -ItemType Directory -Path "$dir\feature\空目录"
    }
    if ($fixtureKind -eq 'changefinder') {
        Invoke-WorkflowGit @('config','--local','core.autocrlf','false')
        Invoke-WorkflowGit @('config','--local','status.renames','true')
        [IO.File]::WriteAllText("$Sample\改名前.txt","rename")
        [IO.File]::WriteAllText("$Sample\已删除.txt","removed")
        Invoke-WorkflowGit @('add','--','改名前.txt','已删除.txt')
        Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-m','Names before changes')
        Invoke-WorkflowGit @('mv','--','改名前.txt','改名后.txt')
        Invoke-WorkflowGit @('rm','--quiet','--cached','--','已删除.txt')
        [IO.File]::WriteAllText("$Sample\新暂存.txt","new staged")
        [IO.File]::WriteAllText("$Sample\main.rs","staged main")
        Invoke-WorkflowGit @('add','--','main.rs','新暂存.txt')
        [IO.File]::WriteAllText("$Sample\main.rs","working main")
        [IO.File]::WriteAllText("$Sample\未跟踪.txt","untracked")
        (Get-FileHash -LiteralPath "$Sample\.git\index").Hash|Set-Content -LiteralPath "$dir\index.before"
        (git.exe -C $Sample rev-parse HEAD)|Set-Content -LiteralPath "$dir\head.before"
    }
    if ($fixtureKind -eq 'filepaths') {
        Invoke-WorkflowGit @('config','--local','core.autocrlf','false')
        $null=New-Item -ItemType Directory -Path "$Sample\设备 文件夹"
        [IO.File]::WriteAllText("$Sample\设备 文件夹\历史 [1].txt",'clean history')
        [IO.File]::WriteAllText("$Sample\暂存.txt",'before')
        Invoke-WorkflowGit @('add','--','设备 文件夹/历史 [1].txt','暂存.txt')
        Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-m','Chinese file paths')
        [IO.File]::WriteAllText("$Sample\暂存.txt",'after')
        Invoke-WorkflowGit @('add','--','暂存.txt')
        [IO.File]::WriteAllText("$Sample\设备 文件夹\新改动.txt",'未跟踪')
        [IO.File]::WriteAllText("$Sample\main.rs",'unstaged')
        [IO.File]::WriteAllText("$dir\feature\main.rs",'linked edit')
        (Get-FileHash -LiteralPath "$Sample\.git\index").Hash|Set-Content -LiteralPath "$dir\index.before"
    }
    if ($fixtureKind -eq 'migration') {
        $legacy=@{
            Workspaces=@(@{Name='默认空间';Repositories=@($Sample,"$dir\feature");ActiveIdx=1;IsActive=$true})
            RepositoryNodes=@(@{Name='研发';SubNodes=@(@{Name='设备';SubNodes=@(
                @{Id=$Sample;Name='主仓';Bookmark=4;IsRepository=$true},
                @{Id="$dir\feature";Name='并行树';IsRepository=$true},
                @{Id='..\untrusted';Name='skip-invalid';IsRepository=$true}
            )})})
            Proxy='not-for-backup'; GitInstallPath='do-not-use'; CustomActions=@(@{Command='never-run'})
        }
        $file="$dir\preference.json"
        $legacy | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $file -Encoding utf8BOM
        (Get-FileHash -LiteralPath $file).Hash|Set-Content -LiteralPath "$dir\original.sha256"
    }
    if ($fixtureKind -eq 'references') {
        git.exe -C "$dir\feature" switch -q spare
        if ($LASTEXITCODE) {throw 'Failed to bind sibling branch'}
        $id=git.exe -C $Sample rev-parse HEAD
        if ($LASTEXITCODE) {throw 'No seed commit'}
        $infoRefs=[Diagnostics.ProcessStartInfo]::new()
        $infoRefs.FileName=(Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
        $infoRefs.WorkingDirectory=$Sample
        $infoRefs.UseShellExecute=$false
        $infoRefs.CreateNoWindow=$true
        $infoRefs.RedirectStandardInput=$true
        $infoRefs.StandardInputEncoding=[Text.UTF8Encoding]::new($false)
        $infoRefs.ArgumentList.Add('update-ref')
        $infoRefs.ArgumentList.Add('--stdin')
        $writer=[Diagnostics.Process]::Start($infoRefs)
        try {
            $writer.StandardInput.NewLine="`n"
            foreach($i in 0..5099){$writer.StandardInput.WriteLine(("create refs/heads/desk/tool/{0:D4} {1}" -f $i,$id))}
            $writer.StandardInput.Close()
            $writer.WaitForExit()
            if ($writer.ExitCode) {throw 'Could not create large namespace fixture'}
        } finally {$writer.Dispose()}
        Invoke-WorkflowGit @('pack-refs','--all')
    }
    if ($fixtureKind -eq 'tabset') {
        foreach($i in 2..3) {Invoke-WorkflowGit @('worktree','add','--quiet','--detach',"$dir\sibling-$i",'HEAD')}
        [IO.File]::WriteAllText("$Sample\second.txt","Second file`n")
        Invoke-WorkflowGit @('add','--','second.txt')
        Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-m','Second commit')
    }
    if ($fixtureKind -in @('divergent','topic','graphstyle','mergeinfo')) {
        Invoke-WorkflowGit @('config','--local','core.autocrlf','false')
        Invoke-WorkflowGit @('switch','-q','spare')
        [IO.File]::WriteAllText("$Sample\main.rs","fn main() { topic(); }`n")
        Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-am','Topic change')
        Invoke-WorkflowGit @('switch','-q','main')
        if ($fixtureKind -eq 'divergent') {
            [IO.File]::WriteAllText("$Sample\main.rs","fn main() { current(); }`n")
        } else {
            [IO.File]::WriteAllText("$Sample\other.txt","separate`n")
            Invoke-WorkflowGit @('add','--','other.txt')
        }
        Invoke-WorkflowGit @('commit','--quiet','--no-gpg-sign','-am','Main change')
        if ($fixtureKind -eq 'graphstyle') {
            Invoke-WorkflowGit @('update-ref','refs/remotes/origin/main','refs/heads/main')
            Invoke-WorkflowGit @('update-ref','refs/remotes/peer/main','refs/heads/main')
        }
        if ($fixtureKind -eq 'mergeinfo') {
            Invoke-WorkflowGit @('merge','--quiet','--no-ff','--no-gpg-sign','-m','合并详情','spare')
        }
    }
    if ($fixtureKind -eq 'edits') {
        Invoke-WorkflowGit @('config','--local','core.autocrlf','false')
        [IO.File]::WriteAllText("$Sample\main.rs","fn main() {`n    example();`n}`n")
        Invoke-WorkflowGit @('add','--','main.rs')
        [IO.File]::WriteAllText("$Sample\main.rs","fn main() {`n    example();`n    new_line();`n    another();`n}`n")
        [IO.File]::WriteAllText("$Sample\新文件.txt","user-created")
    }
} elseif ($Sample -eq 'welcome') {
    $Sample=''
} elseif ($Sample -ne '--demo') {
    throw 'Choose --demo, welcome, workflow, edits, divergent, topic, mergeinfo, tabset, references, migration or source'
}
if ($ReadOnly -and $Sample -eq "$dir\main") {
    # Hash raw files before launching the window. Running git status at this
    # point would itself be allowed to refresh the index.
    $snapshot=[ordered]@{}
    foreach ($name in '.git\HEAD','.git\index','.git\config','.git\refs\heads\main','.git\refs\heads\spare','.git\logs\HEAD','main.rs','新文件.txt') {
        $file=Join-Path $Sample $name
        if (Test-Path -LiteralPath $file -PathType Leaf) { $snapshot[$name]=(Get-FileHash -LiteralPath $file).Hash }
    }
    $snapshot | ConvertTo-Json | Set-Content -LiteralPath "$dir\before.json" -Encoding utf8NoBOM
}
if ($Light -or $WarmTabs) {
    @{light=[bool]$Light;warm_tabs=$WarmTabs}|ConvertTo-Json -Compress | Set-Content -LiteralPath "$dir\data\session.json" -Encoding utf8NoBOM
}
$info=[Diagnostics.ProcessStartInfo]::new()
$info.FileName=$exe
$info.WorkingDirectory=$dir
$info.Environment['REVGROVE_PROBE_SHELL']=(Join-Path $PSHOME 'pwsh.exe')
$info.Environment['REVGROVE_DATA_DIR']="$dir\data"
$info.Environment['HOME']="$dir\home"
$info.Environment['REVGROVE_UI_LAYOUT']=$layout
$info.Environment['REVGROVE_TIMINGS']=$timing
$info.Environment['REVGROVE_DIAGNOSTICS_DIR']=$dir
$probe=[RevGroveProbe]::new()
function Wait-Probe([scriptblock] $Condition, [string] $Label, [int]$Timeout=30) {
    $until=$probe.Clock.Elapsed.TotalSeconds+$Timeout
    do {
        $probe.Observe()
        # The app appends telemetry while we poll. A transient Windows sharing
        # violation must not fail a run before the first frame is ready.
        try {if (& $Condition) {return}} catch [IO.IOException] {}
        Start-Sleep -Milliseconds 75
    } while($probe.Clock.Elapsed.TotalSeconds -lt $until)
    if ($Label -like 'event write-*' -and (Test-Path -LiteralPath $timing)) {
        # A merge conflict can generate an earlier, expected write failure.
        # Print the history of outcomes, without claiming which one caused
        # the timeout. Do not include arbitrary event or command text.
        try {
            $outcomes = [RevGroveProbe]::ReadRecords($timing) |
                Where-Object { $_ -cmatch '^[0-9.]+\twrite-(ok|error|failure kind=[A-Za-z]+ code=(none|-?[0-9]+))$' } |
                Select-Object -Last 12
            foreach ($outcome in $outcomes) { Write-Host "Observed $outcome" }
        } catch [IO.IOException] {}
    }
    throw "Timed out waiting for $Label in $dir"
}
function Read-ProbeLayout {
    if(Test-Path -LiteralPath $layout) {
        try {return [RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable} catch [IO.IOException]{}
    }
    return @{}
}
function Click-Probe([string]$Id,[bool]$Right=$false,[switch]$Double) {
    Wait-Probe { (Read-ProbeLayout).Contains($Id) } "control $Id" 8
    $c=(Read-ProbeLayout)[$Id]
    if ($Double) { $probe.DoubleClick($c[0],$c[1]) }
    else { $probe.Click($c[0],$c[1],$Right) }
}
function Save-ProbeFrame([int]$Index) {
    $name='{0:D2}' -f $Index
    [IO.File]::WriteAllText("$dir\$name.layout.json",[RevGroveProbe]::ReadShared($layout))
    if ($NoCapture) {return}
    $flag="$dir\snapshot.request"
    [IO.File]::WriteAllText($flag,'image')
    Wait-Probe { !(Test-Path -LiteralPath $flag) } 'GPUI readback (build with --features ui-diagnostics)' 15
    $json=Get-Content -LiteralPath "$dir\frame.json" -Raw | ConvertFrom-Json -AsHashtable
    if ($json.Contains("capture_error")) {throw $json.capture_error}
    Copy-Item -LiteralPath "$dir\scene.png" -Destination "$dir\$name.png"
    Copy-Item -LiteralPath "$dir\frame.json" -Destination "$dir\$name.json"
    Write-Host "Frame $name draw-count=$($json.draw.count) draw-p95=$($json.draw.p95_ms)ms"
}

function Close-InspectionProbe([ref]$Owner,[string]$Record,[switch]$AlreadyClosing,[switch]$Cleanup) {
    # Take ownership now. If the profile check fails, the outer finally
    # must not touch an already released Process or overwrite that failure.
    $window=$Owner.Value
    if ($null -eq $window) {return}
    $Owner.Value=$null
    $failure=$null
    try {
        $status=$window.CloseAndMeasure($AlreadyClosing.IsPresent)
        # Preserve the first exit-code observation independently from the
        # point when the Windows process handle was actually signaled.
        $status | ConvertTo-Json -Depth 4 -Compress |
            Set-Content -LiteralPath $Record -Encoding utf8NoBOM
        if (!$status.Passed -or !$status.WindowReleased -or !$status.ExitCodeReady -or
            !$status.ProcessCompleted -or !$status.KernelSignaled -or $status.KernelResult -ne 0 -or
            $null -eq $status.ExitCode -or $null -eq $status.FinalExitCode -or
            $status.ExitCode -ne 0 -or $status.FinalExitCode -ne 0 -or $status.Forced) {
            throw "Unconfirmed private exit. $($status.Failure) Inspect $Record"
        }
    } catch { $failure=$_ }
    try { $window.Dispose() } catch {
        if ($null -eq $failure) {$failure=$_}
        else {Write-Warning "Private probe disposal also failed. Inspect $Record" -WarningAction Continue}
    }
    if ($null -ne $failure) {
        if (!$Cleanup) {throw $failure}
        Write-Warning "Private probe cleanup failed. $($failure.Exception.Message)" -WarningAction Continue
    }
}

$closePending=$false
$stepsComplete=$false
try {
    $first=if($Sample -eq "$dir\main" -and $fixtureKind -eq 'filepaths') {"$Sample\设备 文件夹\新改动.txt"}else{$Sample}
    if ($Sample -eq "$dir\main" -and $fixtureKind -eq 'nestedrepo') {$first=$innerRoot}
    $probe.Start($info,$first,[bool]$ReadOnly)
    $readyEvent=if ($Sample -eq "$dir\main" -and $fixtureKind -eq 'unborn-files') {'repository-open'} else {'diff-ready'}
    Wait-Probe { $null -ne $probe.WindowMs -and (Test-Path $layout) -and (Test-Path $timing) -and (!$Sample -or ([RevGroveProbe]::ReadShared($timing) -match $readyEvent)) } 'first view' 90
    Start-Sleep -Milliseconds 360
    Save-ProbeFrame 0
    $i=0
    foreach($step in $Steps) {
        $i++
        Write-Host "Step $i $step"
        if ($step -eq 'edit-outside' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            # Emulate an editor saving between preview and explicit confirmation.
            [IO.File]::AppendAllText("$dir\main\main.rs","// changed externally`n")
        }
        elseif ($step -eq 'new-palette-file' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'changefinder') {
            [IO.File]::WriteAllText("$Sample\刚创建.txt","arrived")
        }
        elseif ($step -eq 'modify-primary' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'tabset') {
            [IO.File]::AppendAllText("$dir\main\main.rs","// changed externally`n")
        }
        elseif ($step -eq 'resolve-externally' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'divergent') {
            if (-not ([IO.File]::ReadAllText("$dir\main\main.rs").Contains('<<<<<<<'))) {throw 'Expected a disposable conflict'}
            [IO.File]::WriteAllText("$dir\main\main.rs","fn main() { current(); topic(); }`n")
        }
        elseif ($step -match '^inspect-index=([a-z-]+)$' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            $snapshotName=$Matches[1]
            $oid=git.exe --no-optional-locks -C $Sample rev-parse --verify ':main.rs'
            if ($LASTEXITCODE -or !$oid) {throw 'Cannot resolve staged file'}
            [IO.File]::WriteAllText("$dir\$snapshotName.oid",$oid)
        }
        elseif ($step -in 'detach-inner','copy-inner','recover-inner','reattach-inner' -and
                  $Sample -eq "$dir\main" -and $fixtureKind -eq 'nestedrepo') {
            foreach ($path in $innerRoot,$innerMeta,$savedMeta,$substitute) {
                if ((Test-Path -LiteralPath $path) -and ((Get-Item -Force -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                    throw 'Unexpected reparse point in nested sample'
                }
            }
            switch ($step) {
                'detach-inner' { [IO.Directory]::Move($innerMeta,$savedMeta) }
                'copy-inner' {
                    if (Test-Path -LiteralPath $innerMeta) {throw 'Unexpected nested metadata'}
                    Copy-Item -Recurse -LiteralPath $savedMeta -Destination $innerMeta
                }
                'recover-inner' {
                    [IO.Directory]::Move($innerMeta,$substitute)
                    [IO.Directory]::Move($savedMeta,$innerMeta)
                }
                'reattach-inner' {[IO.Directory]::Move($savedMeta,$innerMeta)}
            }
        }
        elseif ($step -eq 'recover-catalog-entry' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'checkqueue') {
            $entry="$dir\样本-4050"
            $null=[IO.Directory]::CreateDirectory("$entry\.git\objects")
            $null=[IO.Directory]::CreateDirectory("$entry\.git\refs\heads")
            [IO.File]::WriteAllText("$entry\.git\HEAD","ref: refs/heads/recovered-entry"+[char]10)
            [IO.File]::WriteAllText("$entry\pending.txt","local")
        }
        elseif ($step -eq 'wait-catalog' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'checkqueue') {
            Wait-Probe {(Read-ProbeLayout).Contains('summary-complete')} 'all catalog entries' 125
        }
        elseif ($step -eq 'move-relink-target' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'relocate') {
            git.exe -C "$dir\feature" switch --quiet --detach refs/heads/main
            if ($LASTEXITCODE) {throw 'Could not move isolated target HEAD'}
        }
        elseif ($step -eq 'slow-commit' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            $hook=Join-Path $Sample '.git\hooks\pre-commit'
            $null=[IO.Directory]::CreateDirectory((Split-Path $hook))
            if (Test-Path -LiteralPath $hook) {throw 'Unexpected hook in isolated fixture'}
            # Hold only this fixture's commit. Do not modify hook configuration
            # or execute commands obtained from a repository.
            $lines=@('#!/bin/sh','echo ready >.git/hold-commit','exec "$REVGROVE_PROBE_SHELL" -WindowStyle Hidden -NonInteractive -NoProfile -Command "Start-Sleep -Milliseconds 6500"','')
            [IO.File]::WriteAllText($hook,($lines -join [char]10),[Text.UTF8Encoding]::new($false))
        }
        elseif ($step -eq 'wait-slow-commit' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            Wait-Probe {Test-Path "$dir\main\.git\hold-commit"} 'isolated commit hook active'
        }
        elseif ($step -eq 'hold-discard-during-close' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            # A close request changes the meaning of the button under the
            # held pointer. Releasing it must not discard or continue exit.
            Wait-Probe { (Read-ProbeLayout).Contains('compose-discard') } 'ordinary discard'
            $button=(Read-ProbeLayout)['compose-discard']
            $probe.Pointer(0x200,$button[0],$button[1],0)
            $probe.Pointer(0x201,$button[0],$button[1],1)
            $closePending=$true
            if (!$probe.RequestClose()){throw 'Missing private close request'}
            Wait-Probe {
                $changed=(Read-ProbeLayout)['compose-discard']
                $changed -and $changed[2] -gt $button[2] -and
                    [math]::Abs($changed[0]-$button[0]) -lt $changed[2]/2 -and
                    [math]::Abs($changed[1]-$button[1]) -lt $changed[3]/2
            } 'discard and continue exit at the held coordinate'
            $wide=(Read-ProbeLayout)['compose-discard']
            Write-Host "Held discard $($button -join ',') -> $($wide -join ',')"
            $probe.Pointer(0x202,$button[0],$button[1],0)
            [Threading.Thread]::Sleep(260)
            $probe.Observe()
            if (!(Read-ProbeLayout).Contains('compose-discard') -or
                [RevGroveProbe]::ReadShared($timing) -match '\tcomposer-discard') {
                throw 'The old discard press was used to approve an exit.'
            }
        }
        elseif ($step -eq 'request-close' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            if ($i -eq $Steps.Count) {break}
            $closePending=$true
            if (!$probe.RequestClose()){throw 'Private test window did not accept WM_CLOSE'}
        }
        elseif ($step -eq 'close-checked' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            if ($i -ne $Steps.Count) {throw 'Close must be the final step'}
            break
        }
        elseif ($step -eq 'quit-drafts' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            $closePending=$true
            Click-Probe 'draft-quit'
            break
        }
        elseif ($step -eq 'replace-test-index' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            Invoke-WorkflowGit @('add','--','main.rs')
        }
        elseif ($step -eq 'snapshot-edits' -and $Sample -eq "$dir\main" -and $fixtureKind -eq 'edits') {
            [IO.File]::Copy("$dir\main\main.rs","$dir\discarded.txt")
        }
        elseif ($step -match '^drag=([\w-]+):([\w-]+)$') {
            $from=$Matches[1]; $to=$Matches[2]
            $ui=Read-ProbeLayout
            $a=$ui[$from];$b=$ui[$to]
            if (!$a -or !$b){throw "Missing drag source or target for $step"}
            $probe.Pointer(0x200,$a[0],$a[1],0)
            $probe.Pointer(0x201,$a[0],$a[1],1)
            foreach($part in 1..16) {
                $x=[int]($a[0]+($b[0]-$a[0])*$part/16)
                $y=[int]($a[1]+($b[1]-$a[1])*$part/16)
                $probe.Pointer(0x200,$x,$y,1)
                [Threading.Thread]::Sleep(22)
            }
            $probe.Pointer(0x202,$b[0],$b[1],0)
        }
        elseif ($step -match '^slide=([\w-]+):(\d+):(\d+)$') {
            $id=$Matches[1]; $start=[int]$Matches[2]; $end=[int]$Matches[3]
            if ($start -gt 100 -or $end -gt 100) { throw 'Percentages must be between 0 and 100' }
            $control=(Read-ProbeLayout)[$id]
            if (!$control) { throw "Cannot find rail $id" }
            $x=$control[0];$top=$control[1]-$control[3]/2
            $y1=[int]($top+$control[3]*$start/100)
            $y2=[int]($top+$control[3]*$end/100)
            $probe.Pointer(0x200,$x,$y1,0)
            $probe.Pointer(0x201,$x,$y1,1)
            foreach ($k in 1..10) {
                $probe.Pointer(0x200,$x,([int]($y1+($y2-$y1)*$k/10)),1)
                Start-Sleep -Milliseconds 24
            }
            $probe.Pointer(0x202,$x,$y2,0)
        }
        elseif ($step -eq 'minimize') {
            if (!$probe.Minimize()) {throw 'Could not minimize private window'}
            Wait-Probe {$probe.Minimized()} 'window to minimize'
        }
        elseif ($step -eq 'restored') { Wait-Probe {!$probe.Minimized()} 'restore minimized owner' }
        elseif ($step -match '^nested-path=(inner|innersubdir|innerfile),([1-3])$' -and $fixtureKind -eq 'nestedrepo') {
            $which=$Matches[1]
            $count=[int]$Matches[2]
            $expected=switch ($which) {
                'inner' {$innerRoot}
                'innersubdir' {$innerChild}
                'innerfile' {"$innerRoot\inside.txt"}
            }
            Wait-Probe {
                $view=Read-ProbeLayout
                if (!$view.Contains("tab-$($count-1)") -or $view.Contains("tab-$count")) {return $false}
                if ($which -eq 'inner') {
                    if (!$view.Contains('history-search') -or $view.Contains('problem')) {return $false}
                } elseif (!$view.Contains('problem') -or $view.Contains('action-menu') -or $view.Contains('commit-0')) {
                    return $false
                }
                $state=[RevGroveProbe]::ReadShared("$dir\data\session.json")|ConvertFrom-Json
                $space=$state.library.spaces[0]
                return $space.tabs.Count -eq $count -and $space.repos.Count -eq $count -and
                    [IO.Path]::GetFullPath($space.tabs[$space.selected]) -ieq $expected
            } "nested selection $which with $count tabs"
        }
        elseif ($step -match '^launch=(feature|main|sibling-2|sibling-3|activate|readonly|separate|cleanfile|stagedfile|linkedfile|unstagedfile|innerfile|innersubdir)$' -and $Sample -eq "$dir\main" -and $fixtureKind -in @('tabset','filepaths','nestedrepo')) {
            $which=$Matches[1]
            $second=[RevGroveProbe]::new()
            $isolated=$which -in @('readonly','separate')
            $target=switch($which) {
                'activate' {''}
                'readonly' {'--read-only'}
                'separate' {'--new-window'}
                'main' {'.\main'}
                'cleanfile' {"$dir\main\设备 文件夹\历史 [1].txt"}
                'stagedfile' {"$dir\main\暂存.txt"}
                'linkedfile' {"$dir\feature\main.rs"}
                'unstagedfile' {"$dir\main\main.rs"}
                'innerfile' {"$innerRoot\inside.txt"}
                'innersubdir' {$innerChild}
                default {"$dir\$which"}
            }
            $info.Environment['REVGROVE_UI_LAYOUT']="$dir\$which.secondary.json"
            $info.Environment['REVGROVE_TIMINGS']="$dir\$which.secondary.tsv"
            $secondaryComplete=$false
            try {
                $second.Start($info,$target,([bool]$ReadOnly -and !$isolated))
                if ($isolated) {
                    Wait-Probe {
                        $second.Observe()
                        $null -ne $second.WindowMs -and (Test-Path "$dir\$which.secondary.json")
                    } 'independent window' 60
                    if ($which -eq 'readonly') {
                        $controls=Get-Content -Raw -LiteralPath "$dir\$which.secondary.json"|ConvertFrom-Json -AsHashtable
                        foreach ($write in 'action-menu','sync-push','connect-init','connect-clone','add-worktree') {
                            if ($controls.Contains($write)) { throw "Write control $write is available in the read-only window" }
                        }
                    }
                } elseif (!$second.Child.WaitForExit(6500) -or $second.Child.ExitCode -ne 0) {
                    if (!$second.Child.HasExited) {$second.Observe()}
                    throw "The second launch was not accepted by the first window"
                }
                $secondaryComplete=$true
            } finally {
                $info.Environment['REVGROVE_UI_LAYOUT']=$layout
                $info.Environment['REVGROVE_TIMINGS']=$timing
                Close-InspectionProbe ([ref]$second) "$dir\close-secondary-$i.json" -Cleanup:(!$secondaryComplete)
            }
        }
        elseif ($step -match '^companion=(main|feature|sibling-2|sibling-3),(readonly|separate)$' -and
            $Sample -eq "$dir\main" -and $fixtureKind -eq 'tabset') {
            $checkout=$Matches[1]
            $mode=if ($Matches[2] -eq 'readonly') {'只读'} else {'独立窗口'}
            Wait-Probe { $probe.CloseCompanion($checkout,$mode) } "owned checkout window $checkout in mode $mode" 55
            if (!$probe.OwnsWindow()) {throw 'The original window disappeared during duplication'}
        }
        elseif ($step -eq 'restart-profile') {
            Close-InspectionProbe ([ref]$probe) "$dir\close-restart-$i.json" -AlreadyClosing:$closePending
            $profile = Get-Content -Raw -LiteralPath "$dir\data\session.json" | ConvertFrom-Json
            if ($profile.choices.git -ne "$sgTools\git\cmd\git.exe") { throw 'A private pre-selected Git is required' }
            # Later restarts cannot use the previous process's final frame.
            $layout=if ($layout -eq "$dir\layout.json") {"$dir\after-restart.json"} else {"$dir\after-restart-$i.json"}
            $info.Environment['REVGROVE_UI_LAYOUT']=$layout
            $info.Environment['PATH']="$env:SystemRoot\System32;$env:SystemRoot"
            $closePending=$false
            $probe=[RevGroveProbe]::new()
            $probe.Start($info,'')
            Wait-Probe { $null -ne $probe.WindowMs -and (Test-Path $layout) } 'profile restart without Git in PATH' 60
        }
        elseif ($step -match '^wheel=(file-0|commit-8):(-?25)$' -and $Sample -eq "$dir\ui-sample") {
            $control=$Matches[1]
            $ticks=[int]$Matches[2]
            Wait-Probe { (Read-ProbeLayout).Contains($control) } "visible wheel target $control"
            $area=(Read-ProbeLayout)[$control]
            $probe.Pointer(0x200,$area[0],$area[1],0)
            $null=$probe.WheelAt($area[0],$area[1],$ticks)
        }
        elseif ($step -match '^size=(\d+)x(\d+)$') { $probe.Resize([int]$Matches[1],[int]$Matches[2]) }
        elseif ($step -match '^key=(\d+)$') { $probe.Key([int]$Matches[1]) }
        elseif ($step -match '^text=(.*)$') { $probe.Text($Matches[1].Replace('{fixture}',$dir).Replace('{privateGit}',"$sgTools\git\cmd\git.exe")) }
        elseif ($step -match '^event=([0-9]+),([a-z-]+)$') {
            $number=[int]$Matches[1]; $eventName=$Matches[2]
            Wait-Probe { [regex]::Matches([RevGroveProbe]::ReadShared($timing),"(?m)\t$eventName\r?$").Count -ge $number } "event $eventName ($number)" 60
        }
        elseif ($step -match '^absent=(.*)$') {
            $absent=$Matches[1]; Wait-Probe {!(Read-ProbeLayout).Contains($absent)} "expected $absent to disappear" 8
        }
        elseif ($step -match '^expect=(.*)$') { $wanted=$Matches[1];Wait-Probe {(Read-ProbeLayout).Contains($wanted)} "Expected $wanted" 12 }
        elseif ($step -match '^right=(.*)$') { Click-Probe $Matches[1] $true }
        elseif ($step -match '^double=(.+)$') { Click-Probe $Matches[1] -Double }
        elseif ($step -match '^wait=(\d+)$') {Start-Sleep -Milliseconds ([int]$Matches[1])}
        else { Click-Probe $step }
        # The scripted guard checks intentionally decline a close request.
        # Resuming editing or finishing the guarded write permits a new one.
        if ($step -in 'draft-return','compose-stay','compose-keep','key=27' -or $step -match '^event=\d+,write-(ok|error)$') {
            $closePending=$false
        }
        Start-Sleep -Milliseconds 405
        Save-ProbeFrame $i
    }
    $stepsComplete=$true
} finally {
    Close-InspectionProbe ([ref]$probe) "$dir\close.json" -AlreadyClosing:$closePending -Cleanup:(!$stepsComplete)
}
