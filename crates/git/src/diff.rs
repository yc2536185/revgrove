use std::path::{Component, Path};
use std::process::Command;

use crate::{
    CancelToken, Change, DiffTarget, Error, ErrorKind, Repository, Result, capture, git_path,
    is_oid, line,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffOptions {
    pub unified: usize,
    /// Use the same -b and --ignore-blank-lines combination as SourceGit.
    pub ignore_whitespace: bool,
    pub ignore_cr_at_eol: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            unified: 3,
            ignore_whitespace: false,
            ignore_cr_at_eol: false,
        }
    }
}

impl DiffOptions {
    pub(crate) fn patch_args(&self, cmd: &mut Command) {
        cmd.args([
            "--patch",
            "--full-index",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
        ]);
        cmd.arg(format!("--unified={}", self.unified));
        if self.ignore_whitespace {
            cmd.args(["--ignore-space-change", "--ignore-blank-lines"]);
        }
        if self.ignore_cr_at_eol {
            cmd.arg("--ignore-cr-at-eol");
        }
    }
}

pub(crate) fn validate_file_path(name: &Path) -> Result<()> {
    if name.as_os_str().is_empty()
        || name
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Expected a repository-relative file path",
        ));
    }
    Ok(())
}

impl Repository {
    /// A direct switch still vetoes unmerged, assume-unchanged and
    /// skip-worktree entries anywhere in the index. Stream the flag/name
    /// rows without materializing a second full list of modes and OIDs.
    /// A confirmation shown to the user needs a separate full snapshot.
    pub fn checkout_index_count(&self, cancel: &CancelToken) -> Result<usize> {
        use std::io::{BufRead, Read};
        self.require_checkout()?;
        let mut cmd = self.command("ls-files");
        cmd.args(["-v", "-z"]);
        crate::process::run(&mut cmd, cancel, &[0], false, |stdout, _| {
            let mut count = 0;
            let mut row = Vec::new();
            loop {
                cancel.check()?;
                row.clear();
                if stdout.by_ref().take(1024 * 1024).read_until(0, &mut row)? == 0 {
                    break;
                }
                if row.len() < 4 || !row.ends_with(&[0]) {
                    return Err(Error::invalid("incomplete index record"));
                }
                if !row.starts_with(b"H ") {
                    return Err(Error::new(
                        ErrorKind::InvalidInput,
                        "存在冲突或隐藏修改的索引标识，不能可靠核对文件范围",
                    ));
                }
                count += 1;
            }
            Ok(count)
        })
    }

    /// A clean direct switch needs a fresh tracked/untracked decision, not
    /// a per-file listing under every unrelated untracked directory. The
    /// caller independently checks every destination, including ignored files.
    pub fn checkout_status(&self, cancel: &CancelToken) -> Result<Vec<Change>> {
        self.require_checkout()?;
        let mut cmd = self.command("status");
        cmd.env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .args([
                "--porcelain=v2",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=none",
                "--no-renames",
            ]);
        parse_status(&capture(&mut cmd, cancel, &[0])?, cancel)
    }

    pub fn status(&self, cancel: &CancelToken) -> Result<Vec<Change>> {
        self.require_checkout()?;
        let mut cmd = self.command("status");
        cmd.args([
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
            "--renames",
        ]);
        parse_status(&capture(&mut cmd, cancel, &[0])?, cancel)
    }

    pub fn changes(&self, target: &DiffTarget, cancel: &CancelToken) -> Result<Vec<Change>> {
        match target {
            DiffTarget::Untracked | DiffTarget::Staged | DiffTarget::Worktree => {
                // Keep both XY codes for mixed changes and unmerged entries.
                let mut files = self.status(cancel)?;
                files.retain(|item| match target {
                    DiffTarget::Untracked => item.is_untracked(),
                    DiffTarget::Worktree => !item.is_untracked() && item.worktree != ' ',
                    _ => !item.is_untracked() && item.index != ' ',
                });
                Ok(files)
            }
            _ => {
                let mut cmd = self.diff_command(target, None, cancel)?;
                cmd.arg("--");
                parse_names(&capture(&mut cmd, cancel, &[0])?, cancel)
            }
        }
    }

