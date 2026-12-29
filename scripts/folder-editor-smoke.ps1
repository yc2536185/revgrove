#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=60
)
# Use only our own private, inert editor stand-ins. They record the exact
# arguments and working directory once. Never invoke an installed editor.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='FolderEditor'
$report.Windows=[Collections.Generic.List[string]]::new()
$linked=Join-Path $sample '评审 & (关联树) [2]; %TEMP%'
$programsDir=Join-Path $run '自建 & probes'
$codePath=Join-Path $programsDir 'Code.exe'
$zedPath=Join-Path $programsDir 'Zed.exe'
$plainPath=Join-Path $programsDir 'notepad.exe'

function New-FolderProbe {
    $null=New-Item -ItemType Directory -Path $programsDir
    $source=Join-Path $programsDir 'probe.rs'
    $body=@'
use std::{env,fs,io::Write,process};
fn main() {
    let exe=env::current_exe().unwrap();
    let dir=exe.parent().unwrap();
    let mut text=format!("{}\n{}\n",exe.file_name().unwrap().to_str().unwrap(),env::current_dir().unwrap().display());
    for item in env::args_os().skip(1) {
        text.push_str(item.to_str().unwrap());
        text.push('\n');
    }
    let dest=dir.join(format!("request-{}.pending",process::id()));
    let mut f=fs::File::create_new(&dest).unwrap();
    f.write_all(text.as_bytes()).unwrap();
    drop(f);
    fs::rename(&dest,dest.with_extension("txt")).unwrap();
}
'@
    [IO.File]::WriteAllText($source,$body,[Text.UTF8Encoding]::new($false))
    $build=New-CheckoutProcess (Join-Path $PSHOME 'pwsh.exe')
    $build.WorkingDirectory=$root
    $build.Environment['REVGROVE_TOOLCHAIN_ROOT']=$tools
    $build.Environment['REVGROVE_EDITOR_INPUT']=$source
    $build.Environment['REVGROVE_EDITOR_OUTPUT']=$codePath
    $build.RedirectStandardError=$true
    $compile={
        $ErrorActionPreference='Stop'
        . .\scripts\env.ps1
        & "$env:CARGO_HOME\bin\rustc.exe" --edition=2024 --target=x86_64-pc-windows-msvc -C codegen-units=1 -C "linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER" $env:REVGROVE_EDITOR_INPUT -o $env:REVGROVE_EDITOR_OUTPUT
        exit $LASTEXITCODE
    }
    foreach($arg in '-NoLogo','-NoProfile','-NonInteractive','-Command',$compile.ToString()) { $build.ArgumentList.Add($arg) }
    $compiler=[Diagnostics.Process]::Start($build)
    try {
        $err=$compiler.StandardError.ReadToEndAsync()
        $compiler.WaitForExit()
        if ($compiler.ExitCode -ne 0) {throw $err.GetAwaiter().GetResult()}
    } finally {$compiler.Dispose()}
    foreach ($name in $zedPath,$plainPath) {[IO.File]::Copy($codePath,$name)}
}

function Test-EditorRequest([string]$Program) {
    Wait-CheckoutCondition "recorded single folder argument for $Program" {
        $matching=@(Get-ChildItem -LiteralPath $programsDir -File -Filter 'request-*.txt' | Where-Object {
            [IO.File]::ReadAllLines($_.FullName)[0] -ieq $Program
        })
        if (!$matching.Count) {return $false}
        if ($matching.Count -ne 1) {throw "Multiple opens of $Program"}
        $request=[IO.File]::ReadAllLines($matching[0].FullName)
        if ($request.Count -ne 3 -or [IO.Path]::GetFullPath($request[1]) -ine $programsDir -or
            [IO.Path]::GetFullPath($request[2]) -ine $linked) {throw "Unexpected launch parameters for $Program"}
        return $true
    }
    Test-CheckoutValue (Get-CheckoutCount 'folder-editor-started') 1 "one accepted launch for $Program"
}

