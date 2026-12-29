#Requires -Version 7.2
[CmdletBinding()]
param(
    [string]$RustExe=(Join-Path $PSScriptRoot '..\target\release\revgrove.exe'),
    [ValidateRange(15,180)][int]$TimeoutSeconds=50,
    [switch]$ReadOnly
)
. "$PSScriptRoot\checkout-probe.ps1" -Suite tab-order -RustExe $RustExe -TimeoutSeconds $TimeoutSeconds
$profile=Join-Path $run 'data\session.json'
$report.ReadOnly=[bool]$ReadOnly
$phase='order'
$paths=@($linked,(Join-Path $sample '固定 乙'),$repo,(Join-Path $sample '评审 副本'))
$names=@('固定甲','固定乙','主仓库','评审树')
$draft='只留在主仓库中的中文草稿'

function Start-OrderWindow([int]$Selected,[bool]$Temporary) {
    $start=New-CheckoutProcess $exe
    $start.Environment['REVGROVE_DATA_DIR']="$run\data"
    $start.Environment['REVGROVE_UI_LAYOUT']=$layout
    $start.Environment['REVGROVE_TIMINGS']=$events
    $probe.Start($start,'',$Temporary)
    Wait-CheckoutCondition "启动后选中第 $($Selected+1) 个标签，主仓库" {
        (Get-CheckoutCount 'history-complete') -ge 1 -and $probe.Title -and $probe.Title.StartsWith($names[2]) -and
            (Get-CheckoutRegion "tab-current-$Selected") -and (Get-CheckoutRegion 'commit-0') -and
            [bool](Get-CheckoutRegion 'window-mode') -eq $Temporary
    }
    $probe.Resize([int](1420*$probe.PixelScale()),[int](900*$probe.PixelScale()))
    Wait-CheckoutCondition '四个标签均已绘制' {
        $f=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $f['tab-0'] -and $f['tab-3'] -and @($f.Keys -cmatch '^tab-instance-\d+$').Count -eq 4
    }
}

# Probe keys identify only the painted tab instances within this process.
# Check the live strip even in a read-only window with no session writer.
function Wait-Order([int[]]$Order,[int]$Selected) {
    Wait-CheckoutCondition "标签顺序 $Order，活动位置 $Selected" {
        $f=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        if ($f['tab-pin'] -or $f['dismiss-palette'] -or $f['catalog-search'] -or $f['problem'] -or
            !$f["tab-current-$Selected"] -or !$probe.Title.StartsWith($names[$Order[$Selected]]) -or
            @($f.Keys -cmatch '^tab-current-\d+$').Count -ne 1) {return $false}
        foreach ($slot in 0..3) {
            $tab=$f["tab-$slot"]
            if (!$tab -or ($tab -join ',') -cne ($f[$instances[$Order[$slot]]] -join ',')) {return $false}
        }
        return $true
    }
    if ($ReadOnly) {
        Test-CheckoutValue (Get-FileHash -LiteralPath $profile).Hash $before '只读窗口未改写会话'
    } else {
        Wait-CheckoutCondition '顺序、选中项和固定成员已保存' {
            $space=([RevGroveProbe]::ReadShared($profile)|ConvertFrom-Json -AsHashtable).library.spaces[0]
            $fixed=@($space.fixed|ForEach-Object {[IO.Path]::GetFullPath($_)}|Sort-Object)
            $tabs=@($space.tabs|ForEach-Object {[IO.Path]::GetFullPath($_)})
            $space.selected -eq $Selected -and ($tabs -join '|') -ceq ($paths[$Order] -join '|') -and
                ($fixed -join '|') -ceq (($paths[0,1]|Sort-Object) -join '|')
        }
    }
}

function Invoke-OrderMenu([int]$Slot,[string]$Direction) {
    $blocked=if ($Direction -eq 'left') {'right'} else {'left'}
    Invoke-CheckoutClick "tab-$Slot" -Secondary
    Wait-CheckoutCondition "标签 $Slot 只能向 $Direction 移动，固定区不可关闭" {
        $f=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $f['tab-pin'] -and $f["tab-move-$Direction"] -and $f["tab-move-$blocked-unavailable"] -and
            !$f["tab-move-$blocked"] -and $f.Contains('tab-close') -eq ($Slot -ge 2)
    }
    Invoke-CheckoutClick "tab-move-$Direction"
}

