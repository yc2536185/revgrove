# 本机 Git LFS 对象核验与恢复

在 Git 操作菜单中选择“Git LFS”，或在命令面板搜索“Git LFS”。初始列表读取本机索引、属性、指针和长度。要核验具体文件，选中一项并点击“核验本机内容”。工作区和共享缓存会分别显示结果。这个过程不连接远端服务。

## 从缺失指针恢复文件

1. 若本机对象缺失，选择“从本机文件补入对象…”。输入明确的本机文件绝对路径，或点击浏览选择手头的原始文件。不要选择 LFS 指针文本本身。
2. 点击“核验并预览”。系统使用索引中的声明长度与完整 SHA-256 核对所选文件。只有两者均相符才可确认。确认后仅在共享缓存中新建缺失对象，所选来源、工作区文件和暂存区保持不变。
3. 重新点击“核验本机内容”。只有共享缓存完整正确、当前工作区文件逐字节等于原索引指针时，才会出现“预览展开指针”。再次确认后，将实体内容写入本工作树中的这一个文件。
4. 核对工作区与暂存区。**索引中仍然是指针**。如果当前 Git 未配置可用的 LFS 清理过滤器，Git 可能把文件显示为已修改。此时不要直接暂存大文件。应用不会自行安装或启用过滤器。

| 结果 | 处理方式 |
| --- | --- |
| 缓存与工作区均已通过 SHA-256 核对 | 无需操作 |
| 缓存缺失且本机有原始文件 | 明确选择来源后按上述步骤补入 |
| 缓存长度不同或大小相同但摘要不符 | 保留原对象，停止展开。不覆盖、清理或删除已有缓存 |
| 本地文件已改动、已缺失或无法安全访问 | 保留工作区现状，不自动覆盖或重建 |
| 只读会话 | 可核验选中项，隐藏补入与展开入口 |

## 边界与原版对照

官方参考为 SourceGit `v2026.26` 的 `src/Commands/LFS.cs`、`src/ViewModels/LFSFetch.cs`、`LFSPull.cs`、`LFSPush.cs`、`LFSLocks.cs` 及 `LFSPrune.cs`。原版通过外部 Git LFS 执行远程收发、锁管理及清理。Rust 此阶段只读取本地配置中远端 URL 的数量和是否声明了自定义 LFS 地址。没有查询远端对象存在性、服务可用性、权限或锁状态，不执行远程 fetch、pull、push、加锁、解锁或清理。

本地核验采用 Windows CNG 的 SHA-256，按 256 KiB 分块读取，文件可大于图片预览的 16 MiB 上限。补入和展开分别预览、分别确认。两者都不会改写索引或启动传输。仍需 git-lfs 的跟踪规则编辑保持原有能力判定。

- 仅接受标准存储位置、正常索引、完整普通文件和符合 LFS 规则的标准指针。自定义存储、`.lfsconfig`、无法排除覆盖的配置包含、非标准指针扩展、自定义过滤程序、稀疏或分裂索引、隐藏标记、冲突或已有索引锁都会阻止相应写入。
- 拒绝网络盘、共享路径、重解析点、硬链接、离线占位符和需要云端召回的文件。关联工作树使用相同的公共对象目录，工作区文件和索引仍按实际检出目录单独核对。
- 复制时重新计算摘要，发布前再次核对指针、属性、索引与路径身份。缓存按仅新建方式发布。若复制期间出现同名对象，新的对象保留，当前操作停止。
- 展开时先在工作区同目录写好并验证临时文件，再移出原指针并复核，最后按仅新建方式发布实体。如其他编辑器在这一步写入同名文件，应用不会覆盖它。若无法自动恢复原指针，会提示核对同目录的 `.revgrove-lfs-*.pointer`。取消或中断也可能留下空的对象目录。
- 代码位于 `crates/git/src/lfs/objects.rs` 与其子目录、`crates/operations/src/lfs.rs`、`app/src/modules/object.rs`。核验使用本机系统 API，不依赖其他项目的工具目录。

## 复测

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-git --lib --test connect -- --test-threads 1 lfs::
cargo test --release --locked --offline -j 1 -p revgrove-operations --test network -- --test-threads 1 lfs::
.\scripts\lfs-object-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\modules-smoke.ps1 -RustExe .\target\release\revgrove.exe
```

测试在新建临时仓库和 Windows 私有桌面执行，不连接真实服务。窗口记录保存在 `.local/lfs-object-smoke/<运行编号>/results.json`。
