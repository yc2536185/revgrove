# 宽提交图验证

宽图验证覆盖多条分支、跨页父子关系、合并与取消。使用一份独立的构建目录，按同一工具链和输入分组。图算法的耗时不包含 Git 查询或 GPU 绘制。

```powershell
. .\scripts\env.ps1
cargo test --offline --locked --release -p revgrove-graph --lib
$env:REVGROVE_GRAPH_REPEAT='5'
cargo test --offline --locked --release -p revgrove-graph --test wide_history -- --ignored --nocapture
```

在窗口中另行执行 history 和 history-wide 场景，检查分页接缝、缩放和选中行。程序版本、输入和环境不同的结果应分别记录。参见[提交图](graph.md)。