    /// Raw Git patch bytes, including binary markers and original line endings.
    pub fn diff(
        &self,
        target: &DiffTarget,
        path: Option<&Path>,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        self.diff_with_options(target, path, &DiffOptions::default(), cancel)
    }

    pub fn diff_with_options(
        &self,
        target: &DiffTarget,
        path: Option<&Path>,
        options: &DiffOptions,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        self.diff_paths(target, path, None, options, cancel)
    }

    /// Include both paths so a selected rename is shown as a rename instead
    /// of a file addition. The UI can pass the same Change returned by status.
    pub fn diff_change(
        &self,
        target: &DiffTarget,
        change: &Change,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        self.diff_change_with_options(target, change, &DiffOptions::default(), cancel)
    }

    /// A filtered patch is for display only. Always re-read an unfiltered
    /// patch before selecting changes for a write operation.
    pub fn diff_change_with_options(
        &self,
        target: &DiffTarget,
        change: &Change,
        options: &DiffOptions,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        let old = match target {
            DiffTarget::Worktree if !matches!(change.worktree, 'R' | 'C') => None,
            DiffTarget::Untracked => None,
            _ => change.old_path.as_deref(),
        };
        self.diff_paths(target, Some(&change.path), old, options, cancel)
    }

    fn diff_paths(
        &self,
        target: &DiffTarget,
        path: Option<&Path>,
        old: Option<&Path>,
        options: &DiffOptions,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        cancel.check()?;
        for name in [path, old].into_iter().flatten() {
            validate_file_path(name)?;
        }
        let mut cmd = self.diff_command(target, Some(options), cancel)?;
        cmd.arg("--");
        if *target == DiffTarget::Untracked {
            let path = path.ok_or_else(|| {
                Error::new(
                    ErrorKind::InvalidInput,
                    "An untracked patch requires a file",
                )
            })?;
            let file = self.root.join(path);
            let parent = file
                .parent()
                .ok_or_else(|| Error::invalid("file parent"))?
                .canonicalize()?;
            if !parent.starts_with(self.root.canonicalize()?) || file.symlink_metadata()?.is_dir() {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Expected a file inside the working tree",
                ));
            }
            cmd.arg("/dev/null");
            if path == Path::new("-") {
                cmd.arg("./-"); // A lone dash means stdin in --no-index mode.
            } else {
                cmd.arg(path);
            }
            // --no-index implies --exit-code. One means a valid difference.
            return capture(&mut cmd, cancel, &[0, 1]);
        }
        cmd.args(old).args(path);
        capture(&mut cmd, cancel, &[0])
    }

    fn diff_command(
        &self,
        target: &DiffTarget,
        options: Option<&DiffOptions>,
        cancel: &CancelToken,
    ) -> Result<Command> {
        let mut cmd = match target {
            DiffTarget::Commit(_) => self.command("diff-tree"),
            _ => self.command("diff"),
        };
        if matches!(
            target,
            DiffTarget::Worktree | DiffTarget::Staged | DiffTarget::Untracked
        ) {
            self.require_checkout()?;
        }
        if *target == DiffTarget::Untracked {
            cmd.arg("--no-index");
        }
        cmd.args([
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--find-renames",
        ]);
        if let Some(options) = options {
            options.patch_args(&mut cmd);
        } else {
            cmd.args(["--name-status", "-z"]);
        }
        match target {
            DiffTarget::Commit(rev) => {
                cmd.args([
                    "-r",
                    "--root",
                    "--diff-merges=first-parent",
                    "--no-commit-id",
                ]);
                cmd.arg(self.commit_id(rev, cancel)?);
            }
            DiffTarget::Range(base, tip) => {
                cmd.arg(self.commit_id(base, cancel)?)
                    .arg(self.commit_id(tip, cancel)?);
            }
            DiffTarget::Staged => {
                cmd.arg("--cached");
            }
            _ => {}
        }
        Ok(cmd)
    }

    pub(crate) fn commit_id(&self, rev: &str, cancel: &CancelToken) -> Result<String> {
        // History and ref selections already carry full IDs. Resolve other
        // caller-supplied revisions before passing them to a diff subcommand.
        if is_oid(rev) {
            return Ok(rev.to_owned());
        }
        if rev.is_empty() || rev.starts_with('-') || rev.contains(['\0', '\n', '\r']) {
            return Err(Error::new(ErrorKind::InvalidInput, "Invalid revision"));
        }
        let mut cmd = self.command("rev-parse");
        cmd.args(["--verify", "--quiet", "--end-of-options"])
            .arg(format!("{rev}^{{commit}}"));
        let bytes = capture(&mut cmd, cancel, &[0, 1])?;
        let oid = line(&bytes)?;
        if !is_oid(oid) {
            return Err(Error::new(
                ErrorKind::InvalidRevision,
                format!("Unknown revision: {rev}"),
            ));
        }
        Ok(oid.to_owned())
    }
}

