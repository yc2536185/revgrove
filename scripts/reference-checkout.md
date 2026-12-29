# SourceGit v2026.26 原版窗口检出基准

`reference-checkout.ps1` 用于 Windows x64 的跨版本分支切换对照。驱动不调用 Git 命令。它启动原版 EXE 的逐字节副本，在原版窗口双击本地分支，观察原版启动的 Git 子进程。脚本需要 PowerShell 7.2 及以上、Windows UI Automation、可信的 Git for Windows 和原版 Windows 发行目录。版本检查要求 `2026.26+50d7101d461be04c6871f8fbe9a2ed53c7633689`。

## 调用约定

由上层基准创建全新样本、预先记录两个提交和期望状态，并传入同步校验回调。下面的变量由该基准提供。

```powershell
$options = @{
    Repository      = $sample
    OriginalExe     = $upstream
    GitExe          = $privateGit
    OutputDirectory = $localEvidence
    Expected        = 'Success'
    Rounds          = 6
    AfterRound      = $verifySample
}
$measurements = @(& "$PSScriptRoot\reference-checkout.ps1" @options)
```

- 只使用授权位置中由基准创建的独立临时仓库。目录名为 `checkout-` 加 32 位小写十六进制随机数。同级 `<目录名>.sg-bench` 必须精确存放 UTF-8 编码的目录名，无 BOM、无换行。主仓库的 `.git` 是真实子目录。禁用其他仓库的对象共享，使用没有远端、钩子、自定义命令或外部配置引用的测试样本。
- 两个本地分支名为大写 `A` 和 `B`，初始位于 `A`。每次双击计一轮，沿用同一进程和窗口，奇数轮前往 `B`，偶数轮回到 `A`。首次窗口的基础查询完成后另留 1.5 秒给布局和文件监视器，排除在计时外。每轮默认超时 120 秒，可通过 `-TimeoutSeconds` 调整。
- `-AfterRound` 接收一个 `param($row)` 参数，应核验提交 OID、索引和文件字节，任一不符直接抛错。驱动在调用前另核对主仓库的符号 HEAD。校验耗时排除在相邻两轮之外。回调的管道输出会被忽略。
- `OutputDirectory` 使用样本之外的本地证据目录。必须能新建 `reference-private`，脚本拒绝复用已有子目录。授权的 UNC 或映射网络盘样本只可使用该测试位置。脚本给原版进程设置精确到主仓库和已验证关联树路径的 `safe.directory`，不修改全局 Git 配置。

## 判定方式

| Expected | 必要证据 |
| --- | --- |
| `Success` | 每轮恰有一次原版发起的 `checkout --progress <目标>`。仓库路径、目标、时间和会话一致，退出码为 0。检出后重新发起的 `status`、`log`、`worktree list` 均成功。工具栏已显示目标分支，检出弹窗消失，反向分支行可用，主仓库 HEAD 在目标分支。 |
| `Blocked` | 一轮。Git 报告检出会覆盖本地内容，退出码非零，窗口显示错误通知，原工具栏分支和主仓库 HEAD 保持不变。 |
| `Occupied` | 一轮。唯一关联树为同级的 `<目录名>-occupied`，已占用 B，双向登记路径一致。原版打开该工作树，标题、工具栏 B 和关联树的三类刷新查询均匹配。主仓库 HEAD 仍在 A，整个进程没有发起 checkout。此结果应与实际检出分组统计。 |

通过 `WindowProbe.cs` 创建不切换到前台的私有桌面，只使用自身子进程的 HWND。UI Automation 在 `LocalBranchTree` 下定位唯一的目标分支名称，根据边界和 DPI 换算客户区坐标。向该窗口连续发送两次完整点击，中间停留 50 毫秒。已发送的手势不会自动重试。若原版要求处理本地修改，驱动确认目标匹配，选中 `RadioDoNothing`，且储藏、丢弃均未选中，才通过原版 OK 按钮的 UI Automation Invoke 模式确认。

原版使用本次创建的相邻便携 `data` 目录和进程私有环境，关闭更新与自动抓取，将头像请求代理指向本机无服务端口。子进程使用 `GIT_CONFIG_GLOBAL=NUL`、`GIT_CONFIG_NOSYSTEM=1`、`GIT_ALLOW_PROTOCOL=file`。安装目录原有的 `data` 和用户窗口均不参与。

## 证据与时间口径

`reference-private/reference.json` 保留版本、EXE 和 DLL 哈希、Git 哈希、逐轮原始值、关闭结果和失败信息。`reference-private/git.trace.jsonl` 保留仅传给原版子进程的 Git Trace2 事件，可按 `GitSid` 与 `RefreshSids` 对照。驱动成功退出后返回各轮对象。中断、核验失败、超时或缺少证据时保留现场并报错。

- 所有 `Utc` 字段用 ISO 8601 UTC，所有 `Ms` 字段单位为毫秒。未显示确认界面或没有发起 checkout 时，相应时间为空。自动检出无需估算确认耗时。
- `TriggerUtc` 和 `SecondClickUtc` 取两次点击发出前的时刻。`TriggerToReadyMs` 包含实际点击间隔 `ClickIntervalMs`。若有弹窗，`TriggerToCanConfirmMs` 截至首次观察到可用 OK，`ConfirmWaitMs` 包含自动化核对选项的时间，`ConfirmToGitExitMs` 从调用 OK 到 Git 退出。
- `GitMs` 取匹配会话的 Trace2 start 到 exit。`GitToReadyMs` 从 exit 到窗口完成上述判定。`ReadersExitUtc` 记录最后完成的刷新查询，`UiCheckMs` 记录成功或覆盖拒绝时最后一次界面检查耗时。`ReadyUtc` 是可操作状态的观测时刻，包含轮询和界面取证开销，不代表像素呈现时间。
