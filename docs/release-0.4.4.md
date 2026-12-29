# RevGrove 使用指南

本地准备版本沿用前身 0.4.4 的功能基线，版本号不表示已经对外发行。安装与升级时将完整便携包解压到单独目录。使用可信的 Git for Windows，先在只读模式下打开熟悉的仓库。

## 首次运行

RevGrove 使用独立的会话目录和应用标识。可在进程中指定专门的测试配置目录。

```powershell
$env:REVGROVE_DATA_DIR = Join-Path $env:TEMP ([guid]::NewGuid().ToString('N'))
.\revgrove.exe --demo
```

主程序不会在启动时读写旧版的默认会话。需要转移仓库列表时可导入已有的工作空间备份。新导出格式为 RevGrove.Workspaces，显式导入兼容前身的 SourceGitRust.Workspaces 格式和原版 SourceGit 的仓库清单。详细限制见[工作空间](workspace-transfer.md)和[旧会话兼容](legacy-checkout.md)。

## 日常操作

- 单击工作树只选中。双击或按 Enter 打开检出，同一工作树只需一个标签。
- 双击本地分支会核对引用、占用和文件范围。工作区干净时可直接切换。若要预先查看范围，使用分支管理器的预览。存在可能被覆盖的修改时先处理冲突。
- 双击远程分支建立同名本地跟踪分支。双击提交摘要或节点建立 head- 加提交 ID 前 12 位的分支。有未提交修改时仅创建并保留当前检出。详见[双击操作](double-click.md)。
- Ctrl+E 使用选定的文件管理器。F12 回到选中的提交。Ctrl+Alt+Page Up / Down 浏览当前列表中可见的相邻文件。

回退时关闭程序，恢复旧版程序及其独立的会话副本。替换程序不会撤销 Git 操作。
