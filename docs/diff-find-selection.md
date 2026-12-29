# 在文本差异中查找所选文字

在单栏或双栏的正文中，拖选一段源码、双击选词，或用 Shift 和方向键选择文字。右键点击选区，选择 **查找所选文字**。也可以点工具栏的 **查找**，或在正文仍有焦点时按当前方案的差异查找快捷键。

| 快捷键方案 | 在差异中查找 | 搜索提交历史 |
| --- | --- | --- |
| Rust 默认 | Ctrl+Shift+F | Ctrl+F |
| SourceGit 兼容 | Ctrl+F | Ctrl+Shift+F |

**查找框会选中带入的文字**，直接键入可以替换。多处命中时先定位到刚选中的那一处。按 F3 或 Enter 跳到下一处，按 Shift+F3 或 Shift+Enter 跳到上一处。后台仍在查找时，提前按的 F3 也从选中的位置开始计算。Esc 可关闭查找。关闭后按 F3 继续原查询。

在正文按 Shift+F10，或点击 **选区操作**，也能打开同一菜单。右键点在选区外会按点击的栏和位置重新取词，通常会选中完整源码行。单击一行后直接按快捷键仍会打开原查询，只有明确选中的文字才会自动填入。查找框已经获得焦点时，重复使用差异查找快捷键会保留内容和光标位置。

## 选区和查找条件

- 一次可带入同一源码行的 1 至 4,096 个 UTF-8 字节，按当前编码解码后计算。自动换行可以跨多个显示片段，真实的 Tab、空格、中文、组合字符和 emoji 均按原文保留。差异符号、行号、补齐空白和另一栏的文字不会带入。
- 菜单选定的范围跨源码行、超过上限、为空，或含有换行分隔符、空字符时，会隐藏查找所选文字的入口。工具栏和快捷键仍可打开原查询。程序不会把超长内容截成较短的词。
- 开着 **正则** 时，程序会在填入时转义特殊字符。例如选中 `ADC[3]+`，框内会显示 `ADC\[3\]\+`，匹配原文中的方括号和加号。手动切换正则开关会沿用框内现有文字。其余开关也保留原状态。
- **整词** 或 **仅改动** 可能排除所选位置。这时会定位到第一处符合条件的结果。没有结果时计数为 0/0。**仅匹配行** 开启时，双栏仍显示命中行所配对的另一侧。
- 切换普通文件会沿用当前查询。原文件的输入通知和未完成的跳转无法改写新文件。文件历史版本对照退出时会清除原对照的查找框。
- 普通和只读窗口都可使用。查找不会读取或改写系统剪贴板。选中文字、搜索命中和筛选行都不会取得局部暂存或丢弃权限。需要局部写入时，请在允许写入的完整视图重新点选改动行。

原版 SourceGit 的 AvaloniaEdit 在 `depends/AvaloniaEdit/src/AvaloniaEdit/Search/SearchCommands.cs` 的 `FindOrReplace` 中使用单行选区，`SearchPanel.Reactivate` 将焦点移至查找框并全选。原版 `src/Views/TextDiffView.axaml.cs` 的正文右键菜单提供复制和复制为补丁。Rust 的右键查找与现有的[文本差异查找](text-diff.md)共用导航和命中结果。[键盘选区](diff-keyboard-selection.md)说明了跨行选择和复制规则。

## 独立复测

在已初始化私有工具链的工作树根目录用 PowerShell 7.2 或更高版本运行。复用另一目录的私有工具链时先设置 `REVGROVE_TOOLCHAIN_ROOT`。

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-diff --lib search::selection_tests:: -- --test-threads=1
cargo test --release --locked --offline -j 1 -p revgrove diff_view::find::tests:: -- --test-threads=1
cargo build --release --locked --offline -j 1 -p revgrove
$exe = '.\target\release\revgrove.exe'
.\scripts\diff-find-selection-smoke.ps1 -RustExe $exe
.\scripts\diff-find-selection-smoke.ps1 -RustExe $exe -ReadOnly
```

脚本使用私有桌面和三个合成文件。它反向拖选一行包含方括号、Tab、中文和 emoji 的文字，通过右键查找，核对 5 处命中且 F3 从第 3 处跳到第 4 处。通过工具栏查找时，叠加正则、区分大小写、整词、仅改动及行筛选后应剩下 1 对修改行和 2 处命中。脚本还会检查同一查询再次定位、切换文件后编辑、超长和跨行菜单、自动换行下共用前缀的两条长行，以及普通和只读窗口退出后的文件状态。

每次结果位于 `.local/checkout-smoke/<运行目录>/results.json`，包含程序 SHA-256、检查项和退出状态。脚本给私有窗口发送鼠标、文本、F3 和 Esc 消息。实体组合键和输入法候选窗需要另行核对。可在两种快捷键方案下分别选取同一行的第二次命中，按差异查找快捷键，再按 Shift+F3 确认回到第一次命中。在查找框编辑时重复快捷键，确认没有覆盖输入。最后用微软拼音输入中文，检查候选词选择与确认。
