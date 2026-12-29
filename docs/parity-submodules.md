# 子模块声明、添加和本地更新

本页说明 RevGrove 的子模块管理范围。入口为 Git 操作菜单中的“子模块”，也可以在命令面板搜索“子模块”。只读会话保留查看状态、差异和打开已验证子仓的入口。

## 添加一个子模块

1. 点击“添加子模块”，填写不含用户密码、令牌或查询参数的地址。可填写相对当前仓库的全新目录，留空则按来源名称推导。可以选择克隆并跟踪的分支，留空使用来源默认分支。
2. 点击“预览操作”，核对路径、来源和分支。预览不联网。经过授权的本地来源还会核对仓库根目录和起点提交。远程来源的具体提交需要在克隆完成后读取。
3. 确认后执行一次非递归克隆。使用新目录与当前 Git 管理目录下的独立子仓管理区，不接管已有目录、缓存、其他子模块或仓库。克隆完成后再次检查父仓库、子仓、目录身份、索引、来源和文件状态。
4. 登记阶段禁止传输。Git 将已克隆的子仓登记到父仓库本地配置，同时暂存 `.gitmodules` 和新 gitlink。程序核实其他暂存记录保持不变，不代为提交或推送。

本地登记可能被同仓库的其他工作树看到，清单与索引属于当前工作树。若检查失败或取消，请先查看目标目录、管理区、父仓配置和已暂存修改。特别是**子仓已经克隆、父仓尚未完成登记**时，不要重新覆盖这个目录。应用不会主动清理已下载的子仓，也不会强制重置用户文件。

### 协议与路径

- 子模块传输遵守当前 Git 协议策略和已有的 `GIT_ALLOW_PROTOCOL` 限制。未获得明确许可时不会开启 `file`，也不会使用 `protocol.file.allow=always` 覆盖默认行为。仓库显式限制为 `never` 或用户直接操作专用的 `user` 时会停止嵌套传输。
- 明确授权的本地来源须是本机普通仓库或裸仓库的绝对路径。相对来源、共享路径、外部传输程序和地址重写会被拒绝。新路径须位于当前工作树内，不接受父目录跳转、设备名、管理目录、忽略路径、目录联接或现有目录。
- 预览绑定实际工作树、公共 Git 目录、父索引及声明。登记前会检测同名目录替换、克隆后用户保存的新文件和外部配置变化。Git 的文件写入和仓库配置更新并非同一事务，请避免同时在另一客户端修改同一子模块。

## 修改 URL 或跟踪分支

在目标子模块所在的直接父仓库打开“编辑声明”。新来源留空时保留原值，不将已保存地址回填到输入框。可以填写新分支名，点“恢复默认”移除分支覆盖，或用“跟随父仓同名分支”填写 `.`。

预览会核对当前声明与父索引。若 `.gitmodules` 有尚未提交的修改、路径被替换、记录存在冲突、索引中的 gitlink 与父提交不一致，先处理这些变化再编辑。确认时，Git 在 `.gitmodules.lock` 副本中更新选中的键并重新读取，复查现场后替换原清单。**声明编辑不自动暂存，不修改子仓，不同步本地 URL。** 提交清单后，再单独预览和确认“同步 URL”。

## 两种离线更新

| 操作 | 目标 | 对父仓库的影响 |
| --- | --- | --- |
| 本地更新 | 父索引记录的准确 gitlink 提交，要求本机已有对象 | 不修改父索引，不抓取 |
| 本地跟踪更新 | 子仓已有的 `refs/remotes/origin/<分支>`。未指定分支时核对本机的 `origin/HEAD`，`.` 跟随父仓当前分支 | 按预览的完整提交分离检出，父索引继续指向原提交。需要修改 gitlink 时另行暂存 |

跟踪记录的时间取决于上次抓取。若本机没有对应记录，可打开子仓，另行核对远程并执行抓取。已有的“核对来源并检出”允许按确认的来源获取父索引指定的对象。两种本地更新都不会代为联网。子仓里的本地修改、隐藏索引标记、未跟踪或忽略内容、未保留的分离提交会阻止有风险的更新。

## 与原版对照

官方参考为相邻只读仓库 SourceGit 的 `v2026.26`。原版文件位于 `src/ViewModels/` 和 `src/Commands/Submodule.cs`。Rust 窗口实现位于 `app/src/modules.rs`、`app/src/modules/form.rs` 和 `app/src/modules/view.rs`。

| 原版入口 | Rust 实现 | 当前边界 |
| --- | --- | --- |
| `AddSubmodule.cs` | `crates/git/src/submodules/add.rs`、`guard.rs` | 单层添加，不自动允许本地文件协议，不强制复用现有目录 |
| `ChangeSubmoduleUrl.cs`、`SetSubmoduleBranch.cs` | `crates/git/src/submodules/edit.rs`、`crates/operations/src/submodules.rs` | 声明与本地同步分开确认，嵌套项目需从直接父仓打开 |
| `Submodule.UpdateAsync` | `crates/git/src/submodules/update.rs` | 逐项更新父索引提交或本机已有跟踪记录，未实现批量递归或隐式远程跟踪更新 |
| `MoveSubmodule.cs` | 暂未提供 | 移动还需同时维护管理指针、子仓目录、已打开标签与会话路径 |
| `DeinitSubmodule.cs`、`DeleteSubmodule.cs` | 暂未提供 | 移除工作树文件和共享登记可能影响未保存内容与其他工作树，不提供强制删除 |

## 复测

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-git --lib --test connect -- --test-threads 1 submodules::
cargo test --release --locked --offline -j 1 -p revgrove-operations --test network -- --test-threads 1 submodules::
.\scripts\submodule-edit-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\modules-smoke.ps1 -RustExe .\target\release\revgrove.exe
```

上述复测只使用临时样本及私有桌面。测试进程显式仅允许本机 `file` 协议。该设置只服务于这些隔离样本，不改变用户或系统配置。窗口记录位于 `.local/submodule-edit-smoke/<运行编号>/results.json`。
