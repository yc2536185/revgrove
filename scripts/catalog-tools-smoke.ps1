#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$HomeOnly,
    [ValidateRange(15,180)][int]$TimeoutSeconds=60
)
# A private desktop and working directories only. The sole terminal program
# reachable from this fixture is an inert, locally compiled recorder. Explorer
# is never activated. The Rust hand-off test checks its directory callback.
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='CatalogTools'
$report.Windows=[Collections.Generic.List[string]]::new()
$report.ToolEvents=[Collections.Generic.List[string]]::new()
$report.Frames=[Collections.Generic.List[object]]::new()
$linked=Join-Path $sample '评审 B & (linked) [2]; %TEMP%'
$homeDir=Join-Path $run '私有用户 Home'
$programsDir=Join-Path $run 'private-programs'
$bin=Join-Path $programsDir 'PowerShell\7'
$recorder=Join-Path $bin 'pwsh.exe'
$seen=[Collections.Generic.HashSet[string]]::new()

# GPUI still paints controls behind dialogs. Require the foreground surface,
# its focus and the bound command in one snapshot before sending input.
$catalogOverlays='library-cancel','tab-pin','tab-terminal','tab-explorer','palette-input','dismiss-palette',
    'commit-message','cancel-action','run-action','commit-frozen','commit-copy-back','input-all','input-paste',
    'draft-copy','draft-return','draft-quit','draft-next','draft-previous','plan-confirm','plan-preview','plan-cancel'
$editorControls='commit-message','run-action','cancel-action'
$paletteControls='palette-input','dismiss-palette'
$stagedControls='toolbar-branch','file-0','取消暂存文件','提交已暂存的修改'
$catalogControls='catalog-search','catalog-home-terminal','catalog-recorder-only','catalog-terminal-modern','library-1'

function Wait-CatalogFrame(
    [string]$Label,[string[]]$With,[string[]]$Without=@(),[string]$Focused='',
    [string]$TitlePart='',[int]$Rows=-1,[string]$Route='',[int]$MinWidth=0
) {
    $exclude=$Without+@($catalogOverlays | Where-Object {$_ -notin $With})
    $paint=[ordered]@{Stage=$Label;Waiting=@();Covered=@();Focus=$Focused;Ready=$false}
    $report.Frames.Add($paint)
    $sampled=@{Last=''}
    Wait-CheckoutCondition $Label {
        $previous=$sampled.Last
        $sampled.Last=''
        if ($null -eq $probe.WindowMs -or ($TitlePart -and !([string]$probe.Title).Contains($TitlePart))) {return $false}
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if (!$frame.Count) {return $false}
        if ($frame['catalog-home-terminal'] -and !$frame['catalog-recorder-only']) {throw 'Recorder-only interlock missing.'}
        $paint.Covered=@($exclude | Where-Object {$frame.Contains($_)})
        $paint.Waiting=@($With | Where-Object {!$frame[$_]})
        if ($paint.Covered.Count -or $paint.Waiting.Count) {return $false}
        $client=$probe.ClientSizeDips()
        if ($client[0] -lt $MinWidth) {return $false}
        $signature=$client -join ','
        foreach ($key in $With) {
            $box=$frame[$key]
            if ($box.Count -ne 4 -or $box[2] -lt 4 -or $box[3] -lt 4 -or
                $box[0] -lt 0 -or $box[0] -ge $client[0] -or $box[1] -lt 0 -or $box[1] -ge $client[1]) {return $false}
            $signature+='/'+($box -join ',')
        }
        if ($Focused) {
            $field=$frame[$Focused]
            $handler=$frame['text-input-ready']
            if (!$field -or !$handler -or $handler.Count -ne 4 -or $handler[2] -le 0 -or $handler[3] -le 0 -or
                [math]::Abs($handler[0]-$field[0])+2 -ge $field[2]/2 -or
                [math]::Abs($handler[1]-$field[1])+2 -ge $field[3]/2) {return $false}
            $signature+='/'+($handler -join ',')
        }
        if ($Rows -ge 0 -and @($frame.Keys -cmatch '^palette-row-\d+$').Count -ne $Rows) {return $false}
        if ($Route -and ($frame[$Route] -join ',') -cne ($frame['palette-row-0'] -join ',')) {return $false}
        $sampled.Last=$signature
        if ($previous -cne $signature) {return $false}
        $sampled.Frame=$frame
        $paint.Ready=$true
        return $true
    }
    return $sampled.Frame
}