fn parse_status(bytes: &[u8], cancel: &CancelToken) -> Result<Vec<Change>> {
    let mut files = Vec::new();
    let mut records = bytes.split(|&b| b == 0);
    while let Some(row) = records.next() {
        cancel.check()?;
        // Limit splitting: spaces (including leading ones) are legal path bytes.
        let fields = match row.first() {
            None | Some(b'!' | b'#') => continue,
            Some(b'?') => {
                let path = row
                    .strip_prefix(b"? ")
                    .ok_or_else(|| Error::invalid("untracked path"))?;
                files.push(Change {
                    path: git_path(path)?,
                    old_path: None,
                    index: '?',
                    worktree: '?',
                });
                continue;
            }
            Some(b'1') => 9,
            Some(b'2') => 10,
            Some(b'u') => 11,
            _ => return Err(Error::invalid("status record type")),
        };
        let mut parts = row.splitn(fields, |&b| b == b' ');
        let Some([x, y]) = parts.nth(1) else {
            return Err(Error::invalid("status XY"));
        };
        let name = parts
            .nth(fields - 3)
            .ok_or_else(|| Error::invalid("status path"))?;
        let old_path = if row[0] == b'2' {
            Some(git_path(
                records
                    .next()
                    .ok_or_else(|| Error::invalid("rename source"))?,
            )?)
        } else {
            None
        };
        let status = |b| if b == b'.' { ' ' } else { char::from(b) };
        files.push(Change {
            path: git_path(name)?,
            old_path,
            index: status(*x),
            worktree: status(*y),
        });
    }
    Ok(files)
}

pub(crate) fn parse_names(bytes: &[u8], cancel: &CancelToken) -> Result<Vec<Change>> {
    let mut files = Vec::new();
    let mut records = bytes.split(|&b| b == 0);
    while let Some(status) = records.next() {
        cancel.check()?;
        let Some(&code) = status.first() else {
            continue;
        };
        let mut next_path = || git_path(records.next().ok_or_else(|| Error::invalid("diff path"))?);
        let old_path = if matches!(code, b'R' | b'C') {
            Some(next_path()?)
        } else {
            None
        };
        files.push(Change {
            path: next_path()?,
            old_path,
            index: char::from(code),
            worktree: ' ',
        });
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_survive_nul_framing() {
        let cancel = CancelToken::new();
        let status = b"2 R. N... 100644 100644 100644 abc def R100  new\nfile\0old\tfile\0?  x\0";
        let names = b"R100\0old\tfile\0 new\nfile\0";
        let rows = parse_status(status, &cancel).unwrap();
        assert_eq!(rows[0], parse_names(names, &cancel).unwrap()[0]);
        assert_eq!(rows[1].path, Path::new(" x"));
        assert!(rows[1].is_untracked());
        assert!(parse_names(b"R090\0only-one-path\0", &cancel).is_err());
    }
}
