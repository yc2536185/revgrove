# 仓库设置与本地忽略

从“Git 操作”打开“仓库设置”。新建仓库尚无提交时也可以填写提交姓名与邮箱。先点“预览本仓修改”，核对变化和目标，再点“确认保存”。

**本仓库的全部工作树共享公共 Git 目录中的 `config` 和 `info/exclude`。** 在普通主工作树中，这两个文件分别是 `.git/config` 与 `.git/info/exclude`。面板显示本地直接设置和 Git 解析的生效值及其作用域，能区分系统、用户全局、仓库、工作树和命令级来源。启用 `extensions.worktreeConfig` 后，单独的 `config.worktree` 仍可覆盖此处的修改。提交作者还可能受 Git 环境变量影响。

## 允许修改的项目

| 页面 | 配置范围 |
| --- | --- |
| 提交身份 | `user.name`、`user.email`。清空输入或点“恢复继承”只移除本仓覆盖。 |
| 换行 | `core.autocrlf`、`core.eol`、`core.safecrlf`。不会自动检出、转码或重新暂存已有文件。 |
| 拉取与分支 | `pull.ff`、`pull.rebase`、`branch.autoSetupMerge`、`branch.autoSetupRebase`，以及当前已检出分支的 `branch.<name>.rebase`。 |
| 本地忽略 | 查看、添加和按行移除 `info/exclude` 中的普通规则。不会写入项目的 `.gitignore` 或全局忽略文件。 |

上游关联使用[同步面板](sync.md)。应用的拉取按钮仍仅允许快进或仅抓取。这里保存的 Git 默认策略不会放宽同步面板的操作限制。

配置查询由固定枚举生成键名，分支名称在构造查询时转义。不会枚举凭据助手、HTTP 代理、签名密钥、别名、任意命令或任意其他配置值。格式不受支持的值会隐藏。重复的本地键需要单独核对，不做批量覆盖。设置页不会修改全局、系统、包含文件或工作树专用配置。

写入前重新检查仓库、当前提交、配置文件身份和白名单快照。Git 在同一目录的受保护临时副本中处理选定键，回读一致后再替换原配置。已有外部锁、目录替换、硬链接或过期预览会阻止写入。直接配置文件上限为 2 MiB，白名单查询结果上限为 64 KiB。

## 本地忽略

在“本地修改”中右键未跟踪普通文件，可打开已预填规则的忽略页。预填规则以 `/` 锚定仓库根目录，并转义方括号等通配字符。预览不会创建目录或写入文件。确认后规则同样对其他关联工作树生效。忽略不删除文件，也不会停止跟踪索引中的文件。

单个忽略文件最多 256 KiB，列表最多展示 256 条普通规则。注释、否定规则、特殊格式或不能安全显示的行不提供直接编辑，更新时保留原始字节。移除按原行号和原内容匹配，其他程序在确认前追加或移动规则后必须重新预览。

## 复测

```powershell
. .\scripts\env.ps1
cargo test --locked --offline -p revgrove-operations --test refs repository_settings::
.\scripts\repository-settings-smoke.ps1 -RustExe .\target\release\revgrove.exe
```

界面测试使用程序副本、新建空仓库、独立 Git 配置和私有桌面，输出位置为 `.local/settings-smoke/<本轮目录>`。
