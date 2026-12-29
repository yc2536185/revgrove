# 历史查询、删除文件与上游范围

## 从失败的查询恢复

“全仓 ID”要求至少 7 位十六进制字符。输入无效、对象前缀有歧义或新的历史查询失败时，错误栏给出原因。此时不保留上一个查询的提交行、选择、比较目标或详情。可以直接修正输入、清除搜索或使用后退。普通列表只在续页读取失败时保留已验证的前缀。

原版 `v2026.26` 的 `src/ViewModels/SearchCommitContext.cs` 在 `StartSearch` 开始时清空旧结果。Rust 的 `app/src/history.rs` 在失败回调中区分新查询和续页，用 `retire_checkout` 在后台回收不再适用的提交图。应用事件入口只传递已有的任务队列。

## 后退后立即打开文件树

从单条搜索结果“定位到图”后，按两次后退可以先回到搜索结果，再回到先前浏览的位置。切换完成后，侧栏的“文件树”和图上方的“关系”“定位到图”使用当前选择。即使上一帧的按钮还在屏幕上，也不会把旧搜索结果作为这次打开的目标。显式的 A/B 比较仍指向 B，包括当前筛选隐藏 B 的情况。普通历史中没有选择时，文件树可以使用本仓库的 HEAD。

已显示具体版本的详情卡片有不同的处理。换行、切换标签、刷新检出或重新打开关系面板后，原卡片的点击可能已经失效。请在新画面上核对提交 ID 后再操作。分支、标签和工作树管理器也会核对当前检出、筛选和选中对象。写操作仍须经过对应的预览与确认。

在初始化过私有工具链的源码目录可单独运行 `.\scripts\reference-history\test-recall-window.ps1 -RustExe .\target\release\revgrove.exe -Rounds 3`。脚本在私有桌面的临时仓库提早点击文件树，通过 Git Trace2 核对第一条 `ls-tree` 请求的完整提交 ID。如果记录为 `NoOverlap`，表示没有捕捉到模型已恢复但旧的单行视图仍可见的时间段，不能据此声称已复现该时序。测试期间不需要对真实仓库执行写操作。

## 比较中已删除的文件

比较 A → B 时，状态为 D 的文件存在于左侧快照。点击“文件历史”和“追溯”都以左侧的完整提交 ID 和当时的路径为起点。若选择了共同祖先模式，左侧就是所选的基点。交换方向后随当前差异重新判定。查看一条实际删除文件的提交时，文件历史仍从该删除提交开始，因此包括删除动作本身。

原版 `src/ViewModels/FileHistories.cs` 将选定的文件路径和提交交给 `QueryFileHistory`。Rust 的 `app/src/file_inspect.rs` 根据比较目标选择正确的起点，`crates/git/src/file_history.rs` 沿用 Git 的重命名跟踪。

## 仅当前分支和当前分支与上游

点击历史工具栏的范围按钮，在“全部分支”和“当前分支”之间切换。“当前分支”仅遍历 HEAD。若要同时查看本地和上游尚未合并的提交，点击引用漏斗，选择“当前＋上游”。范围按钮的提示显示两个完整提交 ID 和上游的完整引用名。再次点击范围按钮恢复全部分支。

- 原版 `src/ViewModels/Repository.cs` 调用 `src/Commands/QueryUpstreamOfCurrentBranch.cs`，再由 `src/Models/RepositoryUIStates.cs` 的 `BuildHistoryParams_FocusOnCurrentBranchMode` 合并 HEAD 和上游两个起点。
- Rust 的 `crates/git/src/history_upstream.rs` 读取当前分支的 Git 上游映射，按完整引用名解析本地提交。支持本地分支作为上游，也支持自定义抓取映射。没有按 `origin/当前分支名` 猜测目标。未设置上游、已配置但跟踪引用消失、分离 HEAD 和空仓库会明确提示。
- `history_walk.rs` 把完整提交 ID 传给图和历史搜索共用的遍历逻辑。重复端点只遍历一次。分页时同时检查端点、上游名称和下一页边界。检测到变化则重读，避免拼接两份范围。“全仓 ID”仍独立于范围和首父限制。
- 此模式读取本地引用，不运行抓取、远程查询、切换分支或上游设置。远程仓库后续变化不会自动出现在本地跟踪引用中。

## 统计作者与下钻

原版 `src/ViewModels/Statistics.cs` 的 `RefreshReport` 和 `src/Views/Statistics.axaml` 将作者列表绑定到选定的时间报表。Rust 的 `revision_statistics.rs` 在同一次遍历中先按时间分组，再按作者筛选。作者列表按本期提交数排序，使用原样本的作者编号和记录索引打开明细。切换周期清除上一次作者选择与明细。统计时间仍按 UTC 作者日期。

再现步骤及环境约束见 [Windows 验证指南](windows-acceptance.md)。
