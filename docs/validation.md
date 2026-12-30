# 分级验证与窗口续跑

本指南供从源码构建和验证 RevGrove 的开发者使用。文中的 `scripts/` 路径均相对于源码仓库根目录。便携包只附带使用文档和运行所需文件，直接使用程序请看[安装与回退](release-0.4.5.md)。

从仓库根目录启动 Windows x64 PowerShell 7，先按[工具链说明](toolchain.md)准备离线缓存。选测还需要 Python 3.10+ 和 Git。默认只生成计划。执行时将结果写在本地忽略目录中，使用独立样本和配置。日志和原始快照留在本机。

| 级别 | 适用范围 | 验证内容 |
| --- | --- | --- |
| L1 | 日常开发 | 格式、受影响包的 Clippy 和针对性 Release 测试。单独修改某个窗口脚本时验证脚本语法。文档变化只做源码预检 |
| L2 | 集成 | 展开依赖和功能域，执行对应 Git 套件，重建当前候选，运行关联窗口和只读对照，独立核对结果 |
| L3 | 正式候选 | 冻结全部输入，独立冷构建、GPUI 隔离演练和完整窗口矩阵，另需下文列出的专项证据。仅最终核验可以判定材料是否齐全 |

## 选择范围

```powershell
$base = .\scripts\validate.ps1 -Level L1 -Action Snapshot
# 完成一轮修改后，查看相对快照的差异
$plan = .\scripts\validate.ps1 -Level L2 -Since $base.Snapshot
$plan | Select-Object Inventory,Changes,Full,Reasons,Rust,Windows
.\scripts\validate.ps1 -Level L1 -Action Run -Since $base.Snapshot
.\scripts\validate.ps1 -Level L2 -Action Run -Since $base.Snapshot -FailFast

# 仅调试指定输入，路径相对仓库根目录
.\scripts\validate.ps1 -Level L1 -Action Run -Changed crates/operations/src/checkout.rs
.\scripts\validate.ps1 -Level L2 -Changed scripts/diff-adjacent-smoke.ps1
```

- 没有首次提交也可用。默认读取工作树状态，包括未跟踪、暂存、改名和删除。新仓库第一次通常需要全选。用 `-Since` 比较快照中的逐文件 SHA-256，避免每次都将全部未跟踪源码当作新文件。当前目录没有 Git 元数据时按文件枚举。
- 单独传 `-Changed` 时由操作者明确限定调试范围。与 `-Since` 同用取并集。L3 始终全选。未知映射、缺少可信基线、源文件删除、共享执行器、锁文件和构建入口变化会扩大范围。无法安全读取的样本直接报错。
- 源码中的 `scripts/validation-plan.py` 按 `scripts/sourcegit-scope.json` 的功能映射选择测试。例如检出变化联动工作树、身份和只读保护。每个 Cargo 集成目标整体执行，避免过滤条件拼错导致零项通过。原有 `cargo test --workspace` 仍会包含拆开的 checkout、worktree、refs、stash、network 和 local。
- L1 和 L2 使用现有编译缓存，不跨执行复用测试结果。`.local/validation` 下每次保留计划、阶段日志、耗时和结果。返回 `SourceChecked`、`StagePassed` 或 `Paused` 都不代表正式发布通过。

## 恢复同一次窗口执行

```powershell
$exe = (Resolve-Path '.\target\release\revgrove.exe').Path
$argsForRun = @{RustExe=$exe; Only=@('welcome','history-marks','history-marks-readonly','diff-adjacent','diff-adjacent-readonly')}
.\scripts\windows-acceptance.ps1 @argsForRun -Mode Plan
$path = .\scripts\windows-acceptance.ps1 @argsForRun -Mode New -StopAfter 3 -PassThru
$id = (Get-Content $path -Raw | ConvertFrom-Json).ExecutionId
.\scripts\windows-acceptance.ps1 -Mode Status -RunId $id
.\scripts\windows-acceptance.ps1 -Mode Plan -RunId $id
$path = .\scripts\windows-acceptance.ps1 -Mode Resume -RunId $id -PassThru
.\scripts\verify-acceptance.ps1 -ReportPath $path -ExpectedExeSha256 (Get-FileHash $exe).Hash
.\scripts\release-review.ps1 -WindowReport $path -Output .\.local\window-progress.html

# 完整重做选定集合，不复用旧证据
.\scripts\windows-acceptance.ps1 @argsForRun -Mode Fresh
```

