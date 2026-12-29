# 在筛选结果中查看直接父子提交

在提交列表中选中一条记录，**右键点击列表标题处的“关系”**，在“当前列表”一行选择“子提交”或“父提交”。点击这一行的 × 取消。宽窗口也可右键点击历史工具栏的上箭头或下箭头打开同一行，按住 Shift 点击箭头则直接查找。普通左键点击“关系”仍打开完整关系面板。

键盘使用 **Alt+Shift+↑** 查找直接子提交，**Alt+Shift+↓** 查找直接父提交。列表内导航保留当前搜索文字、历史范围、首父设置和已加载页。按 Alt+← 可以回退到上一次选择。

| 操作 | 候选范围 | 选中后的位置 |
|---|---|---|
| Alt+Shift+↑ / ↓ | 已加载并通过当前筛选的提交，包括滚动区域以外的行 | 当前结果列表中的目标行 |
| Alt+↑ / ↓ | 子提交取自本地引用可达的历史，父提交取自提交对象 | 主提交图，必要时清除搜索并从目标开始浏览 |

例如，合并提交 M 有两个父提交 P1、P2。只筛出 M 和 P2 时，按 Alt+Shift+↓ 会选中 P2。开启“首父”后同一操作会提示当前列表没有直接父提交。即使 P1 的父提交也在结果中，导航也不会跨过隐藏的 P1。

## 选择和边界

- 一个候选时直接定位。多个候选时按 ↑、↓、Home 或 End 选择，Enter 确认，Esc 取消，也可点击候选。父提交沿用 Git 的父提交顺序，子提交沿用结果行顺序。候选窗口最多列出 512 项，超过上限会提示。
- 新操作只检查列表中记录的完整父提交 ID，不会为了补充候选自动翻页或遍历全仓历史。打开详情时仍按普通选中行的规则读取元数据和差异。首父模式在两个方向上都只允许第一条父关系。目标尚未加载时可先继续加载，或用原有的 Alt+↑ / ↓ 在当前列表之外查找。
- 固定比较的右端 B 被筛掉时，列表内导航会提示先选择结果中的提交。查询返回和用户确认时均检查标签页、加载和筛选状态、当前选择。切换标签后返回或刷新同一份历史，旧请求都不能代替新选择。

## 对照与复测

SourceGit v2026.26 的 `src/Views/Histories.axaml.cs` 中，`GotoChild` 从提交列表查找直接子提交，`GotoParent` 按 Git 父提交顺序解析候选。Rust 的列表内导航对两个方向都应用当前筛选，原有的跨列表导航保留独立入口。实现见 `app/src/history_navigation.rs`、`history_neighbours.rs` 和 `history_list_neighbours.rs`。

在项目 PowerShell 环境中执行以下命令，可运行列表关系和标签页状态测试，并复查原有 Git 直接关系查询。

```powershell
. .\scripts\env.ps1
cargo test --release --offline --locked -j 1 -p revgrove --bin revgrove history::relations::neighbours
cargo test --offline --locked -j 1 -p revgrove-git --test revision history_relations::all_direct_neighbours_annotated_tags_and_tips_without_touching_edits
.\scripts\history-neighbours-smoke.ps1 -RustExe .\target\release\revgrove.exe
```

窗口脚本在私有桌面中打开临时 Git 仓库的只读窗口。检查合并父提交的顺序、取消、快速筛选、后退与前进、隐藏首父、窄窗口内的提交消息搜索和普通左键的跨列表定位。通过 Git Trace2 核对查询参数，退出后核对 HEAD、引用、引用日志、索引、配置和工作文件。结果保存在脚本打印的 `.local/history-neighbours-smoke/<运行目录>/results.json`。

窗口脚本只向私有窗口发送鼠标操作和搜索文字。实体键盘的 Alt 与 Shift 组合键、输入法组词和 Shift 点击需另行验证。
