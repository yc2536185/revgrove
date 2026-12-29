# 查看分叉提交和单条提交的差异

想知道两个分支各自还有哪些补丁时，在历史图中用 Shift 选定两个提交，或从分支、标签管理器[比较两个引用](compare-selection.md)。在差异标题栏点 **分叉提交…**。窄窗口显示 **分叉…**。

左列对应 A，右列对应 B。即使当前文件差异显示[共同祖先 → B](merge-base-comparison.md)，两列依旧使用原始 A、B。要交换方向，关闭面板，在比较标题栏点 **交换**，再打开列表。工作区与单条提交的对照没有两个提交端点，不提供此入口。

## 怎样读数量

| 显示 | 含义 |
| --- | --- |
| 独有 | Git 从这一侧能到达、从另一侧到不了的全部提交，包括合并提交和对侧已有等价补丁的提交。 |
| 筛选后 | 在独有提交中排除合并提交，再排除对侧已有等价补丁的提交。Git 按补丁判断等价性，同名提交仍可能同时保留。 |
| 筛选后 513–1024+ | 这一页显示筛选后的第 513 至 1,024 条。加号表示后面还有记录。每列[独立翻页](comparison-pages.md)，不影响另一侧。 |

例如，A 和 B 各自提交了内容相同、提交 ID 不同的一份补丁。A 还多一条独立修改，B 还多两条独立修改和一次合并。两列的“独有”分别为 2 和 4，筛选后为 1 和 2。筛选后为空的两列仍可能有不同的文件快照，例如两次合并解决冲突时保留了不同内容。

## 从列表定位

- 单击一行，或用 ← → 切换有结果的列、↑ ↓ 选行、Home / End 到本页首尾，Page Up / Page Down 翻页，再按 Enter。两列分别记住选中行。将鼠标停在行上可查看完整提交 ID、作者和标题。
- 程序先在当前工作树核对提交 ID，再在历史图选中该提交并展示其文件和差异。目标在筛选范围外或尚未加载时，程序可以暂时离开原查询。点 **后退** 或按 Alt+← 恢复比较方向、所选基点和原历史查询。原查询隐藏的端点不会被替换成其他行。
- Esc 或 **关闭** 取消查看，后台查询也会取消。此面板只做本地查询，不抓取、不切换分支、不执行拣选。列表中的候选仍可能与当前工作区冲突。

## 查询边界

两端必须是本仓库已有的完整提交 ID。浅克隆、替换引用或嫁接历史会显示说明，可继续直接查看快照差异。没有共同祖先的完整历史仍可查看分叉提交。列表不受历史图的首父模式、路径、搜索、分页和快速筛选影响。面板打开后才计算补丁等价性，大仓库可能需要更长时间。超过元数据读取限制会报告错误。

独有数量沿用 `git rev-list --left-right --count A...B`。筛选遵循 SourceGit v2026.26 的 `src/Commands/QueryPickableCommits.cs`。B 列使用 `git log --topo-order --cherry-pick --right-only --no-merges A...B`，A 列对调两端。两侧每页各读取至多 513 条。若有第 513 条，记录其完整 ID，用来校验下页的首条记录。返回同一比较后再次打开可恢复前次位置。位置只在此标签内暂存，关闭程序后清除。

## Windows 复测

在项目根目录使用私有工具链。脚本使用临时本地仓库和私有桌面，需要先构建当前代码的 Release 程序。

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-git --test revision history_relations
cargo test --release --locked --offline -j 1 -p revgrove --bin revgrove history::relations::candidates
cargo build --release --locked --offline -j 1 -p revgrove
.\scripts\merge-base-smoke.ps1 -Case Candidates -Navigation -Narrow
.\scripts\merge-base-smoke.ps1 -Case Candidates -QuickCache
.\scripts\merge-base-smoke.ps1 -Case Multiple
```

`Candidates` 对照两侧完整 ID 和 Git 参数，检查基点比较、交换后的直接比较、键盘和鼠标定位、单提交的文件与补丁绘制及后退。加 `-Navigation` 覆盖全仓 ID 搜索隐藏两端，加 `-QuickCache` 覆盖快速筛选和标签缓存淘汰。`Multiple` 检查交叉合并后两列均为空、Enter 不跳转、Esc 返回以及所选基点的保留。每次运行的临时样本、事件和结果保存在 `.local/merge-base-smoke`。
