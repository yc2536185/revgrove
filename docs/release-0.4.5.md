# RevGrove v0.4.5 更新、安装与回退

本版适用于 Windows x64，重点改进网络共享目录中的检出可靠性、分支切换和提交图双击操作。

## 主要变化

- 在提交图中双击节点或摘要时，优先切换到指向该提交的本地分支。若有多个普通分支，先列出匹配项，由你选择。已有分支被其他工作树使用时，核对工作树归属后打开对应标签。
- 仅在没有匹配的本地分支时新建 `head-` 加前 12 位提交 ID 的临时分支。工作区有未提交改动时保留原检出。双击远程分支仍会建立本地跟踪分支。
- 侧栏的本地分支树在每一层优先显示文件夹。工作树列表优先显示检出分组分支的条目。单击工作树只选中，双击或按 Enter 打开。
- 可单独清理符合条件的重复临时分支。先切回其他分支，在分支管理器中选择旧临时分支并查看删除预览。若分支尚未合并，必须有另一条本地分支直接保留同一提交，且临时分支没有被占用、改名、推进或单独配置。详见[本地分支管理](local-refs-and-stashes.md)。
- 共享目录检出减少重复读取，并行核对路径。检查期间显示进度，在 Git 开始写入前可以按 Esc 取消。普通切换不会自动抓取、储藏或强制覆盖文件。

## 遇到检出异常时

Git 可能已经更新 HEAD 和暂存区，但部分文件没有写入。即使退出码为 0，RevGrove 也会检查 Git 的错误输出，并在确认成功前核对受影响路径中应出现或移除的文件。

若看到检出不完整的提示，请先刷新并核对当前分支、提交和工作区差异。保留本地编辑，确认缺失路径的情况后再处理。程序不会自动重试或回退检出。此项检查不能发现所有内容损坏，也不会替代备份。

## 安装与升级

1. 下载 `RevGrove-v0.4.5-win-x64.zip` 和同名的 `.sha256` 文件，执行下列命令核对校验值。
2. 关闭正在运行的 RevGrove，备份已有会话和工作空间。将完整 ZIP 解压到新目录，保留旧版目录。准备好可信的 Git for Windows。
3. 运行 `RevGrove-win-x64\revgrove.exe`。可以先用 `demo.cmd` 查看演示仓库，或用 `read-only.cmd` 以只读方式查看真实仓库。

```powershell
$zip = '.\RevGrove-v0.4.5-win-x64.zip'
$expected = ((Get-Content -LiteralPath "$zip.sha256" -Raw).Trim() -split '\s+')[0]
if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ine $expected) {
    throw '校验失败，请勿解压运行。'
}
```

便携包未签名。请从可信的发布页面取得文件，校验值可用于检查下载内容的一致性。

## 会话与回退

从 RevGrove v0.4.4 升级时默认沿用 `%LOCALAPPDATA%\RevGrove`。要隔离试用，请在单独的 PowerShell 窗口中切换到解压后的程序目录并运行下列命令。

```powershell
$env:REVGROVE_DATA_DIR = Join-Path $env:TEMP ([guid]::NewGuid().ToString('N'))
.\revgrove.exe --demo
```

RevGrove 不会自动接管前身应用的默认配置。可显式导入工作空间备份，支持 SourceGitRust.Workspaces 格式和原版 SourceGit 仓库清单。参阅[工作空间](workspace-transfer.md)与[旧会话兼容](legacy-checkout.md)。

需要回退时，关闭程序，使用保留的旧版和升级前的会话备份。更换程序版本不会撤销 Git 操作。

[双击操作](double-click.md) · [分支检出与检查范围](checkout-performance.md) · [功能对照](parity-0.4.5.md)
