//! Explicit commit-draft context. Never include a worktree path, branch,
//! commit draft, untracked item or unstaged file contents in the request.
use crate::{CancelToken, Error, ErrorKind, Repository, Result, process};
use std::io::Read;

fn invalid(note: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, note)
}
pub const LIMIT: usize = 32 * 1024;

impl Repository {
    /// Read only the index compared to HEAD. Callers also bind the result to
    /// an IndexSnapshot and show the exact request before dispatch.
    pub fn draft_input(&self, patch: bool, cancel: &CancelToken) -> Result<String> {
        if self.bare {
            return Err(invalid("裸仓库没有暂存区"));
        }
        let mut cmd = self.command("diff");
        cmd.args([
            "--cached",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-relative",
            "--ignore-submodules=none",
            "--submodule=short",
        ]);
        if patch {
            cmd.args(["--unified=1", "--src-prefix=a/", "--dst-prefix=b/"]);
        } else {
            cmd.args(["--name-status", "-z"]);
        }
        cmd.arg("--");
        let raw = process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut bytes = Vec::new();
            reader.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > LIMIT {
                return Err(invalid("暂存内容超过 32 KiB，请缩小范围或仅使用文件列表"));
            }
            Ok(bytes)
        })?;
        if raw.is_empty() {
            return Err(invalid("暂存区没有可用的变更"));
        }
        let text =
            String::from_utf8(raw).map_err(|_| invalid("暂存内容不是 UTF-8，请仅使用文件列表"))?;
        if patch { Ok(text) } else { file_list(&text) }
    }
}
fn file_list(text: &str) -> Result<String> {
    if !text.ends_with('\0') {
        return Err(invalid("暂存文件列表不完整"));
    }
    let mut parts = text.split_terminator('\0');
    let mut list = String::new();
    while let Some(kind) = parts.next() {
        let name = parts.next().ok_or_else(|| invalid("暂存文件列表不完整"))?;
        if name.is_empty()
            || name.chars().any(char::is_control)
            || !matches!(kind, "M" | "A" | "D" | "T")
        {
            return Err(invalid("有冲突、特殊状态或文件名无法完整显示"));
        }
        list.push_str(kind);
        list.push_str("  ");
        list.push_str(name);
        list.push('\n');
    }
    Ok(list)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staged_paths_are_pairs_without_hidden_fields() {
        assert_eq!(
            file_list("A\0中文 文件\0D\0old\0").unwrap(),
            "A  中文 文件\nD  old\n"
        );
        for bad in [
            "M\0a",
            "M\0",
            "U\0a\0",
            "M\0a\nb\0",
            "M\0\0",
            "R100\0a\0b\0",
        ] {
            assert!(file_list(bad).is_err(), "{bad:?}");
        }
    }
}
