#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [switch]$CaptureImages,
    [ValidateRange(15,180)][int]$TimeoutSeconds=45
)
. "$PSScriptRoot\checkout-probe.ps1" -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$report.Suite='ReaderRefresh'
$scroll=Join-Path $run 'scroll.tsv'
function Get-ReaderCount([string]$Event) {
    if (!(Test-Path -LiteralPath $events)) {return 0}
    @([RevGroveProbe]::ReadRecords($events) | Where-Object {$_ -match $Event}).Count
}
function Get-ReaderTop([string]$Kind) {
    if (!(Test-Path -LiteralPath $scroll)){return -1}
    $rows=[RevGroveProbe]::ReadRecords($scroll)
    for ($i=$rows.Length-1; $i -ge 0; $i--) {
        if ($rows[$i] -match ('^'+$Kind+'\t(\d+)\t(\d+)') -and ([int]$Matches[2]-[int]$Matches[1]) -gt 1) {
            return [int]$Matches[1]
        }
    }
    return -1
}
function Save-ReaderFrame([string]$Name) {
    if (!$CaptureImages){return}
    $flag=Join-Path $run 'snapshot.request'
    [IO.File]::WriteAllText($flag,'image')
    Wait-CheckoutCondition "paint $Name" {!(Test-Path -LiteralPath $flag)}
    $frame=Get-Content "$run\frame.json" -Raw|ConvertFrom-Json -AsHashtable
    if ($frame.Contains('capture_error')){throw $frame.capture_error}
    Copy-Item -LiteralPath "$run\scene.png" -Destination "$run\$Name.png"
}
function Jump-ReaderText([int]$Line){
    Invoke-CheckoutStep '跳行' 'diff-jump-open'
    Send-CheckoutFieldText 'diff-jump-input' 'jump-go' "+$Line"
    Invoke-CheckoutClick 'jump-go'
    # Four patch headers and one hunk header precede source line 1. All
    # 300 rows in this fixture are one-to-one replacements on the right.
    $cell="diff-cell-$(3*($Line+4)+2)"
    Wait-CheckoutCondition "jumped near source $Line" {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        !$v.Contains('diff-jump-input') -and !$v.Contains('jump-go') -and
            $v.Contains($cell) -and (Get-ReaderTop 'patch') -ge $Line-50
    }
}
function Test-ReadingPreserved([string] $Mode,[string]$Name,[scriptblock] $Action) {
    $event='diff-restored '+$Mode+' .*writable=false'
    $view=if ($Mode -eq 'text') {'patch'} else {'byte'}
    $before=Get-ReaderTop $view
    $prior=Get-ReaderCount $event
    & $Action
    Wait-CheckoutCondition "new verified generation for $Name" {(Get-ReaderCount $event) -gt $prior}
    [Threading.Thread]::Sleep(250)
    Wait-CheckoutCondition "same visible rows with no old approval $Name" {
        [math]::Abs((Get-ReaderTop $view)-$before) -le 1 -and
            !(Get-CheckoutRegion '暂存选区') -and !(Get-CheckoutRegion '暂存此块') -and !(Get-CheckoutRegion 'run-action')
    }
    $report["$Name-rows"]=@($before,(Get-ReaderTop $view))
}
function Get-CurrentBytePage {
    $pages=@([RevGroveProbe]::ReadRecords($events)|Where-Object {$_ -match 'byte-page page='})
    if (!$pages.Count) {return ''}
    return $pages[-1]
}
try {
    $null=Invoke-CheckoutGit @('init','-q','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','--local','user.name','Reader refresh')
    $null=Invoke-CheckoutGit @('config','--local','user.email','reader@example.invalid')
    $null=Invoke-CheckoutGit @('config','--local','core.autocrlf','false')
    $text=Join-Path $repo 'a-source.rs'
    $blob=Join-Path $repo 'b-data.bin'
    $other=Join-Path $repo 'z-other.txt'
    [IO.File]::WriteAllLines($text,[string[]]@(1..300|ForEach-Object {"fn old_$_() {}"}))
    $binary=[byte[]]::new(160*1024)
    [IO.File]::WriteAllBytes($blob,$binary)
    [IO.File]::WriteAllText($other,'known')
    $null=Invoke-CheckoutGit @('add','--all')
    $null=Invoke-CheckoutGit @('commit','--quiet','--no-gpg-sign','-m','initial')
    $null=Invoke-CheckoutGit @('worktree','add','-q','--detach',$linked,'HEAD')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    $index=Invoke-CheckoutGit @('ls-files','--stage','-z')
    $new=[string[]]@(1..300|ForEach-Object {"fn new_$_() {}"})
    [IO.File]::WriteAllLines($text,$new)
    $binary[110000]=0xab
    $binary[110001]=0xcd
    [IO.File]::WriteAllBytes($blob,$binary)
    [IO.File]::WriteAllLines((Join-Path $linked 'a-source.rs'),$new)
    [IO.File]::WriteAllBytes((Join-Path $linked 'b-data.bin'),$binary)
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $start.Environment['REVGROVE_SCROLL_TRACE']=$scroll
    if ($CaptureImages){$start.Environment['REVGROVE_DIAGNOSTICS_DIR']=$run}
    $probe.Start($start,$repo)
    Wait-CheckoutCondition 'checkout ready' {(Get-CheckoutCount 'history-complete') -gt 0}
    Invoke-CheckoutStep 'local' 'local-open'
    Wait-CheckoutCondition 'local source loaded' {(Get-CheckoutRegion '暂存文件') -and (Get-CheckoutRegion 'diff-cell-17')}
    Jump-ReaderText 180
    $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
    $ids=@($v.Keys|Where-Object {$_ -match '^diff-cell-\d+' -and ([int]($_ -replace '^diff-cell-',''))%3 -eq 2}|Sort-Object {$v[$_][1]})
    Invoke-CheckoutClick $ids[5]
    Wait-CheckoutCondition 'original single-row approval could be opened' {(Get-CheckoutRegion '暂存选区')}
    Save-ReaderFrame 'before-other-change'
    Test-ReadingPreserved 'text' 'unrelated-edit' {[IO.File]::AppendAllText($other,'-one')}
    Save-ReaderFrame 'after-other-change'
    Invoke-CheckoutClick 'diff-settings'
    $layouts=Get-ReaderCount 'diff-layout rows=305 '
    Invoke-CheckoutStep 'diff-context-5' 'diff-ready'
    Wait-CheckoutCondition 'new text layout after changing to five context lines' {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        (Get-ReaderCount 'diff-layout rows=305 ') -gt $layouts -and
            $v.Contains('diff-reset') -and $v.Contains('diff-cr') -and @($v.Keys -match '^diff-cell-').Count -gt 1
    }
    Invoke-CheckoutClick 'diff-settings'
    Wait-CheckoutCondition 'five-line settings closed before the next jump' {
        $v=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        !$v.Contains('diff-cr') -and $v.Contains('跳行')
    }
    Jump-ReaderText 220
    Test-ReadingPreserved 'text' 'non-default-F5' {$probe.Key(0x74)}
    $prior=Get-CheckoutCount 'diff-ready'
    $new[20]='fn alt_21() {}'
    [IO.File]::WriteAllLines($text,$new)
    Wait-CheckoutCondition 'same-sized source edit resets old position' {
        (Get-CheckoutCount 'diff-ready') -gt $prior -and (Get-ReaderTop 'patch') -eq 0
    }
    Invoke-CheckoutClick 'diff-settings'
    Invoke-CheckoutStep 'diff-reset' 'diff-ready'
    Invoke-CheckoutClick 'diff-settings'
    Invoke-CheckoutClick 'file-1'
    Wait-CheckoutCondition 'binary page loaded' {(Get-CheckoutRegion 'byte-search')}
    Invoke-CheckoutClick 'byte-search'
    Send-CheckoutFieldText 'byte-field' 'byte-submit' 'AB CD'
    Invoke-CheckoutClick 'byte-submit'
    Wait-CheckoutCondition 'working byte hit on page four' {
        (Get-CurrentBytePage) -match 'page=4 format=Hex offset=110000 ' -and (Get-ReaderTop 'byte') -gt 80
    }
    Test-ReadingPreserved 'page' 'binary-other-change' {[IO.File]::AppendAllText($other,'-two')}
    Wait-CheckoutCondition 'same query and hit after status' {
        (Get-CheckoutRegion 'byte-field') -and (Get-CheckoutRegion 'byte-hit') -and
            (Get-CurrentBytePage) -match 'page=4 format=Hex offset=110000 '
    }
    Invoke-CheckoutClick 'byte-close'
    Save-ReaderFrame 'page-restored'
    $originalTop=Get-ReaderTop 'byte'
    $prior=Get-ReaderCount 'diff-restored page '
    Invoke-CheckoutClick 'side-group-0'
    Invoke-CheckoutClick 'wt-1' -Double
    Wait-CheckoutCondition 'second tab independent' {(Get-CheckoutRegion 'tab-1') -and (Get-CheckoutCount 'history-complete') -ge 3}
    Invoke-CheckoutStep 'local' 'local-open'
    Invoke-CheckoutClick 'file-1'
    Wait-CheckoutCondition 'same path in linked checkout starts on first page' {
        (Get-CheckoutRegion 'byte-next') -and (Get-CurrentBytePage) -match 'page=1 .*offset=0 '
    }
    Invoke-CheckoutClick 'byte-next'
    Wait-CheckoutCondition 'linked tab independently moved to page two' {(Get-CurrentBytePage) -match 'page=2 '}
    [IO.File]::AppendAllText($other,'-three')
    [Threading.Thread]::Sleep(1200)
    Invoke-CheckoutClick 'tab-0'
    Wait-CheckoutCondition 'dormant refresh restores only the original checkout' {
        (Get-ReaderCount 'diff-restored page ') -gt $prior -and (Get-CurrentBytePage) -match 'page=4 .*offset=110000 ' -and
            [math]::Abs((Get-ReaderTop 'byte')-$originalTop) -le 1
    }
    $prior=Get-CheckoutCount 'diff-ready'
    $binary[150000]=0x77
    [IO.File]::WriteAllBytes($blob,$binary)
    Wait-CheckoutCondition 'same size change outside current page invalidates old hit' {
        (Get-CheckoutCount 'diff-ready') -gt $prior -and (Get-CurrentBytePage) -match 'page=1 .*offset=0 ' -and !(Get-CheckoutRegion 'byte-hit')
    }
    Invoke-CheckoutClick 'byte-next'
    Wait-CheckoutCondition 'page two before explicit switch' {(Get-CurrentBytePage) -match 'page=2 '}
    Invoke-CheckoutClick 'file-0'
    Wait-CheckoutCondition 'explicit source switch starts at top' {(Get-CheckoutRegion 'diff-wrap') -and (Get-ReaderTop 'patch') -eq 0}
    Invoke-CheckoutClick 'file-1'
    Wait-CheckoutCondition 'explicit file switch forgets paging position' {(Get-CurrentBytePage) -match 'page=1 .*offset=0 '}
    Test-CheckoutValue (Invoke-CheckoutGit @('rev-parse','HEAD')) $head 'HEAD unchanged'
    Test-CheckoutValue (Invoke-CheckoutGit @('ls-files','--stage','-z')) $index 'all index entries unchanged'
    Test-CheckoutValue (Get-ReaderCount 'diff-restored .*writable=true|write-(ok|error)') '0' 'no restored approval or write'
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    Stop-CheckoutWindow
}
if (!$report.Passed){throw 'Reader refresh window did not close cleanly'}
Write-Host "PASS ReaderRefresh $($report.Checks.Count) checks, $($report.Clicks.Count) clicks."
