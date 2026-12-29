# 用键盘选择文本差异

在单栏正文中单击，或在双栏的旧侧、新侧点一下源码。可以从点击处开始选择，也可以继续调整拖选、双击选词或三击选行得到的选区。按键只移动选区的活动端，越过起点后会反向选择。

也可以在正文中右键，点击“全选本栏可见源码”。已有选区时可通过工具栏的“选区操作”打开同一菜单。右键另一侧的源码会改用那一栏，菜单全选与 Ctrl+A 采用相同的范围规则。

| 按键 | 效果 |
| --- | --- |
| Shift+← / → | 按一个完整字符移动，组合音标和相连的 emoji 一起选择。越过行首或行尾时进入本栏相邻的可见源码行。 |
| Ctrl+Shift+← / → | 按 Unicode 单词起点移动。 |
| Shift+↑ / ↓ | 按可见源码行移动。按 Tab 宽度和宽字符计算列位置，跨过短行或空行后尽量回到原列。 |
| Shift+Home / End | 选至本条源码的行首或行尾。 |
| Ctrl+Shift+Home / End | 选至本栏第一条可见源码的开头或最后一条的末尾。 |
| Ctrl+A | 选中本栏所有未被筛选或折叠隐藏的源码，包括屏幕外的行。 |
| Ctrl+C 或 Ctrl+Insert | 沿用[正文复制](text-diff.md)，保留 Tab，按 Windows CRLF 分隔各行。 |

自动换行产生的多个片段仍算一行。双栏跳过另一侧独有的行和补齐空格，单栏按补丁顺序包含新增和删除。补丁头、块标题和末行无换行说明都不参与跨行选择。“仅匹配行”下，双栏保留配对显示的源码。关闭筛选时，若选区包含的实际源码行发生变化，应用会清除选区并提示重新选择。

键盘选区只用于阅读和复制。即使把选区缩回起点，也不会自动恢复先前的按行暂存、取消暂存或丢弃范围。需要操作文件时，重新用鼠标选择允许写入的行。查找框、跳行框、文件列表和历史多选使用各自的键盘操作。

## 对照与复测

原版 SourceGit v2026.26 的 `src/Views/TextDiffView.axaml.cs` 使用只读的 AvaloniaEdit 编辑器。`depends/AvaloniaEdit/src/AvaloniaEdit/Editing/CaretNavigationCommandHandler.cs` 注册了扩展选区及全选命令。Rust 以完整源码行处理纵向续选和 Home / End，自动换行不改变按键所到达的源码位置。

在已初始化工具链的工作树中运行以下离线测试。

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-diff --lib viewport::tests::
cargo test --release --locked --offline -j 1 -p revgrove diff_view::selection::
```

在 Windows 上复测时，打开一个旧侧一行、新侧两行的替换，后面留一条共同上下文。在旧侧行尾按 Shift+→，应只选中到下一条共同上下文之间的换行。按 Shift+↓、Shift+↑ 应留在同一提交和同一文件。分别在两侧按 Ctrl+A 并核对复制内容，切换单栏再试一次。打开查找框后按 Ctrl+A 应只选择输入内容。另在工作区确认键盘续选后局部写入按钮不可用，按 Shift 反向缩回原点后仍不可用。

### 独立窗口场景

从工作树根目录运行。若复用已安装的私有工具链，先将 `REVGROVE_TOOLCHAIN_ROOT` 指向该目录。

```powershell
$exe = '.\target\release\revgrove.exe'
.\scripts\diff-selection-smoke.ps1 -RustExe $exe
.\scripts\diff-selection-smoke.ps1 -RustExe $exe -ReadOnly
```

场景使用临时仓库、独立配置和私有桌面。它通过正文右键及工具栏操作菜单，检查双栏两侧、筛选后的配对行、长行自动换行后的单栏，共五组选区。普通窗口先确认单行点击可以启用局部暂存，再核对全选后局部暂存与丢弃入口均已消失。只读窗口额外核对退出后没有写入会话或恢复目录。两种模式都检查 HEAD、索引条目、工作文件字节和 Git 状态。

使用启用 `ui-diagnostics` 的程序时可加 `-CaptureImages`。脚本会保存画面，并比对传给复制功能的 UTF-8 字节数、Tab 数、CRLF 数和校验值。普通版通过选区所在栏、源行和字节端点核对范围。结果见 `.local/checkout-smoke/<运行目录>/results.json` 中的 `DiffSelectionAll`。脚本不访问系统剪贴板，不发送系统组合键。实体键盘和输入法行为需单独复测。
