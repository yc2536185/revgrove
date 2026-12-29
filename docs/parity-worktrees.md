# 工作树与分支管理对照

本页对应 Rust 0.4.0 开发阶段。官方参考是相邻只读源码树 SourceGit 的 `v2026.26`，提交 `50d7101d461be04c6871f8fbe9a2ed53c7633689`。下表的原版路径相对其 `src/`，Rust 路径相对本项目根目录。

| 场景 | 原版参考 | Rust 实现与差异 |
| --- | --- | --- |
| 列表、占用、主树和关联树 | `Commands/Worktree.cs`、`ViewModels/Worktree.cs`、`Views/Repository.axaml.cs` | `crates/git/src/references.rs` 读取 NUL 分隔的登记，`app/src/sidebar.rs`、`app/src/hub.rs`、`app/src/hub_view.rs` 展示锁定原因、失效登记、分支和本地状态。可以在树与分支之间双向定位。 |
| 新建工作树 | `ViewModels/AddWorktree.cs`、`ViewModels/Repository.cs` 的 `GetRecommandedWorktreeDir` | `app/src/worktree_form.rs`、`app/src/plans.rs`、`app/src/plan_view.rs` 根据来源建议路径。没有指定引用的通用入口保留空路径，用户可点“建议路径”再修改。 |
| 从本地分支创建或打开 | `ViewModels/CheckoutAsWorktree.cs`、`Views/BranchTree.axaml.cs`、`ViewModels/Repository.cs` 的 `CheckoutBranchAsync` | `app/src/sidebar.rs` 和 `app/src/hub_branches.rs` 区分当前、占用和空闲。已占用分支可打开或管理原工作树。空闲分支原样检出，`crates/operations/src/worktree/add.rs` 不会强制重置已有分支。 |
| 远程跟踪分支 | `ViewModels/CheckoutRemoteBranchAsWorktree.cs`、`Views/CheckoutRemoteBranchAsWorktree.axaml`、`Commands/Worktree.cs` | 可以在“跟踪远程”和“远程副本”间选择。管理器使用完整的上游引用列出实际占用相关本地分支的工作树。此处不执行抓取、推送或自动快进。 |
| 标签与分离 HEAD | `Views/TagsView.axaml.cs`、`ViewModels/Repository.cs` 的 `CheckoutTagAsync` | 原版标签入口可定位检出提交。Rust 还提供从标签新建工作树及查看相同提交的分离工作树。Git 没有保存创建时使用的标签，界面不推断这层来源关系。 |
| 分支说明 | `ViewModels/EditBranchDescription.cs`、`Views/BranchTree.axaml.cs` | `crates/operations/src/repository_settings/branches.rs` 和 `atomic.rs` 管理仓库共享的本地分支说明。支持多行文本、清空、筛选和变更前后预览。 |
| 批量删除 | `ViewModels/DeleteMultipleBranches.cs`、`Views/BranchTree.axaml.cs` | `crates/operations/src/references/batch.rs` 检查整组选中项，`app/src/plan_view.rs` 分行展示名称和提交。范围限已合并、未占用的本地分支，不提供强制或远程删除。 |

## 从引用创建工作树

1. 点击侧栏引用旁的加号，或右击该行进入管理器，再选择“添加工作树”。在主工作树中，建议目录位于同级的 `<仓库目录名>-worktrees` 内。在关联工作树中，建议位置与该工作树同级。分支名中的斜杠转换为连字符。例如 `origin/feature/中文` 默认生成目录 `feature-中文` 和本地分支 `feature/中文`。
2. 选择“跟踪远程”会创建带上游的本地分支。选择“远程副本”或“本地标签”时，新分支名可留空，此时按分离 HEAD 检出。填写名称则新建不含上游的本地分支。点击“建议路径”会按当前来源重新填写目录字段，预览前可继续编辑。
3. 核对目标目录、用途、完整提交和上游，再确认。确认前会重新核对工作树列表、路径身份、目标引用和相关配置。附注标签即使指向同一个提交，更换了标签对象也需要重新预览。执行后会重新读取新树的 Git 公共目录、分支、提交和上游。Git 钩子或外部变更可能造成部分写入，遇到异常请先刷新，不会自动删除目录或强制回退。

## 管理器与只读浏览

