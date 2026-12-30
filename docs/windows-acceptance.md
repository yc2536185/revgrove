# Windows 验证指南

推荐先查看[分级验证与窗口续跑](validation.md)。已有执行可用 `-Mode Status` 只读检查。使用 `-Mode Resume -RunId` 复核同一候选已通过的场景，或用 `-Mode Fresh` 完整重做。独立核验入口为 `scripts/verify-acceptance.ps1`。

在源码根目录运行，测试使用独立窗口、临时仓库和私有配置。给 $original 传入只读的官方 SourceGit v2026.26 本地参考仓库。完整矩阵另需可信的 Git for Windows、Git LFS、Windows OpenSSH 客户端和经过摘要核对的历史程序。缺少外部样本时，先运行不依赖它们的场景。

```powershell
$exe = (Resolve-Path '.\target\release\revgrove.exe').Path
.\scripts\windows-acceptance.ps1 -RustExe $exe -Only welcome,checkout-direct,history-double,diff-adjacent
.\scripts\windows-acceptance.ps1 -Suite All -RustExe $exe -PreviousExe $legacy030 -GitWithLfs $gitWithLfs -ReferenceRepo $original
```

- 旧版程序只由测试方在本地提供。-PreviousExe 的迁移矩阵使用 0.3.0。相邻版本验证使用已发布的 RevGrove 0.4.4，性能对照固定使用切换前需确认的前身 0.4.3。独立改名验证还允许显式传入经过校验的 SourceGit Rust 0.4.4。请勿把旧程序、个人配置或运行记录放入源码树。
- 具体交互见 [Windows 桌面](windows-desktop.md)。报告分别处理选区、文件、索引、HEAD、引用、目录身份和程序退出状态。保留失败运行并在独立样本复现，不能合并不同构建的结果。
- [原版功能对照](parity-0.4.5.md)仅说明工作流范围。正式发布验证还要独立执行 [真实分支检出对照](checkout-performance.md)、[全历史 Diff](full-history-diff.md)、便携包检查、缓存压力测试和文件管理器实测。资源管理器和 Arke 测试会在可见桌面打开窗口，应在授权且不会干扰用户时执行。

完整 -Verification 报告要求全部证据与发布程序摘要一致。仅有部分测试时不要对外宣称全量通过。
