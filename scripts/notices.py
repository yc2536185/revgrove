"""Create an offline, target-filtered dependency inventory from cargo metadata."""
import json
import subprocess
from pathlib import Path

metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
     "--filter-platform", "x86_64-pc-windows-msvc"]))
root = Path(metadata["workspace_root"])
out = root / "docs" / "THIRD-PARTY.md"
lines = [
    "# 第三方依赖与参考来源", "",
    "RevGrove 独立维护，与 SourceGit 官方无隶属关系。参考 sourcegit-org/sourcegit v2026.26 的行为和算法，版权及许可见 SourceGit-LICENSE。",
    "输入控件基于 GPUI 0.3.0 的 examples/input.rs 改编。已修改焦点处理、快捷键、尺寸、颜色和应用接口。Apache-2.0 许可全文见 GPUI-LICENSE-APACHE。",
    "seahash 4.1.0 的 MIT 文本取自仅补充 LICENSE 的后续提交。详细来源见根目录 NOTICE.md 和源码中的 docs/third-party/sources.json。",
    "", "下表来自 Cargo.lock 与 Windows x64 的 Cargo 依赖解析，包括构建和开发依赖。公开分发前应按实际链接内容复查每项声明与授权。", "",
    "| Crate | 版本 | 声明的许可 |", "| --- | --- | --- |"]
for package in sorted(metadata["packages"],key=lambda p:(p["name"],p["version"])):
    if not package["source"]:
        continue
    name, version = package["name"], package["version"]
    license = package["license"] or "见上游仓库"
    lines.append(f"| [{name}](https://crates.io/crates/{name}/{version}) | {version} | {license} |")
out.write_text("\n".join(lines)+"\n",encoding="utf8",newline="\n")
