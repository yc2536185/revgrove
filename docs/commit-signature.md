# H02 提交签名详情与离线核验

打开历史提交的“详情”，查看提交 ID 一行的签名状态。只读窗口支持同样的检查。

| 显示 | 含义 |
|---|---|
| 未签名 | 本地原始提交中没有顶层 `gpgsig` 或 `gpgsig-sha256` 字段。 |
| OpenPGP、X.509、SSH · 尚未核验 | 检测到了对应格式的签名头，还没有对签名作出判断。 |
| 有签名头 · 格式未知 / 多个签名头 | 不能明确识别签名格式或存在多个签名头。应用不会自行选择。 |
| 无法读取签名状态 | 未能读取或解析原始提交。无法从中判断是否签名。 |
| SSH · 签名匹配 | 系统 OpenSSH 确认该提交的签名和本次提供的公钥匹配。未核实姓名、邮箱、身份、密钥归属、有效期或吊销状态。 |
| SSH · 核验失败 | OpenSSH 拒绝核验，或签名块缺少结束标记。可能是公钥不匹配、内容改变或签名格式有误。 |

## 手动核验 SSH

1. 先从已经核实的来源取得签名者的单条 OpenSSH 公钥。不要输入私钥、允许签名者配置或公钥文件路径。
2. 在“SSH · 尚未核验”旁点击“核验…”。核对完整提交 ID，填入一行公钥，再点击“核验签名”。支持普通的 Ed25519、RSA 和 NIST P-256、P-384、P-521 ECDSA 公钥。应用从输入取出算法和公钥数据，忽略尾注。
3. 查看核验结果。修改输入后撤销原结果。“返回详情”清除输入，保留这次结果的摘要。切换提交、关闭详情或重新打开核验页后，需要重新提供公钥。公钥和核验结果不写入应用设置。

如果系统 OpenSSH 不可用、输入不符合要求、对象无法复核或签名不支持，会保留“尚未核验”并显示原因。本次没有引入 OpenPGP 或 X.509 的密钥环、证书链、信任评估或联机取钥功能。

## 与原版对照

原版 `v2026.26` 的 `src/ViewModels/CommitDetail.cs` 调用 `src/Commands/QueryCommitSignInfo.cs`，通过 Git 的 `%G?`、`%GS`、`%GK` 读取签名结果、签名人和密钥。`src/Models/CommitSignInfo.cs` 区分信任未知、密钥过期、撤销及无法检查等结果。Rust 版不在打开详情时触发 Git 签名验证器。

- `crates/git/src/commit_signature.rs` 读取固定完整 ID 的原始提交对象，禁用替换对象和按需抓取。只读顶层头字段，跳过合并标签的折叠行及提交正文。签名格式来自头部标记，不能据此判断签名是否有效。
- `crates/git/src/commit_signature/ssh.rs` 在用户点击后重新读取提交，通过 `git hash-object -t commit --no-filters --stdin` 复核对象 ID。移除正确格式的单一 SSH 签名字段，保持其他字节完整。按本地 Git 读取上限处理对象，签名头上限 128 KiB，公钥输入上限 16 KiB。
- 程序使用 Windows 系统目录下的 `OpenSSH\ssh-keygen.exe`，不搜索 PATH 或仓库。只执行 `-Y verify`，命名空间固定为 `git`，临时允许签名者文件里仅包含本次公钥和固定占位名称。该名称与作者、提交者无关。签名和临时公钥通过独立目录中的两个只读共享文件传递，提交原文通过管道传递。验证器使用隔离环境，结束时清理临时目录。未使用仓库的 `gpg.program`、`gpg.ssh.program` 或信任配置。
- `app/src/commit_signature.rs` 将核验请求绑定到标签页、完整提交 ID 和当前输入。取消、关闭或切换提交后丢弃迟到的结果。不把公钥、签名或外部工具原始输出传递给日志。

## 复测

```powershell
. .\scripts\env.ps1
cargo test --release --locked --offline -j 1 -p revgrove-git --lib --test revision commit_signature
cargo build --release --locked --offline -j 1 -p revgrove
.\scripts\commit-signature-smoke.ps1 -RustExe .\target\release\revgrove.exe
.\scripts\commit-info-smoke.ps1 -RustExe .\target\release\revgrove.exe
```

专用脚本要求 Windows 自带的 OpenSSH 客户端，使用临时目录、一次性 Ed25519 密钥和私有桌面。签名后立即删除测试密钥文件，窗口只接收公钥文本，不读写系统剪贴板。
