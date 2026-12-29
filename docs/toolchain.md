# Windows 构建环境

使用 Windows x64、64 位 PowerShell 7.2 或以上、系统 curl、tar 和 D3DCompiler。Rust 1.100.1、目标 x86_64-pc-windows-msvc、Edition 2024、GPUI 与 gpui_platform 0.3.0 由工具链文件和锁文件固定。各工具的版本、下载地址和摘要见 scripts 下的锁定清单。

## 初次安装

在源码根目录执行 `.\scripts\setup.ps1`。准备 Windows SDK 和 CRT 前，请先阅读 [Microsoft SDK 条款](https://go.microsoft.com/fwlink/?LinkId=2086102)。只有明确接受相应条款后才使用 `-AcceptSdkLicense`。已有合规的 SDK 或 LLVM 输入可用 `-SdkSource` 和 `-LlvmSource` 指定，具体格式见安装脚本开头。不要提交或分发工具缓存。

已准备可信缓存时，可在没有 .toolchain 的新目录离线初始化。以下示例中的 $cache 由调用者指定，指向另一份可信的项目工具链目录。

```powershell
.\scripts\initialize-offline.ps1 -SourceToolchain $cache -CheckOnly
.\scripts\initialize-offline.ps1 -SourceToolchain $cache
.\scripts\build.ps1 -Offline -Test -Lint -Jobs 4
```

已有本项目缓存时可直接运行 `.\scripts\setup.ps1 -Offline`。构建默认使用本地 .toolchain 和 target，可在当前进程中通过 REVGROVE_TOOLCHAIN_ROOT、REVGROVE_OUTPUT_ROOT 分别指定独立的工具链和构建目录。打包需要已构建的 Windows Release。应用的运行时 Git 由用户另外安装。

## 手动检查

在独立终端执行以下命令。点载脚本会为当前进程选择私有工具、清除冲突环境并把 Git 协议限制为本地文件。日常 Git 操作请另开终端。

```powershell
. .\scripts\env.ps1
rustup show active-toolchain
rustc -Vv
cargo -V
cargo metadata --offline --locked --no-deps --format-version 1
```

[升级演练](upgrades.md) · [便携包](distribution.md)