function Invoke-CatalogClick(
    [string]$Control,[string]$EventName='',[switch]$Secondary,
    [string[]]$With=@(),[string[]]$Without=@(),[string]$Focused='',[string]$TitlePart=''
) {
    $rows=-1
    $route=''
    switch -Regex ($Control) {
        '^palette-command-(Commit|ShowDrafts)$' {
            # ShowDrafts can occur at another ordinal in a partially filtered
            # list. Only Commit has a dedicated query marker in this build.
            $With+=$paletteControls+'palette-row-0'+$stagedControls
            if ($Control -eq 'palette-command-Commit') {$With+='palette-query-Commit'}
            $Without+='catalog-search'
            $Focused='palette-input'
            $rows=1
            $route=$Control
            break
        }
        '^(commit-message|cancel-action)$' {$With+=$editorControls; $Focused='commit-message'; break}
        '^input-all$' {$With+=$editorControls+'input-paste'; break}
        '^提交已暂存的修改$' {$With+=$stagedControls; $Without+='catalog-search'; break}
        '^library-1$' {$With+=$catalogControls+'summary-complete'; $Without+='tab-1'; break}
        '^library-cancel$' {$With+='catalog-search','library-1','scan-all','catalog-group-field'; break}
        '^catalog-home-terminal$' {$With+='catalog-recorder-only','catalog-terminal-modern'; break}
        '^catalog-terminal-(1|disabled-2)$' {
            $With+=$catalogControls+'summary-complete'+'catalog-terminal-1'+'catalog-explorer-1'
            $Without+='catalog-terminal-disabled-1','tab-1'
            break
        }
        '^terminal$' {$With+='tab-1','folder'; $Without+='catalog-search'; break}
        '^tab-terminal$' {$With+='tab-0','tab-1','tab-pin','tab-explorer'; $Without+='catalog-search'; break}
    }
    $frame=Wait-CatalogFrame "visible $Control" (@($Control)+$With) $Without $Focused $TitlePart $rows $route
    if ($EventName) {$mark=Get-CheckoutCount $EventName}
    $box=$frame[$Control]
    $probe.Click($box[0],$box[1],$Secondary.IsPresent)
    $report.Clicks.Add($Control)
    if ($EventName) {
        Wait-CheckoutCondition "$Control -> $EventName" {(Get-CheckoutCount $EventName) -gt $mark}
        Test-CheckoutValue (Get-CheckoutCount $EventName) ($mark+1) "one $EventName after $Control"
    }
}

function New-CatalogRecorder {
    $null=New-Item -ItemType Directory -Path $homeDir,$bin
    $source=Join-Path $programsDir 'recorder.rs'
    $body=@'
#![windows_subsystem="windows"]
use std::{env,fs,io::Write,process};
fn main() {
    let exe = env::current_exe().unwrap();
    let path = exe.parent().unwrap().join(format!("request-{}.pending",process::id()));
    let mut f = fs::File::create_new(&path).unwrap();
    writeln!(f,"{}",exe.display()).unwrap();
    writeln!(f,"{}",env::current_dir().unwrap().display()).unwrap();
    for arg in env::args().skip(1) {
        writeln!(f,"{arg}").unwrap();
    }
    drop(f);
    fs::rename(&path,path.with_extension("txt")).unwrap();
}
'@
    [IO.File]::WriteAllText($source,$body,[Text.UTF8Encoding]::new($false))
    $build=New-CheckoutProcess (Join-Path $PSHOME 'pwsh.exe')
    $build.WorkingDirectory=$root
    $build.Environment['REVGROVE_TOOLCHAIN_ROOT']=$tools
    $build.Environment['REVGROVE_RECORDER_INPUT']=$source
    $build.Environment['REVGROVE_RECORDER_OUTPUT']=$recorder
    $compile={
        $ErrorActionPreference='Stop'
        . .\scripts\env.ps1
        & "$env:CARGO_HOME\bin\rustc.exe" --edition=2024 --target=x86_64-pc-windows-msvc -C codegen-units=1 -C "linker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER" $env:REVGROVE_RECORDER_INPUT -o $env:REVGROVE_RECORDER_OUTPUT
        exit $LASTEXITCODE
    }
    foreach ($arg in '-NoLogo','-NoProfile','-NonInteractive','-Command',$compile.ToString()) {
        $build.ArgumentList.Add($arg)
    }
    $compiler=[Diagnostics.Process]::Start($build)
    try {
        $compiler.WaitForExit()
        if ($compiler.ExitCode -ne 0) { throw 'Failed to compile the catalog recorder.' }
    } finally { $compiler.Dispose() }
}

