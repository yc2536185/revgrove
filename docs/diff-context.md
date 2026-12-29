# 调整文本差异的上下文

在文本差异工具栏打开“差异选项”。“上下文”旁的数字表示每处改动前后向 Git 请求的源码行数。文件开头和末尾可能不足此数。相邻改动之间的上下文重叠或相接时，Git 会把它们放进同一个补丁块，仍可通过“上一处”和“下一处”逐处查看。

| 操作 | 效果 |
| --- | --- |
| 点击 − 或 + | 每次减少或增加一行。最少为 0，最多为 499,999。连续点击按最新设置累计，等待新差异期间仍可调整。 |
| 点击 0、3、4、5、10、25、50、100 | 只改变行数，保留当前空白和行尾 CR 开关。 |
| 点击“原版阅读 · 4 行 · 忽略 CR” | 使用 SourceGit 2026.26 的初始阅读设置。请求 4 行上下文，忽略行尾 CR，关闭“忽略空白”。 |
| 切换“忽略空白” | 同时使用 Git 的 `--ignore-space-change` 和 `--ignore-blank-lines`。行尾 CR 开关可独立调整。 |
| 点击“全文” | 请求 50 万行。此时逐行加减暂停，点击“返回差异”恢复此前行数。超出行数、补丁 64 MiB 或单行 1 MiB 上限时进入只读分页，可从页脚返回。 |
| 点击“恢复默认” | 恢复 3 行，显示空白和行尾 CR 差异。即使收起设置栏，非默认状态下仍可使用该按钮。 |

行数和空白设置只影响当前标签的差异请求。切换文件会沿用这些设置，每个文件独立定位。选择“3”时若仍忽略行尾 CR 或空白，局部操作仍然禁用。

## 阅读位置和写入

调整前，应用优先使用视口内的当前改动，记录它属于旧侧或新侧以及对应的源行号。在一块替换中点击某条新增行，切换后会尝试回到这条新增行。在上下文中调整时使用本块内的前一处改动，位于本块第一处改动之前时则使用本块第一处。查找命中会在新索引内重新核对源行和字节位置。

如果忽略空白后原改动成为普通上下文或消失，界面会提示原位置不可见。若整份差异都被隐藏，可立即点击“恢复默认”尝试回到原行。切换文件、标签或连续点击时，旧请求不能把位置写给另一份差异。文件内容被其他程序改动后，同一行号可能已有不同内容。

非默认差异可以选取和复制正文。按行或按块暂存、取消暂存、丢弃和导出选区补丁需要默认原始差异。切换后会清除原来的整行和字符选择，返回默认也需要重新选择并确认。整文件操作按原有权限与文件状态单独检查。只读窗口和超限预览仍受各自限制。

## 回归方法

从项目根目录运行。使用独立工作树时，先将 `REVGROVE_TOOLCHAIN_ROOT` 指向项目工具链目录。以下窗口用例在临时仓库中运行，`-CaptureImages` 需要已启用 `ui-diagnostics` 的程序。

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove diff_view::context::
cargo test --release --locked --offline -j 1 -p revgrove restoring_default_context_cannot_reuse_an_old_partial_review
$exe = '.\target\release\revgrove.exe'
.\scripts\diff-smoke.ps1 -Case FullText -RustExe $exe
.\scripts\diff-smoke.ps1 -Case FullText -ReadOnly -RustExe $exe
.\scripts\filtered-selection-smoke.ps1 -RustExe $exe
.\scripts\reader-refresh-smoke.ps1 -RustExe $exe
.\scripts\partial-approval-smoke.ps1 -RustExe $exe
.\scripts\diff-smoke.ps1 -Case MixedText -CaptureImages -RustExe .\target\diagnostics\release\revgrove.exe
```

在 FullText 中，先定位第二处改动，再切换到 5 行和全文，检查旧侧第 192 行仍在可见范围。另一个文件在第 10 行和第 19 行各有一处改动，二者之间有 8 行未修改。3 行上下文应产生两个补丁块，4 行或 5 行应合成一个块。连续两次点击 + 应从 3 行到 5 行。只含 CR 和空白变化的文件在两个忽略开关都打开后应为空，恢复默认后应回到旧侧第 2 行。

工作区样本检查新侧第 19 行的选择。在默认视图选行后切换“原版阅读”，原选区和局部操作应消失。回到默认后再次选行，普通窗口才会显示可用的暂存操作。用例不确认写入，结束时核对工作文件、索引条目、HEAD 和工作区状态。

MixedText 在开启和关闭行内高亮时记录主布局。关闭设置后，等待同一份布局记录中的设置控件消失且折叠按钮回到原坐标，连续两次观测一致后只点击一次。可在 `results.json` 的 `MixedFold` 中核对点击位置，在 `timings.tsv` 中确认折叠结果。