输出目录 `.local/acceptance/<执行 ID>` 在开始时打印。异常退出后从该目录名取 ID。运行中用 Status 观察，释放独占锁后用 Plan 检查 `Reusable`、`ToRun`、`InFlight`、`Failed` 和 `NeedsReview`。通过分级入口启动的窗口也可用 `validate.ps1 -Level L2 -Action Resume -RunId $id` 并传回相同的选测条件与工具参数。恢复只处理窗口阶段。

1. New 和 Fresh 均创建全新执行。Resume 只读取同一执行 ID 的冻结清单，绑定 EXE、Rust 输入、脚本集合、参数、工具摘要、系统与运行时、临时路径及所需样本。任一不符都应按当前输入新建执行，保留旧记录。禁止修改报告来消除差异。
2. 本机当前用户通过 Windows DPAPI 保护每轮密钥，执行清单和原子更新的报告含完整性校验。独立核验器重算日志、程序及证据摘要，核对用例顺序、唯一性、尝试链、退出及残留进程。缺密钥、缺日志、未完成或伪造记录不能算通过。同一账户控制者仍能访问密钥，不能据此证明对外发布者身份。
3. 一个窗口场景内的操作从不分段。选中的标记、相邻 Diff、分支双击及其只读对照，旧配置迁移和检出重启组合均需在同一轮成组通过。中断后失效的组会重做。压力、连续计时、真实文件管理器和其他专项保持整组重新验证。
4. 失败后先审阅原日志。确认可在独立样本复测时显式加入 `-RetryFailed`。连续两轮独立成功后仍标记 `Flaky`，保留最初失败和复验明细。修复程序或脚本后从 Fresh 开始。此机制不会重发实际仓库中的 Git 写命令。
5. 默认单工作进程。可用 `-Jobs 2` 对照，键盘、共享路径、迁移及重负载场景独占调度。性能对照和窗口测试分开执行。若私有桌面归属、焦点或布局未就绪，检查超时输出中的最后事件和布局。不要在用户桌面释放按键或强制聚焦。
6. 分级测试和窗口执行器会为各自的测试创建诊断文件。手动诊断时，先在独立目录中创建名为 `git-process.ndjson` 的普通空文件，再将该文件的绝对路径写入当前进程的 `REVGROVE_PROCESS_TRACE` 环境变量，最后启动待测程序。文件名必须完全一致，缺少文件、使用其他名称或指向符号链接时不会记录。每次运行用新目录，结束后还原环境变量。

Git 进程诊断只记录受限动词、耗时、退出、取消、Job 生命周期与系统错误等字段。日志不收集命令行、文件路径、配置值和错误原文。应结合测试预期核对退出码，例如 Windows OpenSSH 的验签负例可能返回 `-1`。压力测试结束时还会检查完整事件流，包括中间的读取失败和意外写入。

创建测试仓库时，部分 Git 调用早于应用进程日志。共享的测试辅助函数会在这些命令失败时报告阶段、命令类别、进程号、耗时、十进制及十六进制退出码和输出字节数。不能识别的命令名记作 `other`。没有标准错误文本时，也能区分进程启动失败、等待失败和非零退出。测试保持失败状态并保留诊断信息。

## 正式候选