function Start-CatalogFixture([string]$Mode,[switch]$Empty,[switch]$ReadOnly) {
    if ($report.Windows.Count) {
        if (!$probe.RequestClose() -or !$probe.Child.WaitForExit(30000) -or $probe.Child.ExitCode) {
            throw 'Prior catalog fixture failed to exit.'
        }
        $probe.Dispose()
        if ($probe.Forced) {throw 'Unexpected forced exit.'}
        $script:probe=[RevGroveProbe]::new()
    }
    $script:layout=Join-Path $run "$Mode-layout.json"
    $script:events=Join-Path $run "$Mode-events.tsv"
    $profileDir=Join-Path $run "data-$Mode"
    $null=New-Item -ItemType Directory -Path $profileDir
    $script:session=Join-Path $profileDir 'session.json'
    $space=@{name='Review';selected=0;tabs=@();repos=@()}
    if (!$Empty) {
        $space.tabs=@($repo)
        $space.repos=@(
            @{path=$repo;alias='Main A';verified_root=$true},
            @{path=$linked;alias='Review B';verified_root=$true},
            @{path=(Join-Path $sample 'missing');alias='Offline';verified_root=$true}
        )
        if ($Mode -eq 'scope') {
            # The names are intentionally identical. Only A has staged data.
            $space.repos[1].alias=$space.repos[0].alias
        }
    }
    $settings=@{schema=2;choices=@{home=$true;programs=@{terminal='Modern'}};library=@{current=0;spaces=@($space)}}
    $settings | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $session -Encoding utf8NoBOM
    $script:originalSession=(Get-FileHash -LiteralPath $session).Hash
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']=$profileDir
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_CATALOG_RECORDER_SHA256']=$recorderHash
    # A Windows x64 child can initialize ProgramFiles from ProgramW6432 at
    # process startup. Redirect the complete family in this child only.
    foreach ($key in 'ProgramFiles','ProgramW6432','ProgramFiles(x86)') {
        $start.Environment[$key]=$programsDir
    }
    $start.Environment['USERPROFILE']=$homeDir
    $start.Environment['HOME']=$homeDir
    foreach ($key in 'ProgramFiles','ProgramW6432','ProgramFiles(x86)') {
        if ((Join-Path $start.Environment[$key] 'PowerShell\7\pwsh.exe') -cne $recorder) {
            throw "Unverified private recorder root for $key."
        }
    }
    if ((Get-FileHash -LiteralPath $recorder).Hash -cne $recorderHash) {throw 'Unverified recorder.'}
    $probe.Start($start,'',$ReadOnly.IsPresent)
    $report.Windows.Add($Mode)
    Wait-CheckoutCondition "$Mode overview selected recorder preset without a real terminal" {
        if ($null -eq $probe.WindowMs) {return $false}
        $frame=[RevGroveProbe]::ReadShared($layout) | ConvertFrom-Json -AsHashtable
        if ($frame['catalog-home-terminal'] -and !$frame['catalog-recorder-only']) {
            throw 'The app lacks the recorder-only interlock. No tool was requested.'
        }
        $frame['catalog-terminal-modern'] -and $frame['catalog-home-terminal'] -and
            $frame['catalog-recorder-only'] -and
            ([bool]$frame['tab-0'] -eq !$Empty) -and
            ($Empty -or ($frame['summary-complete'] -and $frame['catalog-terminal-1'] -and
                $frame['catalog-explorer-1'] -and $frame['catalog-terminal-disabled-2'] -and
                $frame['catalog-explorer-disabled-2'] -and ([string]$probe.Title).Contains('Main A')))
    }
}

