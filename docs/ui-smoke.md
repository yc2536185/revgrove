# 中文与长路径窗口验证

使用私有桌面和新建临时仓库，检查客户端创建窗口、读取更改、暂存及提交。脚本不使用真实业务仓库，结束后应复核退出码、提交信息、索引和工作区内容。

```powershell
.\scripts\ui-smoke.ps1 -RustExe .\target\release\revgrove.exe -LongPath -CommitMessage
```

生成的路径和运行记录保存在本地。定向键盘消息不能覆盖实体输入法的候选窗口、读屏器和跨屏 DPI 变化。完整环境说明见[窗口验证](windows-acceptance.md)。
