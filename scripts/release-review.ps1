#Requires -Version 7.2
# Render the project report from verified local artifacts. No external resources,
# web server, or Git commands are needed to open the result.
[CmdletBinding(DefaultParameterSetName='Final')]
param(
    [Parameter(Mandatory,ParameterSetName='Final')][string]$Verification,
    [Parameter(Mandatory,ParameterSetName='Progress')][string]$WindowReport,
    [Parameter(ParameterSetName='Final')][string]$Performance,
    [Parameter(Mandatory)][string]$Output
)
Set-StrictMode -Version Latest
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot
function Read-SgRecord([string]$Path) {
    Get-Content -Raw -LiteralPath $Path -Encoding utf8 | ConvertFrom-Json -AsHashtable -Depth 80
}
function Format-SgText([object]$Value) {
    [Net.WebUtility]::HtmlEncode([string]$Value)
}
function Format-SgProse([string]$Text) {
    # Reports are portable single files. Preserve labels without dangling
    # relative Markdown links, and escape all source text before adding markup.
    $plain=[regex]::Replace($Text,'\[([^\[\]]+)\]\([a-z0-9-]+\.md\)','$1')
    [regex]::Replace((Format-SgText $plain),'\x60([^\x60]+)\x60','<code>$1</code>')
}
function Format-SgMetric([double]$Number) {
    if (![double]::IsFinite($Number) -or $Number -lt 0) {throw 'Invalid metric'}
    $Number.ToString('0.##',[Globalization.CultureInfo]::InvariantCulture)
}
function New-SgLine([string]$Title,[object]$Value) {
    "<dt>$(Format-SgText $Title)</dt><dd><code>$(Format-SgText $Value)</code></dd>"
}
function New-SgBar([double]$Value,[double]$Max,[string]$Style='') {
    $percent=Format-SgMetric $(if ($Max -gt 0){[Math]::Min($Value/$Max*100,100)}else{0})
    '<span aria-hidden="true" class="bar '+$Style+'"><i style="width:'+$percent+'%"></i></span>'
}


