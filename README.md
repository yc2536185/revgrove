# RevGrove

![RevGrove](assets/revgrove.png)

RevGrove 是用 Rust、GPUI 和 Git CLI 开发的 Windows 桌面 Git 客户端。它可以在同一窗口管理本地仓库和关联工作树，阅读提交图，比较文件和提交，并在操作前检查写入范围。

项目独立维护，参考 [SourceGit v2026.26](https://github.com/sourcegit-org/sourcegit/tree/50d7101d461be04c6871f8fbe9a2ed53c7633689) 的交互和算法，与 SourceGit 官方无隶属关系。可从 [GitHub Releases](https://github.com/yc2536185/revgrove/releases) 下载已发布的 Windows x64 便携包。

## 试用

Windows x64 便携包需要完整解压，另需可信的 Git for Windows。首次打开仓库时可使用只读模式。主窗口里按 Ctrl+E 打开当前工作树所在的目录。

```powershell
.\revgrove.exe --demo
.\revgrove.exe --read-only "C:\Repos\sample"
.\revgrove.exe --new-window "C:\Repos\sample"
```

- **仓库和工作树**　侧栏分组默认折叠。单击工作树选中，双击打开或复用标签。见[工作树管理](docs/worktree-detail.md)。
- **切换分支**　双击本地分支时，干净且通过检查的工作区直接切换。遇到无关改动时先确认，可能覆盖已有修改时停止。见[分支切换](docs/double-click.md)。
- **查看提交**　单击提交摘要查看变更。双击摘要或图节点会优先切换到指向该提交的本地分支。没有本地分支时才创建临时分支。见[提交图](docs/graph.md)。
- **阅读差异**　支持单栏、双栏、行内差异、文件历史和相邻文件导航。见[文本差异](docs/text-diff.md)和[相邻文件](docs/diff-adjacent.md)。

## 配置与兼容

默认会话目录为 `%LOCALAPPDATA%\RevGrove`。需要隔离时可为进程指定 `REVGROVE_DATA_DIR`。不会自动接管旧配置。导入时仅使用自己确认过的工作空间备份或原版的仓库目录清单，先在独立目录内试用。

[v0.4.5 更新、安装与回退](docs/release-0.4.5.md) · [旧会话兼容](docs/legacy-checkout.md) · [功能对照](docs/parity-0.4.5.md)

## 从源码构建

使用 64 位 PowerShell 7.2 或更高版本。项目固定 Rust、GPUI 和 Windows 构建依赖。准备步骤和 SDK 许可见[构建环境](docs/toolchain.md)。

```powershell
.\scripts\build.ps1 -Offline -Test -Lint -Package
.\scripts\brand-assets.ps1
```

日常修改可用 `./scripts/validate.ps1 -Level L1` 查看选测计划。集成时用 L2 执行关联窗口，正式候选使用 L3 全量核验。详细命令见[分级验证与窗口续跑](docs/validation.md)。

[构建与打包](docs/distribution.md) · [窗口回归](docs/windows-acceptance.md) · [分支检出计时](docs/checkout-performance.md) · [升级验证](docs/upgrades.md) · [依赖清单](docs/THIRD-PARTY.md)

## 贡献前检查

在普通终端运行 `python scripts/preflight.py`，检查未被忽略的源码和本地敏感信息。使用 Python 3.10 或更新版本。准备提交时用 `--index` 检查暂存区原始内容，用 `--ready` 额外检查仓库级署名、许可文本和工作区一致性。脚本只读，不会提交或连接远端。公开前仍需人工复核作者、权属和第三方声明。

## 许可证

Copyright (c) 2026 YC (yc2536185)

RevGrove 的原创代码和图标采用 [MIT 许可证](LICENSE)。SourceGit、GPUI 及其他第三方材料保留各自的版权声明和许可条款，详见 [NOTICE](NOTICE.md) 和[第三方依赖清单](docs/THIRD-PARTY.md)。