function Invoke-OrderCommand([string]$Name,[switch]$Hidden) {
    Invoke-CheckoutClick 'palette'
    Send-CheckoutFieldText 'palette-input' 'dismiss-palette' ">$Name"
    Wait-CheckoutCondition "命令 $Name 可用=$(!$Hidden)" {
        $f=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
        $f["palette-query-$Name"] -and !$f['palette-row-1'] -and $f.Contains('palette-row-0') -eq (!$Hidden)
    }
    $loaded=Get-CheckoutCount 'history-complete'
    if ($Hidden) {$probe.Key(27)} else {$probe.Key(13)}
    Wait-CheckoutCondition '已关闭命令面板' {!(Get-CheckoutRegion 'dismiss-palette')}
    if ($Name -eq 'RecentTab') {
        Wait-CheckoutCondition '按访问顺序恢复淘汰的标签' {(Get-CheckoutCount 'history-complete') -gt $loaded}
    }
}

function Open-OrderDraft {
    Invoke-CheckoutClick 'local'
    Invoke-CheckoutClick '已暂存'
    Wait-CheckoutCondition '主仓库暂存项可见' {(Get-CheckoutRegion '取消暂存文件')}
    Invoke-CheckoutClick '提交已暂存的修改'
    Wait-CheckoutCondition '主仓库草稿编辑器可见' {(Get-CheckoutRegion 'commit-message') -and (Get-CheckoutRegion 'commit-copy')}
}