function Invoke-CatalogTool([string]$Control,[string]$Expected,[switch]$Enter) {
    $before=[RevGroveProbe]::ReadRecords($events).Count
    if ($Enter) {
        # Terminal has no command-specific probe. This query is restricted
        # to the recorder-only overview and must leave exactly one result.
        $null=Wait-CatalogFrame 'unique generic terminal command' ($paletteControls+'palette-row-0'+'catalog-search'+'catalog-recorder-only'+'catalog-home-terminal') @('tab-1','palette-command-Commit','palette-command-ShowDrafts') -Focused 'palette-input' -Rows 1
        $probe.Key(13)
    } else {
        Invoke-CatalogClick $Control
    }
    $scan=@{Index=$before;Cause='no-stage'}
    Wait-CheckoutCondition "$Control -> $Expected" {
        $records=[RevGroveProbe]::ReadRecords($events)
        while ($scan.Index -lt $records.Count) {
            $record=$records[$scan.Index]
            $scan.Index++
            if ($record -match '\t(tool-failure stage=[a-z-]+ kind=[A-Za-z0-9]+ os=(?:none|-?\d+))$') {
                $scan.Cause=$Matches[1]
                $report.ToolEvents.Add($scan.Cause)
            } elseif ($record -match '\t((?:catalog|tab)-(?:home-terminal-started|terminal-started|explorer-requested|tool-rejected|tool-stale))$') {
                $actual=$Matches[1]
                $report.ToolEvents.Add($actual)
                if ($actual -cne $Expected) {throw "$Control expected $Expected, received $actual ($($scan.Cause))."}
                if ($actual -like '*-tool-rejected' -and $scan.Cause -notlike 'tool-failure stage=checkout-*') {
                    throw "$Control was rejected at the wrong stage ($($scan.Cause))."
                }
                return $true
            }
        }
        return $false
    }
}

function Test-CatalogReceipt([string]$Expected) {
    Wait-CheckoutCondition 'verified private recorder identity, PID, directory and arguments' {
        $records=@(Get-ChildItem -LiteralPath $bin -Filter 'request-*.txt' -File | Where-Object { !$seen.Contains($_.Name) })
        if (!$records.Count) {return $false}
        if ($records.Count -ne 1) {throw 'Multiple processes for one command.'}
        $lines=[IO.File]::ReadAllLines($records[0].FullName)
        if ($records[0].Name -notmatch '^request-(\d+)\.txt$') {throw 'Malformed recorder response.'}
        $processId=$Matches[1]
        if ($lines.Count -ne 5 -or [IO.Path]::GetFullPath($lines[0]) -ine $recorder -or
            (Get-FileHash -LiteralPath $recorder).Hash -cne $recorderHash -or
            (Get-CheckoutCount "catalog-recorder-verified pid=$processId") -ne 1) {
            throw 'Recorder executable, digest or process identity did not match the approved fixture.'
        }
        if ([IO.Path]::GetFullPath($lines[1]) -ine $Expected -or
            ($lines[2..4] -join ' ') -cne '-NoLogo -NoProfile -NoExit') {throw 'Wrong terminal directory or argument list.'}
        $null=$seen.Add($records[0].Name)
        return $true
    }
}

function Assert-CatalogIdle {
    [Threading.Thread]::Sleep(450)
    $probe.Observe()
    Test-CheckoutValue (@(Get-ChildItem -LiteralPath $bin -File -Filter 'request-*.txt').Count) $seen.Count 'no rogue recorder launch'
    Test-CheckoutValue (Get-CheckoutCount 'catalog-explorer-requested') 0 'no Explorer process requested'
    Test-CheckoutValue (Get-CheckoutCount 'tab-explorer-requested') 0 'tab Explorer only checked through the Rust callback'
}

