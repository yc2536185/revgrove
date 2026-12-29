# 隔离验证升级

建议每月或在 Rust 稳定版本发布后单独评估编译器、普通依赖和 GPUI。仓库不自带自动更新任务。

```powershell
.\scripts\verify-upgrade.ps1 -Candidate GPUI -PlanOnly -NoUpdate -Offline
.\scripts\verify-upgrade.ps1 -Candidate GPUI -NoUpdate -Offline
```

第一条只核对快照计划，第二条在 .upgrade 中用锁定版本复建，包含测试、严格 Clippy、中文长路径窗口、Diff 和滚动。快照包含工作区当前文件，运行前先检查本地改动。新编译器用 -Candidate Compiler 和 -RustVersion 指定，新 GPUI 用 -Candidate GPUI 和 -GpuiVersion 指定。依赖候选用 -Candidate Dependencies 和 -Dependency 指定。

隔离通过后仍需验证实际输入法、GPU、DPI 和不同 Diff 模式，再按审查结果更新基线。回退时恢复匹配的清单、锁文件和工具链版本，避免混用不同构建的测试证据。