try {
    $null=Invoke-CheckoutGit @('init','--quiet','--template=','-b','main')
    $null=Invoke-CheckoutGit @('config','user.name','Tab order')
    $null=Invoke-CheckoutGit @('config','user.email','tabs@example.invalid')
    [IO.File]::WriteAllText("$repo\seed.txt",'base')
    $null=Invoke-CheckoutGit @('add','seed.txt')
    $null=Invoke-CheckoutGit @('commit','-q','-m','seed')
    $head=Invoke-CheckoutGit @('rev-parse','HEAD')
    foreach ($i in 0,1,3) {
        $null=Invoke-CheckoutGit @('worktree','add','-q','-b',"tree-$i",'--',$paths[$i],'HEAD')
    }
    [IO.File]::WriteAllText("$repo\seed.txt",'staged')
    $null=Invoke-CheckoutGit @('add','seed.txt')
    $items=foreach ($i in 0..3) {@{path=$paths[$i];alias=$names[$i];verified_root=$true}}
    $space=@{name='标签顺序';repos=$items;tabs=$paths;fixed=$paths[0,1];selected=2}
    @{schema=2;warm_tabs=1;choices=@{classic_keys=[bool]$ReadOnly};library=@{current=0;spaces=@($space)}} |
        ConvertTo-Json -Depth 8|Set-Content -LiteralPath $profile -Encoding utf8NoBOM
    $before=(Get-FileHash -LiteralPath $profile).Hash
    Start-OrderWindow 2 ([bool]$ReadOnly)
    $frame=[RevGroveProbe]::ReadShared($layout)|ConvertFrom-Json -AsHashtable
    $instances=@($frame.Keys -cmatch '^tab-instance-\d+$' |Sort-Object {$frame[$_][0]})
    Wait-Order @(0,1,2,3) 2
    if (!$ReadOnly) {
        Open-OrderDraft
        Send-CheckoutFieldText 'commit-message' 'run-action' $draft
        Invoke-CheckoutStep 'commit-copy' 'commit-copy-ready'
        Invoke-CheckoutClick 'commit-copy-save'
        Invoke-CheckoutStep 'commit-copy-confirm' 'commit-copy-changed'
        Wait-CheckoutCondition '仅在隔离配置中保存草稿对照副本' {(Get-CheckoutRegion 'commit-copy-finished')}
        Invoke-CheckoutClick 'commit-copy-back'
        Invoke-CheckoutClick 'cancel-action'
    }
    Invoke-CheckoutStep 'tab-3' 'history-complete'
    Wait-Order @(0,1,2,3) 3
    Invoke-CheckoutStep 'tab-2' 'history-complete'
    Wait-Order @(0,1,2,3) 2
    $counts=@{}
    foreach ($key in 'repository-open','history-complete','tab-evicted','tab-resumed') {$counts[$key]=Get-CheckoutCount $key}
    if ($counts['tab-evicted'] -lt 2) {throw '未覆盖缓存淘汰'}
    Invoke-OrderMenu 2 right
    Wait-Order @(0,1,3,2) 3
    Invoke-OrderCommand MoveTabRight
    Wait-Order @(0,1,3,2) 3
    Invoke-OrderCommand MoveTabLeft
    Wait-Order @(0,1,2,3) 2
    Invoke-OrderCommand MoveTabRight
    Wait-Order @(0,1,3,2) 3
    Invoke-OrderCommand MoveTabLeft
    Wait-Order @(0,1,2,3) 2
    Invoke-OrderMenu 3 left
    Wait-Order @(0,1,3,2) 3
    Invoke-OrderMenu 1 left
    Wait-Order @(1,0,3,2) 3
    foreach ($key in $counts.Keys) {
        Test-CheckoutValue (Get-CheckoutCount $key) $counts[$key] "移动不触发 $key"
    }
    Invoke-CheckoutClick 'overview'
    Wait-CheckoutCondition '仓库总览可见' {(Get-CheckoutRegion 'catalog-search')}
    Invoke-OrderCommand MoveTabLeft -Hidden
    Invoke-CheckoutClick 'overview'
    Wait-Order @(1,0,3,2) 3
    Invoke-OrderCommand RecentTab
    Wait-Order @(1,0,3,2) 2
    Invoke-OrderCommand RecentTab
    Wait-Order @(1,0,3,2) 3
    if (!$ReadOnly) {
        Open-OrderDraft
        Invoke-CheckoutStep 'commit-copy' 'commit-copy-ready'
        Wait-CheckoutCondition '移动和缓存恢复后草稿与原副本一致' {(Get-CheckoutRegion 'commit-copy-equal')}
        Test-CheckoutValue (Get-CheckoutCount 'commit-copy-filled') 0 '未从副本恢复草稿'
        Test-CheckoutValue ([RevGroveProbe]::ReadShared($profile).Contains($draft)) $false '会话不包含草稿内容'
        Invoke-CheckoutClick 'commit-copy-back'
        Invoke-CheckoutClick 'commit-message' -Secondary
        Invoke-CheckoutClick 'input-all'
        Wait-CheckoutCondition '只清空本次生成的草稿' {!(Get-CheckoutRegion 'input-all') -and (Get-CheckoutRegion 'text-input-ready')}
        $probe.Key(8)
        Invoke-CheckoutStep 'commit-copy' 'commit-copy-ready'
        Wait-CheckoutCondition '草稿已清空' {(Get-CheckoutRegion 'commit-copy-fill')}
        Invoke-CheckoutClick 'commit-copy-back'
        Invoke-CheckoutClick 'cancel-action'
    }
    Test-CheckoutValue (Get-CheckoutCount 'write-ok') 0 '未执行 Git 写入'
    Test-CheckoutValue (Get-CheckoutCount 'write-error') 0 '没有 Git 写入尝试失败'
    $report.MainExitCode=Close-CheckoutPhase $phase
    $probe.Dispose()
    $probe=[RevGroveProbe]::new()
    $phase='restored'
    $layout="$run\restored-layout.json"
    $events="$run\restored-events.tsv"
    $expected=if ($ReadOnly) {0,1,2,3} else {1,0,3,2}
    $saved=(Get-FileHash -LiteralPath $profile).Hash
    if ($ReadOnly) {Test-CheckoutValue $saved $before '只读窗口退出后会话原样保留'}
    Start-OrderWindow ([array]::IndexOf($expected,2)) $true
    foreach ($i in 0..3) {
        Invoke-CheckoutClick "tab-$i"
        Wait-CheckoutCondition "重启后第 $($i+1) 项仍为 $($names[$expected[$i]])" {
            $probe.Title.StartsWith($names[$expected[$i]]) -and (Get-CheckoutRegion "tab-current-$i") -and
                (Get-CheckoutRegion 'commit-0') -and !(Get-CheckoutRegion 'problem')
        }
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$paths[$i],'rev-parse','HEAD')) $head "工作树 $i 提交未变"
        $status=if ($i -eq 2) {'M  seed.txt'} else {''}
        Test-CheckoutValue (Invoke-CheckoutGit @('-C',$paths[$i],'status','--porcelain')) $status "工作树 $i 暂存和未暂存状态未变"
    }
    $report.Passed=$true
} catch {
    $report.Failure=$_.Exception.Message
    throw
} finally {
    try {
        if ($null -ne $probe.Child -and (!$report.Contains('Closures') -or !$report.Closures.Contains($phase))) {
            $report.ExitCode=Close-CheckoutPhase $phase
        }
    } finally {
        $probe.Dispose()
        $report.Forced=$probe.Forced
        if ($probe.Forced -or $report.ExitCode -ne 0) {$report.Passed=$false}
        if ($report.Passed -and (Get-FileHash -LiteralPath $profile).Hash -cne $saved) {
            $report.Passed=$false
            $report.Failure='只读复核窗口修改了会话'
        }
        $report|ConvertTo-Json -Depth 6|Set-Content -LiteralPath "$run\results.json" -Encoding utf8NoBOM
    }
}
if (!$report.Passed) {throw '标签排序窗口检查未通过'}
Write-Host "PASS 标签排序 只读=$ReadOnly 检查 $($report.Checks.Count) 项，点击 $($report.Clicks.Count) 次。"
