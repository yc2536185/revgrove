# 本地 Git Flow

在“分支”管理器点击“Git Flow”，或从管理器顶部切换到同名页。此功能使用项目选择的 Git 程序和仓库内的 classic 配置。不会调用外部 `git-flow`、更改全局配置、抓取、推送或同步上游。只读窗口可以查看设置。

## 从初始化到结束

1. 打开已有提交并检出本地分支的普通工作树。保持工作区和暂存区干净。选择“初始化 Git Flow”，核对生产和开发分支名、三类分支前缀和可选版本标签前缀。
2. 进入预览，核对每个基线分支是保留还是新建。若生产分支缺失，将从当前提交建立。若开发分支缺失，将从选定的生产分支建立。点击确认后创建缺失分支并保存本仓设置。当前分支保持不变。
3. 选择开始功能、发布或热修复，填写短名称。起点默认使用下表中的本地分支，也可手工指定已有本地分支。预览列出起点提交、将要创建的完整分支名，以及切换涉及的路径。确认后创建并切换到新分支，不设置上游。
4. 在该分支正常提交工作。要结束时，先检出待结束的工作分支，打开 Git Flow 页并点击“预览结束”。只有全部目标可以快进或已指向当前提交，且没有被其他工作树占用，才能确认。分叉时请先在分支管理器单独审阅合并或变基。
5. 结束后**源分支保留，当前工作树仍在源分支上**。需要切到开发分支或删除已合并分支时，从分支页分别预览并确认。

| 类别 | 默认名称示例 | 开始的默认起点 | 快进结束的本地引用 |
| --- | --- | --- | --- |
| 功能 | `feature/导出` | 开发分支 | 仅开发分支，不加标签 |
| 发布 | `release/1.0` | 开发分支 | 生产分支、开发分支、版本标签 |
| 热修复 | `hotfix/1.1` | 生产分支 | 生产分支、开发分支、版本标签 |

版本标签使用本地轻量标签。将版本前缀填为 `v` 时，`release/1.0` 会创建 `v1.0`。若前缀为空，标签名直接使用短名称。已有同名标签或 Git 要求对标签签名时会停止操作。

## 配置与原版对照

官方参考为只读 SourceGit `v2026.26` 的 `src/ViewModels/InitGitFlow.cs`、`GitFlowStart.cs`、`GitFlowFinish.cs`，以及 `src/Models/GitFlow.cs` 和 `src/Commands/GitFlow.cs`。原版可调用 Git Flow Legacy 或 Next。当前 Rust 版本实现了可预览的本地 classic 路径，未实现 Next、自动合并、压缩、变基、删除源分支、签名标签、bugfix 或 support 工作流。原有其他配置项继续保留。

| 仓库内的键 | 含义 | 建议初值 |
| --- | --- | --- |
| `gitflow.branch.master` | 生产分支 | 优先已有的 `master`、`main`，否则当前本地分支 |
| `gitflow.branch.develop` | 开发分支 | `develop` |
| `gitflow.prefix.feature` | 功能分支前缀 | `feature/` |
| `gitflow.prefix.release` | 发布分支前缀 | `release/` |
| `gitflow.prefix.hotfix` | 热修复分支前缀 | `hotfix/` |
| `gitflow.prefix.versiontag` | 发布与热修复的版本标签前缀 | 空 |

分支前缀须以斜杠结尾，不能互相覆盖或与基线分支重叠。自定义名称须通过 Git 引用校验。发现 Next、重复键、来自包含文件或其他配置作用域的冲突设置时不提供覆盖。切换或重新命名配置中的基线分支不会自动改名、删除之前的分支。

## 执行与失败边界

- `app/src/hub_gitflow.rs` 与 `app/src/plans.rs` 负责配置和确认。输入、切换页和预览均不会写入仓库。
- `crates/operations/src/gitflow/config.rs` 仅读写上述六项直接本地设置。配置副本由 Git 写入并回读，在确认后通过共享的 `config.lock` 机制替换原文件。
- `guard.rs` 核对当前工作树及公共 Git 目录身份、分支和 HEAD、索引文件身份与暂存记录、所有关联树登记及操作标记。未合并条目、未提交或未跟踪文件、稀疏及分裂索引、隐藏标记、替换对象与嫁接历史、相关钩子或外部过滤器会阻止操作。需要这些工具的仓库应沿用其原有流程。
- `mod.rs` 在确认时重新准备计划。开始操作使用固定起点提交和非强制的 `git switch`。初始化和结束使用 `git update-ref --stdin -z` 的事务，同时校验已有值与新引用空位。结束不生成合并提交，不调用分支删除命令。
- Git 的引用事务和配置文件替换是两个步骤。初始化若在创建分支后写入配置失败，已创建的分支可能保留。Git 的切换过程也可能遇到外部并发改动。请先刷新核对分支、标签、文件和本仓设置，避免直接重复执行。程序不会自动清理或强制回退。

## 复测

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-operations --test refs -- --test-threads 1 gitflow::
.\scripts\gitflow-smoke.ps1 -RustExe .\target\release\revgrove.exe
```

测试只使用临时仓库、独立 Windows 桌面及本机 `file` 协议。远程地址指向不存在的本地目录，通过断言检查预置的远程跟踪记录始终不变。证据写入 `.local/gitflow-smoke/<运行编号>/results.json`。