function Test-EditorMenu([bool]$Enabled) {
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>FolderEditor'
    Wait-CheckoutCondition "folder command availability $Enabled" {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $v.Contains('palette-query-FolderEditor') -and !$v.Contains('palette-row-1') -and
            $v.Contains('palette-row-0') -eq $Enabled -and $v.Contains('palette-command-FolderEditor') -eq $Enabled
    }
    if ($Enabled) {
        $probe.Key(13)
        Test-EditorRequest 'Code.exe'
    } else {
        $probe.Key(13)
        Wait-CheckoutCondition 'read-only command remains unselectable' { Get-CheckoutRegion 'palette-query-FolderEditor' }
        $probe.Key(27)
        Wait-CheckoutCondition 'read-only palette closed' {!(Get-CheckoutRegion 'dismiss-palette')}
    }
}

function Test-EditorDismissAndRefresh {
    Wait-CheckoutCondition 'two tabs with linked checkout selected' {
        $probe.Title.StartsWith('关联项目') -and (Get-CheckoutRegion 'tab-1') -and (Get-CheckoutRegion 'folder-editor')
    }
    Invoke-CheckoutClick 'tab-1' -Secondary
    Wait-CheckoutCondition 'background tab menu with original active tab' {
        $probe.Title.StartsWith('关联项目') -and (Get-CheckoutRegion 'tab-pin')
    }
    # An outside click dismisses the background tab's menu. It must not
    # forward a launch to the unrelated active checkout.
    Invoke-CheckoutClick 'folder-editor'
    Wait-CheckoutCondition 'menu dismissed without changing the active tab' {
        $probe.Title.StartsWith('关联项目') -and !(Get-CheckoutRegion 'tab-pin') -and (Get-CheckoutRegion 'folder-editor')
    }
    $box=Get-CheckoutRegion 'folder-editor'
    $count=Get-CheckoutCount 'history-complete'
    $probe.Pointer(0x200,$box[0],$box[1],0)
    $probe.Pointer(0x201,$box[0],$box[1],1)
    try {
        $probe.Key(116)
        Wait-CheckoutCondition 'new checkout load painted before mouse up' {
            $next=Get-CheckoutRegion 'folder-editor'
            (Get-CheckoutCount 'history-complete') -gt $count -and $next -and
                $next[0] -eq $box[0] -and $next[1] -eq $box[1] -and (Get-CheckoutRegion 'commit-0')
        }
    } finally {
        $probe.Pointer(0x202,$box[0],$box[1],0)
    }
    $report.Clicks.Add('folder-editor-held-through-refresh')
    # Allow any accidental background launch to finish before a new click.
    # The final per-program and per-process counts are checked again on exit.
    [Threading.Thread]::Sleep(550)
    $probe.Observe()
    Test-CheckoutValue (Get-CheckoutCount 'folder-editor-started') 0 'no menu or cross-refresh launches'
    Test-CheckoutValue (Get-CheckoutCount 'folder-editor-rejected') 0 'no rejected launches from stale controls'
    Test-CheckoutValue (@(Get-ChildItem -LiteralPath $programsDir -File -Filter 'request-*.txt').Count) 0 'no early process'
}

