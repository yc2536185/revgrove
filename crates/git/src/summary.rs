use std::io::BufRead;

use crate::{CancelToken, Error, FileIdentity, Repository, Result, is_oid, line, process};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub branch: Option<String>,
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub dirty: bool,
    pub conflicts: usize,
}

impl Repository {
    /// Fast path for a previously opened, conventional .git directory.
    /// A linked checkout has a separate gitfile which can be redirected,
    /// so callers must resolve those again before reusing their summaries.
    pub fn same_standard_worktree_dirs(&self) -> bool {
        !self.bare
            && self.git_dir == self.root.join(".git")
            && self.common_dir == self.git_dir
            && self.folders.as_ref().is_some_and(|ids| {
                FileIdentity::read(&self.root).ok() == Some(ids[0])
                    && FileIdentity::read(&self.git_dir).ok() == Some(ids[1])
            })
    }

    /// A single status process for inactive tabs. Avoid rename detection, file
    /// allocations and expansion of untracked directories. A bare repository
    /// reports only HEAD and branch, since it has no working tree.
    pub fn summary(&self, cancel: &CancelToken) -> Result<Summary> {
        if self.bare {
            let current = self.git.open(&self.root, cancel)?;
            return Ok(Summary {
                branch: current.branch,
                head: current.head,
                ..Summary::default()
            });
        }
        let mut cmd = self.command("status");
        cmd.args([
            "--porcelain=v2",
            "-z",
            "--branch",
            "--ahead-behind",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
        ]);
        process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut result = Summary::default();
            let mut field = Vec::new();
            loop {
                cancel.check()?;
                field.clear();
                if reader.read_until(0, &mut field)? == 0 {
                    break;
                }
                if field.pop() != Some(0) {
                    return Err(Error::invalid("truncated status summary"));
                }
                if let Some(header) = field.strip_prefix(b"# branch.") {
                    result.parse_header(line(header)?)?;
                } else if field.starts_with(b"u ") {
                    result.dirty = true;
                    result.conflicts += 1;
                } else if matches!(field.first(), Some(b'1' | b'2' | b'?')) {
                    result.dirty = true;
                }
            }
            Ok(result)
        })
    }
}

impl Summary {
    fn parse_header(&mut self, header: &str) -> Result<()> {
        let Some((name, data)) = header.split_once(' ') else {
            return Err(Error::invalid("branch header"));
        };
        match name {
            "oid" if data == "(initial)" => {}
            "oid" if is_oid(data) => self.head = Some(data.to_owned()),
            "oid" => return Err(Error::invalid("branch ID")),
            "head" if !matches!(data, "(detached)" | "(unknown)") => {
                self.branch = Some(data.to_owned())
            }
            "upstream" => self.upstream = Some(data.to_owned()),
            "ab" => {
                let (ahead, behind) = data
                    .split_once(" -")
                    .ok_or_else(|| Error::invalid("branch divergence"))?;
                self.ahead = ahead.parse().map_err(|_| Error::invalid("ahead count"))?;
                self.behind = behind.parse().map_err(|_| Error::invalid("behind count"))?;
            }
            _ => {}
        }
        Ok(())
    }
}