- 工作树页可按锁定、分离、失效状态筛选，搜索路径、分支、提交 ID 或锁定原因。“查看分支”跳到对应分支详情，“定位提交”跳到提交图。
- 分支页可按本地、远程、占用和空闲筛选。搜索同时检查名称、上游、使用路径、本仓说明和提交 ID。切换到远程分支时，查看已有跟踪树可避免重复创建。各项的“打开”和“管理”分别用于进入该工作树和查看其状态。
- 使用方向键或 Page Up / Page Down 选择，Ctrl+F 聚焦搜索，F5 刷新。刷新优先保留引用全名或工作树完整路径对应的项目。打开关联树时管理器重新核对仓库归属和提交状态。只读模式保留浏览与打开入口，隐藏分支说明修改、批量删除和新建工作树。
- “编辑分支说明”直接操作本地 `branch.<名称>.description`。同仓库的所有工作树共享这项设置。Enter 换行，Ctrl+Enter 预览。仅操作公共配置文件中的直接值，不改全局设置、包含文件或工作树私有配置。重复、不可读或超过 8,192 个 UTF-8 字节的说明不可直接覆盖。

## 批量操作边界

在分支页选择“批量管理”。单击或按空格切换选中状态，“全选可用项”只选中当前结果里的空闲本地分支，并排除 `revgrove/recovery/` 下的恢复分支。改变筛选条件后，筛选外的项目保留选中标记，删除预览只包含当前可见项。按 Esc 退出批量管理。每组最多 256 项，名称总长度超出 Windows 参数预算时请分批处理。

预览会核对每个分支的完整提交、工作树占用、当前 HEAD 的合并关系，以及已设置上游的合并关系。**有任意一项不满足条件时，整组停止在预览阶段。** 确认前重新检查整组引用、上游、配置和配置锁，再通过一次非强制 `git branch --delete` 调用让 Git 处理引用、分支配置和引用日志。外部程序并发写入或 Git 中途报错时，部分分支或配置可能已经改变。程序不会擅自移除锁、恢复分支或自动重试。

### 核对失败结果

确认失败时，窗口区分“核对未通过，未执行删除”和“已尝试删除”。滚动列表逐项显示原指向和重新读取时的状态，仅显示本次预览里的本地分支，排除同名标签、同前缀子分支和筛选外的项目。

| 显示 | 如何处理 |
| --- | --- |
| 未改变 | 提交指向与原预览一致。若全部未改变，可排除锁定等原因后重新预览，并另行确认 |
| 已移动 | 显示原始和当前两个提交。请核实是否有外部更新，回到分支页重新选择 |
| 已缺失 | 当前读不到该本地分支。它也可能由其他程序删除，不能据此断言本次删除成功 |
| 已缺失 · 仍有本地配置 | 本地配置还存在该分支的直接配置键。请单独核查，结果页不展示配置值 |
| 无法核实 | 仓库归属或读取结果不可靠，或引用类型已变化。请先检查原仓库，再刷新 |

只要有一项未能确认仍指向原提交，“重新选择分支”就会返回未勾选的管理器。重新读取的结果不能直接用于下一次删除。结果只代表本次核对时刻，后续仍可能发生外部变更。

## 尚未覆盖

尚未移植强制删除含未合并提交的分支、远程批量删除和批量标签删除。分支说明仅针对本地分支。工作树目录表单仍要求绝对路径。工作树移除沿用对未提交改动、忽略文件、链接及不可达提交的保护，不提供强制移除。可单独审阅[切换并快进到已获取的上游](checkout-advance.md)。关联树入口、移动和草稿恢复的边界见[工作树归属说明](worktree-ownership.md)。

## 复测

在项目根目录使用 PowerShell 7.2 或更高版本。窗口用例创建新的临时仓库和私有桌面，仅允许 Git 的 `file` 协议，远程跟踪记录由本地对象生成。

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-operations --test worktree --test refs --test checkout -- --test-threads 2
cargo test --release --locked --offline -j 1 -p revgrove -- --test-threads 2 hub::branches:: plans::worktree_form::
.\scripts\worktree-parity-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\branch-results-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\worktree-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\checkout-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\ref-browser-smoke.ps1 -RustExe .\target\release\revgrove.exe
```
