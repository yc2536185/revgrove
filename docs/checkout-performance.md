# 本地分支切换对照

仅在已获授权、用于生成临时样本的目录运行。脚本会在其中创建新仓库并保留原始日志。请勿指向工作中的仓库。需要显式提供 RevGrove 当前程序、前身 0.4.3 和原版 SourceGit v2026.26。旧版及原版可执行文件不随源码分发。

```powershell
$run = .\scripts\measure-checkout.ps1 -RustExe $exe -PreviousExe $previous -OriginalExe $original -ScratchParent $scratch -Rounds 6
$path = Join-Path .\.local\checkout-benchmark $run.Id
.\scripts\verify-checkout.ps1 -Directory $path -Full -ExpectedExeSha256 $run.Images.Rust
```

在本地和授权的 UNC 测试目录分别运行。真实窗口反复双击 A 与 B 分支。裸 Git 单独计时。比较同一文件树、少量及大量文件、深目录、CRLF、大文件、未跟踪文件和无关本地修改。另有覆盖冲突和工作树占用两种保护场景。每轮核对实际 HEAD、分支、索引条目与文件内容摘要。

记录第一次点击到可确认、确认到 Git 退出、退出到界面就绪的时间，并扣除自动确认等待。首次单列，重复轮次给出中位数、P95 和最大值。5 次重复时按排名计算的 P95 等于最大值。-GitDelayMs 只模拟进程边界的延迟。真实共享的结果必须独立报告，不能由模拟值代替。

发布验证时给 verify-release.ps1 传入 -CheckoutRuns，指定本机保存的运行目录。运行日志可能含路径，不应进入公开仓库。
