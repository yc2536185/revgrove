# 参考仓库全历史 Diff

在源码根目录运行。$original 指向本机只读的 SourceGit v2026.26 仓库。$target 指向含 toolchain.json 和发布程序的独立构建目录。

```powershell
.\scripts\reference-history\run.ps1 -Original $original -BuildRoot $target -FullDiff
```

脚本从固定版本创建独立本地克隆，链接 revgrove_git、revgrove_graph 和 revgrove_diff，验证提交顺序、父子关系、跨页图线与第一父提交的差异。正式对照需用两个独立构建分别运行，并给 reference-history/verify.ps1 传入两份结果及程序和锁文件摘要。避免把原始 Git 路径、用户配置或运行目录上传。
