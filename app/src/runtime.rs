//! One client choice per process. Open repositories and all future tabs keep
//! using the same executable until a restart. Never change the user's PATH.
use revgrove_git::{CancelToken, Git};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

static CLIENT: OnceLock<Git> = OnceLock::new();
pub fn configure(path: Option<&Path>) {
    CLIENT.get_or_init(|| path.map_or_else(Git::default, Git::new));
}
pub fn git() -> &'static Git {
    CLIENT.get_or_init(Git::default)
}

pub fn validate(text: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(text.trim().trim_matches('"'));
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return Err("请选择 Git 程序文件".into());
    };
    if !path.is_absolute() {
        return Err("需要 Git 程序的完整路径".into());
    }
    let expected = if cfg!(windows) { "git.exe" } else { "git" };
    if !name.eq_ignore_ascii_case(expected) {
        return Err(format!("请选择 {expected} 文件"));
    }
    Ok(path)
}
pub fn verify(client: &Git, cancel: &CancelToken) -> Result<String, String> {
    let version = client.version(cancel).map_err(|e| e.to_string())?;
    let numeric = version
        .strip_prefix("git version ")
        .and_then(|s| s.split_whitespace().next())
        .ok_or("程序没有返回可识别的 Git 版本")?;
    let mut parts = numeric.split('.');
    let (Some(major), Some(minor)) = (
        parts.next().and_then(|s| s.parse::<u16>().ok()),
        parts.next().and_then(|s| s.parse::<u16>().ok()),
    ) else {
        return Err("Git 版本格式无效".into());
    };
    Ok(if (major, minor) < (2, 38) {
        format!("{version} · 版本较早，部分操作可能不可用")
    } else {
        version
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_requires_an_absolute_git_program_and_keeps_spaces() {
        let path = if cfg!(windows) {
            r#"C:\Program Files\Git\cmd\git.exe"#
        } else {
            "/usr/local/my tools/git"
        };
        assert_eq!(validate(&format!("\"{path}\"")).unwrap(), Path::new(path));
        for invalid in [
            "",
            "git",
            "git.exe",
            "git.exe --version",
            "../git",
            "C:/bad/proxy.exe",
            "/usr/bin/other",
        ] {
            assert!(validate(invalid).is_err());
        }
    }
}