function Move-CatalogFixture([string]$From,[string]$To) {
    $expected=Join-Path ([IO.Path]::GetTempPath()) "sg-checkout-window-$id"
    if ($sample -cne $expected -or $id -cnotmatch '^[a-f0-9]{32}$' -or
        ([IO.File]::GetAttributes($sample) -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Unexpected private sample.'
    }
    foreach ($path in $From,$To) {
        if ($path -cnotin @($linked,$heldTree,$replacementTree) -or
            [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -cne $sample) {
            throw 'Unexpected test checkout location.'
        }
    }
    for ($attempt=0; ; $attempt++) {
        $pointer=Join-Path $From '.git'
        foreach ($path in $From,$pointer) {
            if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
                throw 'Unexpected test checkout redirect.'
            }
        }
        if ((Get-FileHash -LiteralPath $pointer).Hash -cne $markerHash -or (Test-Path -LiteralPath $To)) {
            throw 'Changed test worktree or occupied destination.'
        }
        try { [IO.Directory]::Move($From,$To); break }
        catch {
            $code=$_.Exception.GetBaseException().HResult -band 0xffff
            if ($code -notin 5,32,33 -or $attempt -ge 30 -or (Test-Path -LiteralPath $To)) {throw}
            [Threading.Thread]::Sleep(100)
        }
    }
}

function Test-VerifiedTabTools([switch]$ReadOnly) {
    if ($probe.ClientSizeDips()[0] -lt 1150) {
        $probe.Resize([int](1460*$probe.PixelScale()),[int](925*$probe.PixelScale()))
    }
    # Below 1150 DIPs the editor is hidden even in writable mode. Require
    # enough width for the read-only absence check to distinguish permissions.
    $null=Wait-CatalogFrame 'wide overview before opening B' $catalogControls @('tab-1') -MinWidth 1150
    Invoke-CatalogClick 'library-1' 'history-complete'
    $toolbar='terminal','folder','tab-1','commit-0'
    $hidden=@('catalog-search')
    if ($ReadOnly) {$hidden+='folder-editor'} else {$toolbar+='folder-editor'}
    $null=Wait-CatalogFrame 'linked checkout toolbar uses the existing access mode' $toolbar $hidden -TitlePart 'Review B' -MinWidth 1150
    Invoke-CatalogTool 'terminal' 'tab-terminal-started'
    Test-CatalogReceipt $linked
    Invoke-CatalogClick 'tab-0' -Secondary -With $toolbar -Without $hidden -TitlePart 'Review B'
    $menu='tab-pin','tab-terminal','tab-explorer'
    $null=Wait-CatalogFrame 'background tab offers both directory tools without switching' $menu $hidden -TitlePart 'Review B'
    Invoke-CatalogTool 'tab-terminal' 'tab-terminal-started'
    Test-CatalogReceipt $repo
    Test-CheckoutValue ($probe.Title.Contains('Review B')) 'True' 'background launch left B selected'
    $box=(Wait-CatalogFrame 'background tab menu dismissed before holding the toolbar' $toolbar $hidden -TitlePart 'Review B')['terminal']
    $count=Get-CheckoutCount 'history-complete'
    $probe.Pointer(0x200,$box[0],$box[1],0)
    $probe.Pointer(0x201,$box[0],$box[1],1)
    try {
        $probe.Key(116)
        Wait-CheckoutCondition 'terminal held across repository refresh' {(Get-CheckoutCount 'history-complete') -gt $count}
        $next=(Wait-CatalogFrame 'toolbar restored after refresh' $toolbar $hidden -TitlePart 'Review B')['terminal']
        if ($next[0] -ne $box[0] -or $next[1] -ne $box[1]) {throw 'Held terminal moved during refresh.'}
    } finally { $probe.Pointer(0x202,$box[0],$box[1],0) }
    Assert-CatalogIdle
    Test-CheckoutValue (Get-CheckoutCount 'tab-tool-check') 2 'held terminal never requested an additional check'
    if ($ReadOnly) {return}

    # Keep the original Git pointer bytes, branch, index, file and pathname.
    # Only the identity of B's checkout directory changes while its menu is open.
    Invoke-CatalogClick 'tab-0' -With $toolbar -Without $hidden -TitlePart 'Review B'
    Invoke-CatalogClick 'tab-1' -Secondary -With $toolbar -Without $hidden -TitlePart 'Main A'
    $null=Wait-CatalogFrame 'background B menu captured before replacing its directory' $menu $hidden -TitlePart 'Main A'
    $heldTree=Join-Path $sample 'held-catalog-worktree'
    $replacementTree=Join-Path $sample 'replacement-catalog-worktree'
    $null=New-Item -ItemType Directory -Path $replacementTree
    foreach ($name in '.git','file.txt') {
        [IO.File]::Copy((Join-Path $linked $name),(Join-Path $replacementTree $name),$false)
    }
    $moved=$false
    $substituted=$false
    try {
        Move-CatalogFixture $linked $heldTree
        $moved=$true
        Move-CatalogFixture $replacementTree $linked
        $substituted=$true
        Invoke-CatalogTool 'tab-terminal' 'tab-tool-rejected'
        Assert-CatalogIdle
    } finally {
        if ($substituted) {Move-CatalogFixture $linked $replacementTree}
        if ($moved) {Move-CatalogFixture $heldTree $linked}
    }
    Test-CheckoutValue (Get-CheckoutCount 'tab-terminal-started') 2 'a copied .git pointer never authorizes a replacement'
}

function Assert-CatalogCommandAbsent([string]$Query,[string]$Marker) {
    $excluded='library-0','library-2','tab-1'
    $empty=$paletteControls+$Marker+'catalog-search'+'library-1'
    Invoke-CatalogClick 'palette' -With $catalogControls -Without $excluded
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' $Query
    $null=Wait-CatalogFrame "hidden repository is absent from $Query" $empty $excluded -Focused 'palette-input' -Rows 0
    # Do not submit a populated command list or confirm any operation.
    $probe.Key(13)
    $null=Wait-CatalogFrame "Enter on the empty $Query result keeps the palette" $empty $excluded -Focused 'palette-input' -Rows 0
    $probe.Key(27)
    $null=Wait-CatalogFrame "dismissed $Query without changing the catalog selection" $catalogControls $excluded
}

function Test-CatalogCommandScope {
    $before=(Invoke-CheckoutGit @('ls-files','--stage','-z'))
    $synthetic='unsaved A fixture only'
    Invoke-CatalogClick 'tab-0' -With $catalogControls
    Invoke-CatalogClick 'local' 'local-open' -With 'history-search','tab-0' -Without 'catalog-search'
    Invoke-CatalogClick '已暂存' -With 'toolbar-branch','提交已暂存的修改' -Without 'catalog-search','history-search'
    Invoke-CatalogClick '提交已暂存的修改'
    $null=Wait-CatalogFrame 'staged A composer focused' $editorControls -Focused 'commit-message'
    Send-CheckoutFieldText 'commit-message' 'run-action' $synthetic
    Invoke-CatalogClick 'cancel-action'
    Invoke-CatalogClick 'overview' -With $stagedControls -Without 'catalog-search'
    Invoke-CatalogClick 'catalog-search' -With ($catalogControls+'library-0'+'library-2')
    Send-CheckoutFieldText 'catalog-search' 'catalog-home-terminal' '评审 B'
    $null=Wait-CatalogFrame 'focused catalog search selects only the other same-name worktree' $catalogControls 'library-0','library-2','tab-1' -Focused 'catalog-search'
    foreach ($name in 'Commit','Push','RepositorySettings','CopyPath') {
        Assert-CatalogCommandAbsent ">$name" "palette-query-$name"
    }
    Assert-CatalogCommandAbsent '@' 'palette-query-refs'
    Assert-CatalogCommandAbsent '#' 'palette-query-history'
    Invoke-CatalogClick 'library-1' -Secondary -Without 'library-0','library-2'
    Invoke-CatalogClick 'library-cancel' -Without 'library-0','library-2','tab-1'
    Invoke-CatalogClick 'library-1' 'history-complete' -Without 'library-0','library-2'
    # The aliases are identical. B opens history and A retains its staged
    # local view, so the toolbar itself identifies the active checkout.
    $clean='tab-1','history-search','commit-0'
    $notClean='catalog-search','toolbar-branch','提交已暂存的修改'
    Invoke-CatalogClick 'palette' -With $clean -Without $notClean
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>Commit'
    $null=Wait-CatalogFrame 'clean B has no commit command even while A retains a draft' ($paletteControls+$clean+'palette-query-Commit') ($notClean+'palette-command-Commit') -Focused 'palette-input' -Rows 0
    $probe.Key(27)
    Invoke-CatalogClick 'tab-0' -With $clean -Without $notClean
    Invoke-CatalogClick 'palette' -With ($stagedControls+'tab-1') -Without 'catalog-search','history-search'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>Commit'
    Invoke-CatalogClick 'palette-command-Commit'
    $null=Wait-CatalogFrame 'returning to A restores its staged composer' $editorControls -Focused 'commit-message'
    Invoke-CatalogClick 'cancel-action'
    Invoke-CatalogClick 'palette' -With $stagedControls -Without 'catalog-search'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>ShowDrafts'
    Invoke-CatalogClick 'palette-command-ShowDrafts' 'drafts-open'
    $null=Wait-CatalogFrame 'only the unsaved fixture draft remains available' @('draft-return','draft-copy') @('draft-quit','draft-next','draft-previous')
    $probe.Key(27)
    Invoke-CatalogClick '提交已暂存的修改'
    Invoke-CatalogClick 'commit-message' -Secondary
    Invoke-CatalogClick 'input-all'
    $null=Wait-CatalogFrame 'draft selection returned to the composer' $editorControls -Focused 'commit-message'
    $probe.Key(8)
    Invoke-CatalogClick 'cancel-action'
    $null=Wait-CatalogFrame 'composer closed after clearing the draft' $stagedControls
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage','-z')) $before 'main staged bytes unchanged'
    Test-CheckoutValue ([RevGroveProbe]::ReadShared($session).Contains($synthetic)) 'False' 'draft absent from session'
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 'no successful writes'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 'no write attempts'
    Test-CheckoutValue (Get-CheckoutCount 'closing-with-drafts') 0 'the draft review was not a close request'
    Assert-CatalogIdle
}

if ($HomeOnly) {
    try {
        New-CatalogRecorder
        $recorderHash=(Get-FileHash -LiteralPath $recorder).Hash
        $report.RecorderSHA256=$recorderHash
        Start-CatalogFixture 'empty' -Empty
        Invoke-CatalogTool 'catalog-home-terminal' 'catalog-home-terminal-started'
        Test-CatalogReceipt $homeDir
        Assert-CatalogIdle
        $report.Passed=$true
    } catch {
        $report.Failure=$_.Exception.Message
        throw
    } finally { Stop-CheckoutWindow }
    if (!$report.Passed) {throw 'Home directory probe did not exit normally.'}
    Write-Host 'PASS CatalogTools HomeOnly private recorder verified.'
    return
}

try {
    New-CatalogRecorder
    $recorderHash=(Get-FileHash -LiteralPath $recorder).Hash
    $report.RecorderSHA256=$recorderHash
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Catalog Fixture')
    $null=Invoke-CheckoutGit @('config','user.email','catalog@example.invalid')
    [IO.File]::WriteAllText("$repo\file.txt",'seed')
    $null=Invoke-CheckoutGit @('add','file.txt')
    $null=Invoke-CheckoutGit @('commit','-q','--no-gpg-sign','-m','seed')
    $null=Invoke-CheckoutGit @('worktree','add','-q','-b','review','--',$linked,'HEAD')
    $marker=Join-Path $linked '.git'
    $saved=Join-Path $sample 'private-link-backup'
    $markerHash=(Get-FileHash -LiteralPath $marker).Hash
    $index=Invoke-CheckoutGit @('-C',$linked,'rev-parse','--path-format=absolute','--git-path','index')
    $indexHash=(Get-FileHash -LiteralPath $index).Hash
    $refs=Invoke-CheckoutGit @('show-ref')
    Start-CatalogFixture 'empty' -Empty
    Invoke-CatalogTool 'catalog-home-terminal' 'catalog-home-terminal-started'
    Test-CatalogReceipt $homeDir
    Assert-CatalogIdle

    [IO.File]::WriteAllText("$repo\file.txt",'staged in A only')
    $null=Invoke-CheckoutGit @('add','--','file.txt')
    Start-CatalogFixture 'scope'
    Test-CatalogCommandScope

    Start-CatalogFixture 'normal'
    Invoke-CatalogClick 'palette' -With $catalogControls -Without 'tab-1'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' '>Terminal'
    Invoke-CatalogTool 'palette-terminal' 'catalog-home-terminal-started' -Enter
    Test-CatalogReceipt $homeDir
    Test-CheckoutValue (Get-CheckoutCount 'catalog-home-terminal-started') 1 'overview ignored hidden checkout A'
    Invoke-CatalogTool 'catalog-terminal-1' 'catalog-terminal-started'
    Test-CatalogReceipt $linked
    Invoke-CatalogClick 'catalog-terminal-disabled-2'
    $null=Wait-CatalogFrame 'offline click and B launch kept only A open' $catalogControls @('tab-1') -TitlePart 'Main A'
    Invoke-CatalogClick 'library-1' -Secondary
    Invoke-CatalogClick 'library-cancel'
    $rowControls=$catalogControls+'summary-complete'+'catalog-terminal-1'+'catalog-explorer-1'
    $box=(Wait-CatalogFrame 'linked row available after dismissing prompt' $rowControls @('tab-1','catalog-terminal-disabled-1'))['catalog-terminal-1']
    $refresh=Get-CheckoutCount 'summary-refresh'
    $probe.Pointer(0x200,$box[0],$box[1],0)
    $probe.Pointer(0x201,$box[0],$box[1],1)
    try {
        $probe.Key(116)
        Wait-CheckoutCondition 'refresh requested while row held' {(Get-CheckoutCount 'summary-refresh') -gt $refresh}
        $next=(Wait-CatalogFrame 'refresh painted the same row while held' $rowControls @('tab-1','catalog-terminal-disabled-1'))['catalog-terminal-1']
        if ($next[0] -ne $box[0] -or $next[1] -ne $box[1]) {throw 'Held catalog terminal moved during refresh.'}
    } finally { $probe.Pointer(0x202,$box[0],$box[1],0) }
    Assert-CatalogIdle

    # Only move the private fixture's pointer, then restore its exact bytes.
    if ([IO.Path]::GetDirectoryName($linked) -cne $sample -or
        [IO.Path]::GetDirectoryName($saved) -cne $sample -or
        (Get-FileHash -LiteralPath $marker).Hash -cne $markerHash -or
        ([IO.File]::GetAttributes($marker) -band [IO.FileAttributes]::ReparsePoint)) {throw 'Unexpected linked fixture.'}
    [IO.File]::Move($marker,$saved,$false)
    try {
        Invoke-CatalogTool 'catalog-terminal-1' 'catalog-tool-rejected'
        Assert-CatalogIdle
    } finally { [IO.File]::Move($saved,$marker,$false) }
    Test-VerifiedTabTools

    Start-CatalogFixture 'readonly' -ReadOnly
    Invoke-CatalogTool 'catalog-terminal-1' 'catalog-terminal-started'
    Test-CatalogReceipt $linked
    Assert-CatalogIdle
    Test-VerifiedTabTools -ReadOnly
    Test-CheckoutValue (Get-FileHash -LiteralPath $session).Hash $originalSession 'read-only session unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $marker).Hash $markerHash 'linked pointer unchanged'
    Test-CheckoutValue (Get-FileHash -LiteralPath $index).Hash $indexHash 'linked index unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('show-ref')) $refs 'refs unchanged'
    Test-CheckoutValue $seen.Count 8 'one terminal stub per authorized click'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally { Stop-CheckoutWindow }
if (!$report.Passed) {throw 'Catalog window did not exit normally.'}
Write-Host "PASS $($report.Checks.Count) catalog tool checks."
