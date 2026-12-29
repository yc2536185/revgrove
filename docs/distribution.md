# 便携包与本地检查

从源码根目录运行。使用实际取得的独立校验值代替示例中的 $expected。开发版没有代码签名，SHA-256 可用于核对文件一致性。

```powershell
.\scripts\build.ps1 -Offline -Test -Lint -Package -Jobs 4
$release = '.\dist\v0.4.4'
.\scripts\verify-package.ps1 -Bundle "$release\RevGrove-v0.4.4-win-x64.zip" -ExpectedSha256 $expected -ExpandedRoot "$release\RevGrove-win-x64"
.\scripts\portable-smoke.ps1 -Bundle "$release\RevGrove-v0.4.4-win-x64.zip" -ExpectedSha256 $expected -GitExe (Get-Command git.exe).Source
```

参数 -Separate 允许在 dist/independent 下另行打包。发布准备时，应在独立环境重建并比对两份 ZIP。清单会记录应用名、工具版本、依赖、许可和文件摘要。包内文档使用区分大小写的本地相对链接。运行记录、私有工具、工作目录和用户配置不进入包。

图标由 app/src/brand_icon.rs 生成。仅在有意更新图标设计后，运行 `.\scripts\brand-assets.ps1 -Exe $exe -Update` 同步 assets。普通打包会校验已提交资产与 EXE 内资源是否一致。默认校验不会改写资产。

公开发行前请单独核对代码和图标的授权范围、第三方声明、签名和发布身份。见[来源与许可](../NOTICE.md)。
