#Requires -Version 7.2
# Combine paired launch, workspace and wheel measurements. Reports identify
# executables by digest, never by a path or a label supplied by the fixture.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Bundle,
    [Parameter(Mandatory)][string]$PreviousExe,
    [string]$OriginalExe='SourceGit.exe',
    [Parameter(Mandatory)][string[]]$LaunchRuns,
    [Parameter(Mandatory)][string[]]$WorkspaceRuns,
    [Parameter(Mandatory)][string[]]$WheelRuns,
    [Parameter(Mandatory)][string]$MultiRepo,
    [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference='Stop'
Set-StrictMode -Version Latest
$release=& "$PSScriptRoot\verify-package.ps1" -Bundle $Bundle
. "$PSScriptRoot\release-baselines.ps1"
$prior=Get-SgPreviousImage $release.Version $PreviousExe
$ids=[ordered]@{Original=(Get-FileHash -LiteralPath $OriginalExe).Hash; PreviousRust=$prior.SHA256; Rust=$release.ExeSha256}
if (($ids.Values|Sort-Object -Unique).Count -ne 3) {throw 'Three distinct images required'}
$names=@{Original='原版';PreviousRust='v'+$prior.Version;Rust='v'+$release.Version}
$head='50d7101d461be04c6871f8fbe9a2ed53c7633689'
if (!(Get-Item -LiteralPath $OriginalExe).VersionInfo.ProductVersion.StartsWith("2026.26+$head")) { throw 'Wrong official reference build' }
function Read-BenchFile([string]$Dir,[string]$Name='results.json'){
    Get-Content -LiteralPath (Join-Path $Dir $Name) -Raw -Encoding utf8 |ConvertFrom-Json -AsHashtable -Depth 64
}
function Test-DifferentRuns([string[]]$Folders){
    $normalized=@(foreach($folder in $Folders){[IO.Path]::GetFullPath((Resolve-Path -LiteralPath $folder).Path)})
    if (($normalized|Sort-Object -Unique).Count -ne $Folders.Count -or $Folders.Count -lt 2) {throw 'Provide distinct sample directories'}
}
function Get-BenchMedian([double[]]$Values) {
    $v=@($Values|Sort-Object)
    if (!$v.Count -or $v[0] -lt 0 -or ![double]::IsFinite($v[-1])) {throw 'Missing or invalid measurements'}
    [math]::Round(($v[[int][math]::Floor(($v.Count-1)/2)] + $v[[int][math]::Floor($v.Count/2)])/2,3)
}
function Get-BenchQuantile([double[]]$Values,[double]$Percentile) {
    $v=@($Values|Sort-Object)
    if (!$v.Count -or $v[0] -lt 0 -or ![double]::IsFinite($v[-1])) {throw 'Invalid time distribution'}
    [math]::Round($v[[int][math]::Ceiling($v.Count*$Percentile)-1],3)
}
function New-BenchValue([string]$Name,[double[]]$Data,[double]$Quantile=0) {
    $value=if ($Quantile) {Get-BenchQuantile $Data $Quantile} else {Get-BenchMedian $Data}
    [ordered]@{Label=$Name;Value=$value;Samples=$Data.Count;Minimum=($Data|Measure-Object -Minimum).Minimum;Maximum=($Data|Measure-Object -Maximum).Maximum}
}
function Add-BenchItem([string]$Name,[string]$Unit,[string]$Note,[array]$Values) {
    if ($Values.Count -lt 2 -or @($Values.Samples|Sort-Object -Unique).Count -ne 1) {throw "Unbalanced samples for $Name"}
    $metrics.Add([ordered]@{Name=$Name;Unit=$Unit;Note=$Note;Values=$Values})
}
function Get-BenchId([string]$Dir){
    $id=Split-Path -Leaf ([IO.Path]::TrimEndingDirectorySeparator((Resolve-Path -LiteralPath $Dir).Path))
    if ($id -notmatch '^[a-fA-F0-9]{32}$') {throw 'Expected a private run ID'}
    $id
}
Test-DifferentRuns $LaunchRuns
Test-DifferentRuns $WorkspaceRuns
Test-DifferentRuns $WheelRuns
$metrics=[Collections.Generic.List[object]]::new()
$launchSignals=[Collections.Generic.List[object]]::new()
$startup=[Collections.Generic.List[object]]::new()
$sampleSize=0
foreach($dir in $LaunchRuns) {
    $r=Read-BenchFile $dir
    $m=$r.Metadata
    if ($m.Head -cne $head -or $m.TraceGit -or $m.Runs -ne 6 -or $r.Results.Count -ne 21 -or $m.SettleMs -ne 4000 -or
        @($r.Results|Where-Object Forced).Count -gt 0) {throw "Incomplete launch $dir"}
    if ($sampleSize -and $sampleSize -ne $m.Commits){throw 'Launch data size changed'}
    $sampleSize=$m.Commits
    $orders=@(foreach ($i in 1..6) {
        $round=@($r.Results|Where-Object Iteration -EQ $i)
        if ($round.Count -ne 3 -or ($round.App|Sort-Object -Unique).Count -ne 3) {throw 'Launch round is not balanced'}
        $round.App -join '>'
    })
    if (($orders|Sort-Object -Unique).Count -ne 6){throw 'Launch order does not cover all permutations'}
    foreach ($key in $ids.Keys){
        $exe=Join-Path (Join-Path $dir $key) $m.Apps[$key].File
        if ((Get-FileHash -LiteralPath $exe).Hash -cne $ids[$key] -or $m.Apps[$key].SHA256 -cne $ids[$key]){
            throw "Launch executable mismatch for $key"
        }
        if (@($r.Results|Where-Object {$_.App -ceq $key -and $_.Iteration -eq 0}).Count -ne 1){throw "Missing warm-up of $key"}
    }
    $rows=@($r.Results|Where-Object Iteration -GT 0)
    foreach($row in $rows){$startup.Add($row)}
    $launchSignals.Add([ordered]@{Id=Get-BenchId $dir;Medians=@($r.Medians|ForEach-Object {
        [ordered]@{App=$_.App;WindowMs=$_.WindowMs;WorkingMiB=$_.WorkingMiB;PrivateMiB=$_.PrivateMiB;Events=$_.Events}
    })})
}
$n=$LaunchRuns.Count*6
foreach($item in @(
    @('WindowMs','发现桌面窗口','ms'),@('RepoTitleMs','出现仓库标题','ms'),
    @('WorkingMiB','工作集','MiB'),@('PrivateMiB','进程私有内存','MiB'),
    @('history-preview','首批提交数据','ms'),@('history-complete','首屏历史查询完成','ms'),@('diff-ready','首份 Diff 数据','ms')
)){
    $event=$item[0].Contains('-')
    $values=@(foreach($key in $ids.Keys){
        if ($key -eq 'Original' -and $event){continue}
        $samples=@(foreach($row in $startup){
            if($row.App -cne $key){continue}
            $value=if ($event){$row.Events[$item[0]]}else{$row[$item[0]]}
            if ($null -eq $value) {throw "Missing $($item[0]) event from $key"}
            [double]$value
        })
        if($samples.Count -ne $n){throw 'Unexpected launch sample count'}
        New-BenchValue $names[$key] $samples
    })
    $note=if ($event){"每版 $n 次预热后启动的中位数。数据就绪与实际上屏时间不同。"}
        elseif ($item[2] -eq 'MiB'){"每版 $n 次预热后启动。每次稳定取样 5 次，再取各轮中位数。"}
        else{"每版 $n 次预热后启动。轮换三版顺序，记录窗口探针的中位时间。"}
    Add-BenchItem $item[1] $item[2] $note $values
}
$workspace=[Collections.Generic.List[object]]::new()
$lookup=@{PreviousRust='before';Rust='current'}
$catalog=@(foreach($dir in $WorkspaceRuns) {
    $a=Read-BenchFile $dir 'before\results.json'
    $b=Read-BenchFile $dir 'current\results.json'
    $ro=Read-BenchFile $dir 'readonly\results.json'
    if (!$ro.Passed -or $ro.Forced -or $ro.SHA256 -cne $ids.Rust -or $a.CurrentFirst -ne $b.CurrentFirst) {throw 'Workspace cross-check failed'}
    foreach ($key in $lookup.Keys) {
        $r=if($key -eq 'Rust'){$b}else{$a}
        if ($r.SHA256 -cne $ids[$key] -or !$r.Passed -or $r.ExitCode -ne 0 -or $r.Forced -or $r.Tabs -ne 128 -or $r.Entries -ne 4096 -or $r.Groups -ne 128 -or
            $r.Samples -ne 9 -or !$r.LayoutMs.Contains('TabSwitch') -or $r.LayoutMs.TabSwitch.Count -ne 24){
            throw "Bad workspace evidence $dir $key. Expected -Samples 9 -SwitchSamples 12"
        }
        if((Get-FileHash -LiteralPath (Join-Path $dir "$($lookup[$key])\revgrove.exe")).Hash -cne $ids[$key]){throw "Bad workspace image $key"}
    }
    $workspace.Add([ordered]@{Id=Get-BenchId $dir;CurrentFirst=$b.CurrentFirst;Before=$a.MedianMs;Current=$b.MedianMs;
        SessionWritesDuringSwitches=@($a.SessionChangesDuringSwitches,$b.SessionChangesDuringSwitches)})
    @{PreviousRust=$a;Rust=$b}
})
if (@($workspace.CurrentFirst|Sort-Object -Unique).Count -ne 2) {throw 'Run both workspace orders'}
if (@($workspace|Where-Object CurrentFirst).Count*2 -ne $WorkspaceRuns.Count) { throw 'Balance current-first and previous-first workspace runs' }
foreach($item in @(@('OpenFilter','筛选已打开仓库'),@('AllFilter','返回全部仓库'),@('Palette','打开快速切换'),@('TabSwitch','切换已载入标签'))){
    $vals=@(foreach ($key in 'PreviousRust','Rust'){
        $samples=@(foreach ($r in $catalog){$r[$key].LayoutMs[$item[0]]})
        if ($samples.Count -ne $WorkspaceRuns.Count*$(if ($item[0] -eq 'TabSwitch'){24}else{9})) { throw "Missing $($item[0]) samples" }
        New-BenchValue $names[$key] $samples
    })
    Add-BenchItem $item[1] 'ms' "128 标签、4,096 个条目。每版 $($vals[0].Samples) 次点击至布局可读的中位数。" $vals
}
$wheel=@{}
$wheelIds=[Collections.Generic.List[object]]::new()
foreach($dir in $WheelRuns){
    $r=Read-BenchFile $dir
    $m=$r.Measurement
    $key=if ($m.SHA256 -ceq $ids.Rust){'Rust'}elseif ($m.SHA256 -ceq $ids.PreviousRust){'PreviousRust'}else{throw 'Unrelated image in wheel test'}
    if ($m.Cycles -ne 6 -or $m.Steps -ne 64 -or $m.Notches -ne 3 -or $m.RequestedIntervalMs -ne 8 -or
        $r.VerifiedTravel.Count -ne 2 -or ($r.VerifiedTravel.ChangedBothWays -contains $false) -or $null -ne $m.FrameMetrics){throw "Not a production wheel test $dir"}
    if ((Get-FileHash -LiteralPath (Join-Path $dir 'revgrove.exe')).Hash -cne $ids[$key]) {throw "Wheel executable mismatch $dir"}
    $rows=@(Import-Csv -LiteralPath (Join-Path $dir 'measure\wheel.csv'))
    if ($rows.Count -ne 1536) {throw 'Wheel input count mismatch'}
    $layout=@{}
    foreach ($row in $rows) {
        if ($row.Cycle -notmatch '^[1-6]$' -or $row.View -cnotin 'history','patch' -or
            $row.Direction -notmatch '^-?1$' -or $row.Ms -notmatch '^\d+(\.\d+)?$') { throw "Invalid wheel reading $dir" }
        $group="$($row.Cycle) $($row.View) $($row.Direction)"
        $layout[$group]=1+[int]$layout[$group]
    }
    if ($layout.Count -ne 24 -or @($layout.Values|Where-Object {$_ -ne 64}).Count -or
        (($r.VerifiedTravel.View|Sort-Object) -join ',') -cne 'history,patch') { throw "Unbalanced wheel directions $dir" }
    if (!$wheel.ContainsKey($key)) {$wheel[$key]=[Collections.Generic.List[object]]::new()}
    foreach($row in $rows){$wheel[$key].Add($row)}
    $wheelIds.Add([ordered]@{Id=Get-BenchId $dir;App=$key;Rounds=$m.RoundTrips})
}
$tail=[Collections.Generic.List[object]]::new()
foreach($area in 'history','patch'){
    $label=if($area -eq 'history'){'提交图'}else{'Diff'}
    $values=@(foreach($key in 'PreviousRust','Rust'){
        $times=@($wheel[$key]|Where-Object View -CEQ $area|ForEach-Object {[double]$_.Ms})
        if($times.Count -ne $WheelRuns.Count*384){throw 'Wheel test is not balanced'}
        $tail.Add([ordered]@{View=$area;App=$key;Messages=$times.Count;P50=Get-BenchQuantile $times 0.5;
            P95=Get-BenchQuantile $times 0.95;P99=Get-BenchQuantile $times 0.99;Maximum=($times|Measure-Object -Maximum).Maximum;
            Over100=@($times|Where-Object {$_ -gt 100}).Count})
        New-BenchValue $names[$key] $times 0.95
    })
    Add-BenchItem "$label 滚轮消息 P95" 'ms' "每版 $($values[0].Samples) 条同步消息。单独验证列表双向移动，不代表 GPU 帧时间。" $values
}
$batch=& "$PSScriptRoot\verify-multi-repo.ps1" -Directory $MultiRepo
$summary=$batch.Summary
$values=@(foreach($mode in 'overview','cached'){
    $rows=@($summary|Where-Object {$_.phase -ceq 'external' -and $_.mode -ceq $mode})
    if ($rows.Count -ne 3) {throw 'Missing multi-repository round'}
    $name=if ($mode -eq 'cached'){'已知目录'}else{'重新发现'}
    New-BenchValue $name $rows.wall_ms
})
Add-BenchItem '30 个工作树状态查询' 'ms' '同一版 Git 查询库，4 线程，3 轮中位数。每轮 15 个工作树有外部修改。' $values
$summaryRecord=[ordered]@{
    Version=$release.Version
    PreviousVersion=$prior.Version
    ExeSha256=$ids.Rust
    Images=$ids
    ReferenceCommit=$head
    ReferenceCommits=$sampleSize
    Context="本机 Windows x64 隔离样本。启动比较使用相同的 $sampleSize 条本地提交，排除预热轮次。各图独立刻度，数值越低表示对应耗时或内存占用越少。机器负载、文件缓存和轮询会影响结果，不能推断其他设备的冷启动或服务器速度。"
    Metrics=$metrics.ToArray()
    Startup=$launchSignals.ToArray()
    Workspace=$workspace.ToArray()
    Wheel=$wheelIds.ToArray()
    WheelLatency=$tail.ToArray()
    Repositories=[ordered]@{Id=Get-BenchId $MultiRepo;SampleCount=$batch.SampleCount;FaultSlots=$batch.FaultSlots;RecoveryVerified=$batch.RecoveryVerified;Summary=$summary}
}
$file=[IO.Path]::GetFullPath($Output)
if ([IO.Path]::GetExtension($file) -cne '.json') {throw 'Output should be a .json record'}
[IO.File]::WriteAllText($file,($summaryRecord|ConvertTo-Json -Depth 20).Replace([string][char]13,'')+[char]10,[Text.UTF8Encoding]::new($false))
$summaryRecord