```powershell
$s = .\scripts\validate.ps1 -Level L3 -Action Snapshot
$gate = @{Level='L3'; Snapshot=$s.Snapshot; PreviousExe=$legacy030; GitWithLfs=$gitWithLfs; ReferenceRepo=$original}
.\scripts\validate.ps1 @gate -Action Plan
.\scripts\validate.ps1 @gate -Action Run -Phase Primary
# Independent 在独立源码快照、独立工具链和空输出目录下运行
.\scripts\validate.ps1 @gate -Action Run -Phase Independent
.\scripts\validate.ps1 @gate -Action Run -Phase GPUI
.\scripts\validate.ps1 @gate -Action Run -Phase Windows -RustExe $exe
.\scripts\validate.ps1 @gate -Action Verify -EvidencePath $evidence
```

先准备[完整矩阵所需样本](windows-acceptance.md)。切换构建目录后请使用绝对路径指向同一冻结清单。主构建和重演都需要未使用的 Release 输出。阶段前后检查候选摘要。修改文档也会使已冻结的正式候选变化。提供独立证据 JSON 对象，键名对应源码中 `scripts/verify-release.ps1` 的参数。

| 证据 | 字段 |
| --- | --- |
| 主构建与独立重演 | Bundle, ReplayBundle, StandaloneRoot, StandaloneLog, BuildLog, BuildExe |
| GPUI、全量窗口、两轮完整历史及 Diff | CandidateReport, WindowReport, ReferenceReports |
| 便携模式、负例、连续压力和旧配置 | PortableReport, PackageReport, SessionReport, AdjacentProfileReport |
| 系统集成、分支检出 | ExplorerReport, ArkeReport, CheckoutRuns |

正式窗口核验强制 `-RequireFull`。另需同一候选在授权样本上的本地与真实跨机 UNC 检出对照。缺失证据时停止核验，不能拼接不同执行、候选或沿用前身程序的结果。验证脚本不提交、打标签或推送。

## 验证执行器自身

```powershell
python scripts/test-validation-plan.py
.\scripts\test-windows-runner.ps1
.\scripts\test-acceptance-resume.ps1
.\scripts\test-window-resume.ps1 -RustExe $exe
```

最后一项先执行六个真实窗口作为对照，再中止自己启动的协调进程，检查工作进程退出，并从前三个已通过场景恢复。将两次执行的摘要、开始到中断时间、续跑时间及独立复核结果写入 `.local/window-recovery`。节省时间按完整对照减去恢复阶段计算，不能外推到整轮发布。

### 本地机制验收记录

以下是 0.4.4 更名候选的一次 Windows x64 试验。程序 SHA-256 为 `560BD75C5310647913BBC28F666ED14EA726567D986133B136556F1DD1F2B226`。试验使用临时仓库、私有桌面和离线工具链。当时另有 Rust 集成测试运行。这里只核对机制和单次墙钟时间。

| 对照 | 实测 | 独立核对 |
| --- | --- | --- |
| welcome、两项历史标记、两项相邻 Diff、reference-review | 全新执行 101.566 秒 | 6 次通过，无复用 |
| 同样六项，第四项显示历史及布局后中断 | 中断前 46.239 秒，续跑 58.633 秒 | 原工作进程已退出。前三项复用，后三项重新执行，保留 1 次中断，共 7 次尝试 |
| welcome、preferences、activity、readonly | 单进程 80.603 秒，双进程 43.298 秒 | 每组独立新执行 4 项且全部通过，未复用 |
| 两轮连续工作树切换 | 24 次切换、22 次淘汰、13 次恢复 | 事件流无错误和写入，索引、分支、文件内容符合预期 |

在已经中断的情况下，恢复比重新开始六项对照少用 42.933 秒，约 42.3%。把中断前的时间也算上，本轮共用 104.872 秒。独立核验器拒绝将六项结果当作完整矩阵。并行样本仅一对，保留默认单进程。完整发布仍需另外执行 L3。
