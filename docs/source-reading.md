# 源码阅读专项

本次只使用合成源码。没有读取实际 XM 项目、调用 PLC 工具、访问硬件或执行样本脚本。

## 与原版对照

SourceGit `v2026.26` 的 `src/Models/TextMateHelper.cs` 按扩展名匹配 TextMate 规则，并为部分语言补充语法。其 `.h` 文件使用 C++ 规则，`.resx`、`.manifest` 等使用 XML 规则。`src/Views/DiffView.axaml` 提供全部上下文入口。`src/ViewModels/BinaryFileViewer.cs` 对历史内容准备临时文件。Rust 采用按新旧两侧记录词法状态的轻量高亮器，以及按需读取 Git 对象的分页视图。以下功能不要求安装额外语法包。

| 合成场景 | 核对的内容 |
| --- | --- |
| IEC 61131-3 ST | `VAR_INPUT`、`VAR_STAT`、直接地址、属性、`WORD#16#FFFF`、负时间常量与注释 |
| C / H | 采样寄存器、`__IO` 和 `__STATIC_INLINE` 等修饰符、`_t` 类型、函数、十六进制常量。头文件走 C++ 词法规则 |
| Verilog / SystemVerilog | `always @(*)`、上升沿、跨行综合属性、带宽常量、问号与 X/Z |
| XML / XAML / 工程文件 | 元素、命名空间、属性、注释、CDATA、文本中的实体、横向滚动后的长属性列表。只着色，不展开实体或加载外部资源 |
| PowerShell | 命令、命名参数、环境变量、比较符、跨行注释与多行字符串。只显示文本 |

语法取决于文件扩展名，缺失上下文的 Git 块会重新开始分析。词法规则不执行预处理、编译、XML 解析或语义检查。嵌入式语言、宏展开和所有第三方 TextMate 语法未逐一覆盖。全文和 UTF-16 阅读分别见[文本对照](text-diff.md)与[按字节分页](paged-reader.md)。