$final=$PSCmdlet.ParameterSetName -eq 'Final'
. "$PSScriptRoot\acceptance-proof.ps1"
$checks=@(& "$PSScriptRoot\window-matrix.ps1" -GitWithLfs enabled -PreviousExe enabled)
$known=[Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
if ($final) {
    $evidence=Read-SgRecord $Verification
    $execution=$evidence.Execution
    if (!$execution.Passed -or $execution.Completed -ne $checks.Count -or $execution.SHA256 -cne $evidence.Release.ExeSha256 -or
        $execution.ExecutionId -cnotmatch '^[a-f0-9]{32}$' -or $execution.ManifestSha256 -cnotmatch '^[A-F0-9]{64}$' -or
        $execution.Executed+$execution.Reused -ne $checks.Count -or $execution.Attempts -lt $checks.Count) {
        throw 'Unverified execution summary.'
    }
    $meta=$evidence.Release
    $version=$meta.Version
    $hash=$meta.ExeSha256
    $observed=@($evidence.Cases)
    # A presentation JSON on its own cannot vouch for a complete run.
    $folder=Join-Path $root ('.local\acceptance\'+$execution.ExecutionId)
    $receipt=Join-Path $folder 'report.json'
    $current=& "$PSScriptRoot\verify-acceptance.ps1" -ReportPath $receipt -ExpectedExeSha256 $hash -RequireFull
    foreach ($field in 'ManifestSha256','ReportSha256','Round','Executed','Reused','Retried','Invalidated','Attempts','FailedAttempts','InterruptedAttempts','Flaky') {
        if (($current.$field -join '|') -cne ($execution.$field -join '|')) {throw "Verification differs from the local execution ($field)."}
    }
    $sealed=Read-RgRecord $folder report (Get-RgKey $folder)
    if ((Get-FileHash -LiteralPath $receipt).Hash -cne $execution.ReportSha256) {throw 'Execution changed during rendering.'}
    for ($i=0;$i -lt $observed.Count;$i++) {
        foreach ($field in 'Name','Group','ExitCode','Seconds','Disposition','Attempts','Flaky','LogSHA256') {
            if ($observed[$i].$field -cne $sealed.Results[$i].$field) {throw "Presentation differs from verified case $i."}
        }
    }
    if (!$meta.Passed -or !$meta.ExpandedChecked -or !$evidence.IndependentZipMatches -or !$evidence.BaselineUnchanged -or
        $evidence.IsolatedRehearsal -cne 'AutomatedChecksPassed' -or $evidence.WindowsScenarios -ne $checks.Count -or
        $evidence.Utf8Logs -ne $checks.Count -or $evidence.WindowLogsChecked -ne $checks.Count -or
        $evidence.WindowScriptsChecked -lt 1 -or $evidence.RustTestsPerBuild -le 0 -or
        $observed.Count -ne $checks.Count -or $meta.ZipSha256 -notmatch '^[A-F0-9]{64}$') {throw 'Incomplete release verification'}
} else {
    $receipt=(Resolve-Path -LiteralPath $WindowReport).ProviderPath
    $folder=Split-Path $receipt
    $id=Split-Path $folder -Leaf
    if ($receipt -ine (Join-Path $root ".local\acceptance\$id\report.json")) {throw 'Use the original run directory.'}
    $before=(Get-FileHash -LiteralPath $receipt).Hash
    $progress=Read-RgRecord $folder report (Get-RgKey $folder)
    $status=& "$PSScriptRoot\windows-acceptance.ps1" -Mode Status -RunId $id
    if ($status.ExecutionId -cne $id -or $before -cne (Get-FileHash -LiteralPath $receipt).Hash) {
        throw 'The execution changed. Refresh the progress view.'
    }
    $version=$progress.Version
    $hash=$progress.SHA256
    $observed=@($progress.Results)
    if ($progress.Completed -ne $observed.Count -or $progress.Requested -gt $checks.Count -or
        $progress.Requested -lt $observed.Count) {throw 'Unexpected progress record'}
    $execution=$progress
}
if ($version -notmatch '^\d+\.\d+\.\d+$' -or $hash -notmatch '^[A-F0-9]{64}$') {throw 'Invalid version or executable hash'}
foreach ($item in $observed) {
    if ($item.Name -cnotin $checks.Label -or !$known.TryAdd($item.Name,$item)) {throw "Unknown or duplicate scenario $($item.Name)"}
}
$passed=@($observed|Where-Object ExitCode -EQ 0).Count
$failed=$observed.Count-$passed
if ($final -and $passed -ne $checks.Count) {throw 'Cannot publish incomplete or failed results'}
$mapping=Read-SgRecord "$PSScriptRoot\sourcegit-scope.json"
$related=[Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
foreach($entry in $mapping) {
    if ($entry.id -cnotmatch '^[DWHFORX]\d{2}$') {throw 'Invalid coverage identifier'}
    foreach ($scenario in $entry.checks) {
        if (!$related.ContainsKey($scenario)) {$related[$scenario]=[Collections.Generic.List[string]]::new()}
        $related[$scenario].Add('<a href="#area-'+$entry.id+'">'+$entry.id+' '+(Format-SgText $entry.domain)+'</a>')
    }
}
$summary=[Text.StringBuilder]::new()
$details=[Text.StringBuilder]::new()
$names=[ordered]@{Desktop='桌面';Workspace='仓库与工作树';History='历史与提交图';Diff='差异与冲突';Operations='本地操作';Remote='协作与传输'}
foreach ($category in $names.Keys) {
    $cases=@($checks|Where-Object Group -CEQ $category)
    $n=0
    $failures=0
    $rows=[Text.StringBuilder]::new()
    foreach ($case in $cases) {
        $name=Format-SgText $case.Label
        $time='—'
        if (!$known.ContainsKey($case.Label)) {
            $state='<span class="muted">待验证</span>'
        }else{
            $r=$known[$case.Label]
            if ($r.Group -cne $category) {throw "Wrong group for $name"}
            $time=(Format-SgMetric $r.Seconds)+' 秒'
            if ($r.ExitCode -eq 0) {
                $n++
                $state='<span class="good">通过</span>'
            }else{
                $failures++
                $state='<span class="fail">失败</span>'
            }
        }
        if ($case.Label -cnotmatch '^[a-zA-Z0-9_-]+$' -or !$related.ContainsKey($case.Label)) {throw "Missing function mapping for $name"}
        $links=$related[$case.Label] -join ''
        $detail=''
        if ($known.ContainsKey($case.Label)) {
            $disposition=switch ($r.Disposition) {'New' {'新执行'} 'Reused' {'同轮复用'} 'Retried' {'重新执行'} default {throw 'Unknown scenario disposition.'}}
            $flag=if($r.Flaky){if($final){' · 偶发，已复核'}else{' · 曾失败，需核对复验'}}else{''}
            $detail='<div class="note">'+$disposition+' · '+[int]$r.Attempts+' 次尝试'+$flag+'</div>'
        }
        [void]$rows.Append('<div class="case" id="case-'+$name+'"><div><code>'+$name+'</code>'+$detail+'<div class="areas">'+$links+'</div></div>'+$state+'<span>'+$time+'</span></div>')
    }
    $label=$names[$category]
    $fraction="$n / $($cases.Count)"
    $extra=if ($failures) {"，$failures 项失败"}else{''}
    [void]$summary.Append('<a class="group" href="#'+$category+'">'+$label+'<b>'+$fraction+'</b>'+(New-SgBar $n $cases.Count)+'</a>')
    [void]$details.Append('<details id="'+$category+'"><summary>'+$label+'<small>'+$fraction+' 通过'+$extra+'</small></summary>'+$rows.ToString()+'</details>')
}

$map=[Collections.Generic.Dictionary[string,object]]::new([StringComparer]::Ordinal)
foreach ($entry in $mapping) {
    if (!$map.TryAdd($entry.id,$entry)) {throw 'Duplicate scope'}
}
$features=[Text.StringBuilder]::new()
$domains=[ordered]@{D='桌面与原生窗口';W='多仓库和关联工作树';H='历史与版本';F='Diff 与冲突';O='本地操作与恢复';R='协作与远程';X='扩展和基础组件'}
$lines=Get-Content -LiteralPath "$root\docs\parity-$version.md" -Encoding utf8
$ids=[Collections.Generic.HashSet[string]]::new()
foreach ($prefix in $domains.Keys) {
    $section=[Text.StringBuilder]::new()
    $num=0
    foreach ($line in $lines) {
        if ($line -notmatch '^\| ([DWHFORX]\d{2}) \[(.+?)\]\([^)]+\)<br>([^|]+) \| ([^|]+) \| ([^|]+) \|') {continue}
        $id=$Matches[1]
        if (!$id.StartsWith($prefix)) {continue}
        if (!$ids.Add($id) -or !$map.ContainsKey($id) -or $Matches[2] -cne $map[$id].domain) {throw "Unmapped feature $id"}
        $num++
        $title=Format-SgText $Matches[2]
        $original=Format-SgText $Matches[3]
        $behavior=Format-SgProse $Matches[4]
        $limits=Format-SgProse $Matches[5]
        $paths=($map[$id].rust.Split(' ')|ForEach-Object {Format-SgText $_}) -join ' · '
        $linked=@($map[$id].checks)
        $tests=if (!$linked.Count) {'<small>没有对应桌面用例</small>'}else{
            ($linked|ForEach-Object {
                if ($_ -cnotin $checks.Label) {throw "Unregistered scenario $_"}
                $mark=if (!$known.ContainsKey($_)) {'待验'}elseif ($known[$_].ExitCode -eq 0){'✓'}else{'失败'}
                '<a href="#case-'+(Format-SgText $_)+'"><code>'+ $mark +' '+(Format-SgText $_)+'</code></a>'
            }) -join ''
        }
        [void]$section.Append('<article class="feature" id="area-'+$id+'"><div><b>'+$id+'</b><h3>'+$title+'</h3><div class="note">'+$original+'</div></div>'+
           '<div><small>本版行为</small><p>'+$behavior+'</p></div><div class="limit"><small>差异与边界</small><p>'+$limits+'</p></div>'+
           '<div class="links"><div class="note">'+$paths+'</div><div class="tests">'+$tests+'</div></div></article>')
    }
    [void]$features.Append('<details><summary>'+$domains[$prefix]+'<small>'+$num+' 项</small></summary>'+$section.ToString()+'</details>')
}
if ($ids.Count -ne $mapping.Count -or $ids.Count -ne 45) {throw "Expected 45 feature areas, found $($ids.Count)"}

$build=[Text.StringBuilder]::new()
[void]$build.Append('<dl>'+(New-SgLine 'EXE SHA-256' $hash))
[void]$build.Append((New-SgLine '矩阵执行 ID' $execution.ExecutionId)+
    (New-SgLine '运行清单 SHA-256' $execution.ManifestSha256)+
    (New-SgLine '执行轮次' ("第 {0} 轮 · 本轮执行 {1} · 复用 {2} · 失效 {3} · 重跑 {4}" -f
        $execution.Round,$execution.Executed,$execution.Reused,$execution.Invalidated,$execution.Retried)))
if ($final) {
    [void]$build.Append((New-SgLine '历史处置' ("此前失败 {0} 次 · 中断 {1} 次 · 偶发后复核通过 {2} 项" -f
        $execution.FailedAttempts,$execution.InterruptedAttempts,$execution.Flaky.Count)))
} else {
    [void]$build.Append((New-SgLine '本次选测' ("已结束 {0} / {1} · 仍待复核 {2} · 中断记录 {3}" -f
        $progress.Completed,$progress.Requested,$status.NeedsReview.Count,@($progress.Attempts|Where-Object Status -eq 'Interrupted').Count)))
}
if ($final) {
    [void]$build.Append((New-SgLine 'ZIP SHA-256' $meta.ZipSha256)+(New-SgLine 'Cargo.lock' $meta.CargoLockSha256)+
        (New-SgLine '编译器' $evidence.Tools.Compiler)+(New-SgLine 'Git' $evidence.Tools.Git)+
        (New-SgLine '桌面依赖' "GPUI $($meta.GPUI) · LLVM $($evidence.Tools.LLVM) · SDK $($evidence.Tools.SDK)")+
        (New-SgLine '构建验证' "$($evidence.BuildInputsChecked) 份输入 · 每次 $($evidence.RustTestsPerBuild) 项测试通过 · 归档重建 ZIP 一致")+
        (New-SgLine '窗口验收' "$($evidence.WindowScriptsChecked) 份脚本与探针 · $($evidence.WindowLogsChecked) 份日志摘要已核对")+
        (New-SgLine '便携包' "$($meta.Members) 项 · $($meta.Packages) 个依赖 · $($meta.Notices) 份说明"))
}
if ($final -and $evidence.Contains('Standalone') -and $null -ne $evidence.Standalone) {
    if ($evidence.Standalone.ExeSha256 -cne $hash -or !$evidence.Standalone.PrivateTools -or
        $evidence.Standalone.RustTests -ne $evidence.RustTestsPerBuild) {throw 'Standalone build does not match the release'}
    [void]$build.Append((New-SgLine '新工具目录' "$($evidence.Standalone.InputsChecked) 份输入已核对，独立离线初始化、构建和测试通过"))
}
if ($final -and [version]$version -ge [version]'0.4.1') {
    . "$PSScriptRoot\release-baselines.ps1"
    $predecessor=Get-SgPreviousVersion $version
    $migration=$evidence.Compatibility.Migration
    $adjacent=$evidence.Compatibility.Adjacent
    $explorer=$evidence.Explorer
    if ($explorer.SHA256 -cne $hash -or $explorer.ReportSha256 -cnotmatch '^[A-F0-9]{64}$' -or
        $explorer.Targets -ne 14 -or $explorer.Files -ne 4 -or $explorer.Denied -ne 3 -or
        $explorer.Closed -lt 0 -or $explorer.Preserved -lt 0 -or
        ($explorer.Closed + $explorer.Preserved) -ne $explorer.Targets) {
        throw 'Missing or inconsistent Windows Explorer observations'
    }
    [void]$build.Append((New-SgLine 'Windows 资源管理器' "10 次目录打开、4 次文件选中、3 次拒绝 · 已关闭 $($explorer.Closed) 扇测试窗口，保留 $($explorer.Preserved) 扇")+
        (New-SgLine '资源管理器报告 SHA-256' $explorer.ReportSha256))
    if ($migration.Version -cne '0.3.0' -or $migration.SHA256 -cne (Get-SgReleaseDigest '0.3.0') -or
        $adjacent.Version -cne $predecessor -or $adjacent.SHA256 -cne (Get-SgReleaseDigest $predecessor) -or
        $adjacent.Current -cne $hash -or $adjacent.Windows -ne 3 -or
        $adjacent.ReportSha256 -cnotmatch '^[A-F0-9]{64}$') {throw 'Missing or inconsistent profile upgrades'}
    [void]$build.Append((New-SgLine '旧会话迁移' "v0.3.0 · 矩阵内两项 · $($migration.SHA256)")+
        (New-SgLine '相邻版本升级' "v$predecessor → v$version · 单独复核三次开窗 · $($adjacent.SHA256)")+
        (New-SgLine '相邻升级报告 SHA-256' $adjacent.ReportSha256))
}
if ($final -and $evidence.Contains('Arke') -and $null -ne $evidence.Arke) {
    $arke=$evidence.Arke
    if ($arke.SHA256 -cne $hash -or $arke.ArkeSHA256 -cnotmatch '^[A-F0-9]{64}$' -or
        $arke.ReportSha256 -cnotmatch '^[A-F0-9]{64}$' -or $arke.Inputs -ne $evidence.WindowScriptsChecked -or
        $arke.ArkeVersion -cne '0.15.2' -or $arke.Targets -ne 4 -or $arke.Folders -ne 2 -or
        $arke.Files -ne 2 -or $arke.Restored -ne 4) {throw 'Inconsistent Arke observations'}
    [void]$build.Append((New-SgLine '文件管理器接管' "Arke $($arke.ArkeVersion) · 2 次目录打开、2 次文件选中，4 次均已恢复原标签和选区")+
        (New-SgLine 'Arke 报告 SHA-256' $arke.ReportSha256))
}
[void]$build.Append('</dl>')
$metrics=''
$perfNav=''
if ($Performance) {
    $data=Read-SgRecord $Performance
    if ($data.ExeSha256 -cne $hash -or $data.Version -cne $version) {throw 'Performance data belongs to another executable'}
    if ([version]$version -ge [version]'0.4.1' -and ($data.PreviousVersion -cne $predecessor -or
        $data.Images.PreviousRust -cne $adjacent.SHA256 -or $data.Images.Rust -cne $hash)) {
        throw 'Performance comparison used a different previous release'
    }
    $perfNav='<a href="#perf">性能对照</a>'
    $charts=[Text.StringBuilder]::new()
    foreach ($m in $data.Metrics) {
        $values=@($m.Values)
        if ($values.Count -lt 2) {throw 'Missing performance series'}
        $max=($values|Measure-Object Value -Maximum).Maximum
        [void]$charts.Append('<article class="metric-group"><h3>'+(Format-SgText $m.Name)+'</h3>')
        foreach ($s in $values) {
            [void]$charts.Append('<div class="sample"><em>'+(Format-SgText $s.Label)+'</em>'+(New-SgBar $s.Value $max 'metric')+
                '<strong>'+(Format-SgMetric $s.Value)+' '+(Format-SgText $m.Unit)+'</strong></div>')
        }
        [void]$charts.Append('<small>'+(Format-SgText $m.Note)+'</small></article>')
    }
    $metrics='<section id="perf"><h2>同机性能对照</h2><div class="metrics">'+$charts.ToString()+'</div><p class="note">'+(Format-SgText $data.Context)+'</p></section>'
}
if ($final -and $evidence.Contains('Checkout') -and $evidence.Checkout.Count) {
    $perfNav+='<a href="#checkout">分支切换</a>'
    $scenarios=[ordered]@{Identical='同一文件树';Small='3 个文件';Bulk='192 个文件';Deep='多级共享目录';CRLF='64 个 CRLF 文件';Large='8 MiB 文件';Untracked='1,200 个未跟踪文件';Dirty='保留无关修改'}
    $programs=[ordered]@{Original='原版';Previous="v$predecessor";Rust="v$version";Git='Git CLI'}
    $media=@{Local='本地磁盘';RemoteUNC='跨机 SMB';LoopbackUNC='本机 SMB 回环';MappedNetwork='网络映射驱动器'}
    $panel=[Text.StringBuilder]::new()
    [void]$panel.Append('<section id="checkout"><h2>实际切换本地分支</h2><p>在独立工作树中交替检出 A 和 B。图中为首次之后各轮的中位数，单位为毫秒，越短越好。窗口从首次点击计至刷新就绪，扣除确认前的等待。Git CLI 计至进程退出。</p>')
    foreach ($run in $evidence.Checkout) {
        if ($run.Images.Rust -cne $hash -or $run.Images.Previous -cne $adjacent.SHA256 -or
            $run.RoundsSha256 -cnotmatch '^[A-F0-9]{64}$' -or $run.DelayPerGitMs -ne 0 -or
            $run.Verified -lt 200 -or !$media.Contains($run.Transport) -or $run.Summary.Count -ne 40) {throw 'Invalid checkout summary.'}
        [void]$panel.Append('<h3>'+$media[$run.Transport]+' · '+[int]$run.Verified+' 次实测</h3><div class="metrics">')
        foreach ($id in $scenarios.Keys) {
            $points=@($run.Summary|Where-Object Scenario -ceq $id)
            $maximum=($points|ForEach-Object {$_.Repeat.ActiveMs.Median}|Measure-Object -Maximum).Maximum
            if ($points.Count -ne 4 -or $maximum -le 0) {throw 'Missing checkout comparisons.'}
            [void]$panel.Append('<article class="checkout-case"><h4>'+$scenarios[$id]+'</h4>')
            foreach ($client in $programs.Keys) {
                $point=@($points|Where-Object Program -ceq $client)
                if ($point.Count -ne 1 -or $point[0].Result -cne 'Success') {throw 'Inconsistent checkout client results.'}
                $metric=$point[0].Repeat.ActiveMs
                if ($metric.N -lt 5 -or $metric.Median -le 0 -or $metric.P95 -lt $metric.Median) {throw 'Too few repeated transitions.'}
                [void]$panel.Append('<div class="sample"><em>'+$programs[$client]+'</em>'+(New-SgBar $metric.Median $maximum $(if ($client -eq 'Rust') {''} else {'metric'}))+
                    '<strong>'+(Format-SgMetric $metric.Median)+'</strong></div>')
                if ($client -eq 'Rust') {$rustStats=$metric}
            }
            [void]$panel.Append('<small>本版重复 '+[int]$rustStats.N+' 次，P95 为 '+(Format-SgMetric $rustStats.P95)+' ms</small></article>')
        }
        [void]$panel.Append('</div><p class="note">另有覆盖冲突和其他工作树占用两组保护检查。四种客户端均保留了原检出的分支、索引和工作区内容。</p>')
    }
    [void]$panel.Append('</section>')
    $metrics+=$panel.ToString()
}
if ($final -and $evidence.Contains('ReferenceHistory') -and $null -ne $evidence.ReferenceHistory) {
    $ref=$evidence.ReferenceHistory
    if ($ref.ExeSha256 -cne $hash -or $ref.Commit -cne '50d7101d461be04c6871f8fbe9a2ed53c7633689' -or
        $ref.Runs.Count -ne 2 -or $ref.Runs[0] -ceq $ref.Runs[1] -or $ref.LogSha256 -cnotmatch '^[0-9A-F]{64}$' -or
        $ref.Graphs.Count -ne 3 -or $ref.Diff.commits -lt 1) {throw 'Missing or mismatched history replays'}
    $metrics+='<section id="reference"><h2>用原版仓库核对提交图和 Diff</h2>'+
        '<p>两次独立克隆固定在 v2026.26。主构建和归档构建分别回放相同的历史，核对提交顺序、每条父子连线、页边界和祖先高亮。</p><dl>'
    foreach ($item in $ref.Graphs) {
        $label=if ($item.FirstParent){'只看首父'}elseif($item.Order -ceq 'Topo'){'拓扑顺序'}else{'日期顺序'}
        $metrics+=New-SgLine $label "$($item.commits) 条提交 · $($item.merges) 个合并点 · $($item.edges) 条连线 · $($item.pages) 页"
    }
    $r=$ref.Diff
    $metrics+=(New-SgLine '抽样补丁' "$($r.commits) 个提交 · $($r.files) 项文件变化 · $($r.hunks) 个补丁块")+
        (New-SgLine '逐行映射' "单栏 $($r.unified) 行 · 双栏 $($r.split) 行 · $($r.selected) 份单独选取的文件差异")+
        '</dl><p class="note">两种顺序使用同一批提交。抽样复核包含根提交、合并、删除、重命名和二进制文件。原始字节和行数与 Git 输出比对。这里没有测量整机耗时。</p>'
    if ($ref.Contains('FullDiff')){
        $full=$ref.FullDiff
        if ($full.Records -ne 18498 -or $full.LogSha256 -cnotmatch '^[0-9A-F]{64}$' -or
            $full.ReportSha256.Count -ne 2 -or ($full.Profiles.Profile -join '/') -cne 'u3/u0/u5-cr'){
            throw 'Incomplete full Diff replays'
        }
        $metrics+='<h3>全历史 Diff</h3><p>每种设置都遍历同一批 6,166 条提交。每个合并点比较第一父提交。两套构建的逐提交日志一致。</p><dl>'
        foreach($entry in $full.Profiles){
            if ($entry.Commits -ne 6166 -or $entry.Merges -ne 356 -or $entry.unchanged_binary -ne 130 -or
                $entry.binary -ne $entry.unchanged_binary+$entry.binary_markers){throw 'Incomplete Diff profile'}
            $label=switch($entry.Profile){
                'u3' {'3 行上下文'}
                'u0' {'0 行上下文'}
                'u5-cr' {'5 行，忽略行尾 CR'}
            }
            $metrics+=New-SgLine $label "$($entry.nonempty) 份非空补丁 · $($entry.files) 项文件变化 · $($entry.hunks) 个补丁块"
        }
        $metrics+='</dl><p class="note">每档分别核对 Git 的原始字节、统计、行号和单双栏映射。设置会影响补丁块边界，忽略行尾 CR 还可能让整个提交显示为空。</p>'
    }
    $metrics+='</section>'
    $perfNav+='<a href="#reference">真实仓库</a>'
}
if ($final -and $evidence.Contains('Session') -and $null -ne $evidence.Session) {
    $session=$evidence.Session
    if ($session.SHA256 -cne $hash -or $session.Forced -or $session.Transitions -ne $session.Rounds*12 -or
        $session.Rounds -ne $session.Samples.Count -or $session.Evictions -lt 1 -or $session.Resumes -lt 1) {
        throw 'Session results do not match the release program'
    }
    $memory=$session.Samples|Measure-Object PrivateMiB -Minimum -Maximum
    $handles=$session.Samples|Measure-Object Handles -Minimum -Maximum
    $seconds=Format-SgMetric $session.Samples[-1].ElapsedSeconds
    $metrics+='<section id="session"><h2>连续切换仓库与工作树</h2><p>'+
        (Format-SgText "$($session.Repositories) 个主工作树和 $($session.Linked) 个关联工作树共切换 $($session.Transitions) 次。每一轮都在目标目录新建独有文件、查找并查看差异。会话结束后核对了标签次序、分支、提交与索引。")+
        '</p><dl>'+(New-SgLine '会话' "$($session.Rounds) 轮 · $seconds 秒 · $($session.Clicks) 次点击")+
        (New-SgLine '缓存' "保留 $($session.RetainedTabs) 个标签 · $($session.Evictions) 次淘汰 · $($session.Resumes) 次恢复")+
        (New-SgLine '私有内存' "$(Format-SgMetric $memory.Minimum)–$(Format-SgMetric $memory.Maximum) MiB")+
        (New-SgLine '进程句柄' "$($handles.Minimum)–$($handles.Maximum)")+
        '</dl><p class="note">每轮结束时采样一次。范围不包含启动采样，无法反映轮次之间的峰值。这里检查长时间使用的正确性，点击和查找含等待步骤，不能据此推算交互延迟。</p></section>'
    $perfNav+='<a href="#session">持续切换</a>'
}
$badge=if ($final){'<span class="good status">本地验收通过</span>'}elseif ($failed){'<span class="fail status">存在失败</span>'}else{'<span class="wait status">仅显示阶段进度</span>'}
$template=Get-Content "$PSScriptRoot\release-review.html" -Raw -Encoding utf8
$tokens=@{VERSION=$version;STATE=$badge;TOTALS="$passed / $($checks.Count) 通过";GROUPS=$summary.ToString();CASES=$details.ToString();MAPPING=$features.ToString();BUILD=$build.ToString();PERF=$metrics;PERFNAV=$perfNav}
$html=[regex]::Replace($template,'@@([A-Z]+)@@',{param($m) $tokens[$m.Groups[1].Value]})
if ($html -match '@@|<script|<iframe|<img' -or $html.Length -gt 800000) {throw 'Invalid offline report'}
$destination=[IO.Path]::GetFullPath($Output)
if ([IO.Path]::GetExtension($destination) -cne '.html' -or $destination -eq "$PSScriptRoot\release-review.html") {throw 'Use a distinct .html output path'}
[IO.File]::WriteAllText($destination,$html,[Text.UTF8Encoding]::new($false))
[pscustomobject]@{Report=$destination;Final=$final;Passed=$passed;Failed=$failed;Areas=$ids.Count;SHA256=(Get-FileHash $destination).Hash}