function Start-EditorWindow([string]$Mode,[hashtable]$Programs,[switch]$ReadOnly) {
    if ($report.Windows.Count) {
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode) {
            throw 'Prior folder editor fixture failed to exit'
        }
        $probe.Dispose()
        if ($probe.Forced) {throw 'Unexpected forced exit'}
        $script:probe=[RevGroveProbe]::new()
    }
    $script:layout=Join-Path $run "$Mode-layout.json"
    $script:events=Join-Path $run "$Mode-events.tsv"
    $profileDir=Join-Path $run "data-$Mode"
    $null=New-Item -ItemType Directory -Path $profileDir
    $profileFile=Join-Path $profileDir 'session.json'
    $config=@{schema=2;choices=@{programs=$Programs}}
    $argument=$linked
    if ($Mode -eq 'chosen') {
        $items=@(@{path=$linked;alias='关联项目';verified_root=$true},@{path=$repo;alias='后台主树';verified_root=$true})
        $config.library=@{current=0;spaces=@(@{name='编辑器';repos=$items;tabs=@($linked,$repo);selected=0})}
        $argument=''
    }
    $config|ConvertTo-Json -Depth 8|Set-Content -LiteralPath $profileFile -Encoding utf8NoBOM
    $script:beforeProfile=(Get-FileHash -LiteralPath $profileFile).Hash
    $app=New-CheckoutProcess $exe
    $app.Environment['REVGROVE_DATA_DIR']=$profileDir
    $app.Environment['REVGROVE_TIMINGS']=$events
    $app.Environment['REVGROVE_UI_LAYOUT']=$layout
    $probe.Start($app,$argument,$ReadOnly.IsPresent)
    Wait-CheckoutCondition "loaded linked tree for $Mode" {
        (Get-CheckoutCount 'history-complete') -ge 1 -and (Get-CheckoutRegion 'commit-0')
    }
    if ($probe.ClientSizeDips()[0] -lt 1150) {
        $probe.Resize([int](1460*$probe.PixelScale()),[int](925*$probe.PixelScale()))
    }
    Wait-CheckoutCondition "folder button availability in $Mode" {
        $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $probe.ClientSizeDips()[0] -ge 1150 -and $frame.Contains('folder') -and
            $frame.Contains('terminal') -and $frame.Contains('folder-editor') -ne $ReadOnly.IsPresent
    }
    $report.Windows.Add($Mode)
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    [IO.File]::WriteAllText("$repo\seed.txt",'fixture')
    $null=Invoke-CheckoutGit @('add','--','seed.txt')
    $null=Invoke-CheckoutGit @('-c','user.name=Folder','-c','user.email=fixture@example.invalid','commit','--no-gpg-sign','-qm','base')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','review','--',$linked,'HEAD')
    $refs=Invoke-CheckoutGit @('show-ref')
    $index=Invoke-CheckoutGit @('-C',$linked,'rev-parse','--path-format=absolute','--git-path','index')
    $indexHash=(Get-FileHash -LiteralPath $index).Hash
    $trees=Invoke-CheckoutGit @('worktree','list','--porcelain')
    New-FolderProbe
    Start-EditorWindow 'setup' @{editor=$plainPath}
    Invoke-CheckoutStep 'folder-editor' 'folder-editor-setup'
    Wait-CheckoutCondition 'unsupported file editor directs to folder settings' {
        (Get-CheckoutRegion 'folder-editor-choose') -and (Get-CheckoutRegion 'editor-choose')
    }
    Invoke-CheckoutClick 'prefs-close'
    Test-CheckoutValue (Get-CheckoutCount 'folder-editor-started') 0 'no launches in setup'

    Start-EditorWindow 'chosen' @{editor=$codePath;folder_editor=$zedPath}
    Test-EditorDismissAndRefresh
    Invoke-CheckoutStep 'folder-editor' 'folder-editor-started'
    Test-EditorRequest 'Zed.exe'
    Start-EditorWindow 'missing' @{editor=$codePath;folder_editor=(Join-Path $programsDir 'missing\Code.exe')}
    Invoke-CheckoutStep 'folder-editor' 'folder-editor-rejected'
    Test-CheckoutValue (Get-CheckoutCount 'folder-editor-started') 0 'invalid explicit choice never falls back'
    Start-EditorWindow 'fallback' @{editor=$codePath}
    Test-EditorMenu $true
    Start-EditorWindow 'readonly' @{editor=$codePath;folder_editor=$zedPath} -ReadOnly
    Test-EditorMenu $false
    Test-CheckoutValue (Get-CheckoutCount 'folder-editor-started') 0 'no launches in read-only window'
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref')) $refs 'refs unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('worktree','list','--porcelain')) $trees 'registrations unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('-C',$linked,'status','--porcelain=v1')) '' 'linked worktree clean'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $indexHash 'index bytes unchanged'
    Test-CheckoutValue (@(Get-ChildItem -LiteralPath $programsDir -File -Filter 'request-*.txt').Count) 2 'two explicit requests only'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed) {throw 'Folder editor fixture did not exit cleanly'}
try {
    Test-CheckoutValue (Get-FileHash -LiteralPath "$run\data-readonly\session.json").Hash $beforeProfile 'read-only session unchanged'
} catch {
    $report.Passed=$false
    $report.Failure=$_.Exception.Message
    throw
} finally {
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8NoBOM
}
Write-Host "PASS FolderEditor $($report.Windows.Count) windows, $($report.Checks.Count) checks, $($report.Clicks.Count) controls."
