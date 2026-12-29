# RevGrove 许可和来源说明

Copyright (c) 2026 YC (yc2536185)

RevGrove 的原创代码和图标采用 [MIT 许可证](LICENSE)。以下上游及第三方材料继续适用各自的版权声明和许可条款。

RevGrove 独立维护，以 SourceGit Rust 0.4.4 的受控源码快照为基础，按独立应用重新命名、隔离配置并重绘图标。

导入前已排除历史交接、验收和性能记录。筛选后的 783 个输入文件按相对路径排序，对每个文件写入小写 SHA-256、两个空格、用正斜杠分隔的路径及 LF。该 UTF-8 清单的 SHA-256 为 `2ec71308c63f2b621fd3c29a1c44e9c6469c3e38bf1fab39dc2e76b26f057b09`。此摘要标识更名前的输入，当前文件以实际检出为准。

## SourceGit

交互、提交图及 Git 操作的参照版本为 [sourcegit-org/sourcegit v2026.26](https://github.com/sourcegit-org/sourcegit/tree/50d7101d461be04c6871f8fbe9a2ed53c7633689)。原版为独立项目，RevGrove 与其官方无隶属、合作或背书关系。

Copyright (c) 2026 sourcegit

保留的 [MIT 许可全文](docs/SourceGit-LICENSE)适用于相应的上游材料。旧程序、原版源码目录、历史构建和验收记录均不随此源码快照提供。

## GPUI

`app/src/input.rs` 改编自 [GPUI 0.3.0 的输入示例](https://docs.rs/crate/gpui/0.3.0/source/examples/input.rs)。改动包括 Windows 键盘路由、焦点、文本组合、编辑历史、滚动与多行布局。该文件保留了来源和改动说明。随附 [Apache License 2.0 全文](docs/GPUI-LICENSE-APACHE)。本次核对的 GPUI 发布包没有独立的 NOTICE 文件。

## Windows 依赖

[第三方清单](docs/THIRD-PARTY.md)由锁文件和 Windows x64 依赖图生成，包含构建和开发依赖。便携包另有 `dependencies.json` 和 `notices/`，按内容摘要去重，记录每个依赖对应的文本。Windows 字体按系统字体名引用，不分发字体文件。Git、开发工具链、Windows SDK、原版程序和第三方文件管理器均需单独取得。

`seahash 4.1.0` 的 [Cargo 元数据](https://docs.rs/crate/seahash/4.1.0/source/Cargo.toml)声明 MIT，发布包中没有独立许可文本。其源版本为 `94b632aeac099031c373599313d5b5f0acbbaec0`。项目在[后续提交](https://gitlab.redox-os.org/redox-os/seahash/-/commit/74c02182146d1edd7c91a9e6eddefc7390682a70)仅补充 LICENSE。通过[固定版本镜像](https://github.com/redox-unofficial-mirrors/seahash/commit/74c02182146d1edd7c91a9e6eddefc7390682a70)核对了父提交、差异及发布包源码。保留补充文本原貌，不推断作者的权利人身份或版权年份。此项及其他补充来源记录在源码的 `docs/third-party/sources.json`。
