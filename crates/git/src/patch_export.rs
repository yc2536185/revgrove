//! Export literal repository paths and exact Git patch bytes. A rename
//! becomes deletion + addition so independent path validation and reverse
//! application do not depend on Git's similarity heuristic.

use crate::{
    CancelToken, Change, DiffTarget, Error, ErrorKind, Repository, Result, capture, git_path,
    preview::{file_path, worktree_meta},
    process::{MAX_CAPTURE, run},
    run_operation,
};
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

fn invalid(msg: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, msg)
}

fn append_patch(
    command: &mut Command,
    codes: &[i32],
    cancel: &CancelToken,
    output: &mut Vec<u8>,
) -> Result<()> {
    run(command, cancel, codes, false, |reader, _| {
        let budget = MAX_CAPTURE.saturating_sub(output.len());
        reader.take(budget as u64 + 1).read_to_end(output)?;
        if output.len() > MAX_CAPTURE {
            return Err(Error::new(
                ErrorKind::OutputLimit,
                "补丁超过 64 MiB，请缩小导出范围",
            ));
        }
        Ok(())
    })
}

fn on_disk(path: &Path) -> Result<String> {
    let name = path.to_str().ok_or_else(|| invalid("文件路径不是 UTF-8"))?;
    Ok(if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name.to_owned()
    })
}

impl Repository {
    /// Always export the original, unfiltered patch, independent of display
    /// preferences. The caller must supply an explicit nonempty selection.
    /// Worktree selections can include explicitly selected untracked files.
    pub fn export_patch(
        &self,
        target: &DiffTarget,
        changes: &[Change],
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        cancel.check()?;
        if changes.is_empty() {
            return Err(invalid("请先选择要导出的文件"));
        }
        let target = match target {
            DiffTarget::Commit(id) => DiffTarget::Commit(self.commit_id(id, cancel)?),
            DiffTarget::Range(a, b) => {
                DiffTarget::Range(self.commit_id(a, cancel)?, self.commit_id(b, cancel)?)
            }
            other => {
                self.require_checkout()?;
                other.clone()
            }
        };
        let local = matches!(target, DiffTarget::Worktree | DiffTarget::Untracked);
        let mut tracked = BTreeSet::new();
        let mut untracked = BTreeSet::new();
        for change in changes {
            file_path(&change.path)?;
            if change.is_conflicted() {
                return Err(invalid("请先解决冲突再导出双向补丁"));
            }
            if change.is_untracked() {
                if !local || !untracked.insert(change.path.clone()) {
                    return Err(invalid("未跟踪文件范围无效"));
                }
                continue;
            }
            if target == DiffTarget::Untracked {
                return Err(invalid("该选择不全是未跟踪文件"));
            }
            if !tracked.insert(change.path.clone()) {
                return Err(invalid("文件选择含重复路径"));
            }
            let kind = if target == DiffTarget::Worktree {
                change.worktree
            } else {
                change.index
            };
            if kind == 'R' {
                let old = change
                    .old_path
                    .as_ref()
                    .ok_or_else(|| invalid("重命名缺少原路径"))?;
                file_path(old)?;
                if !tracked.insert(old.clone()) {
                    return Err(invalid("重命名与其他路径重叠"));
                }
            }
        }
        if !tracked.is_disjoint(&untracked) {
            return Err(invalid("存在同名的已跟踪和未跟踪文件"));
        }
        if local {
            let mut input = vec![];
            for path in tracked.iter().chain(&untracked) {
                if worktree_meta(&self.root, path)?.is_none() && untracked.contains(path) {
                    return Err(invalid("所选未跟踪文件已经消失"));
                }
                input.extend(on_disk(path)?.as_bytes());
                input.push(0);
            }
            let mut cmd = self.command("check-attr");
            cmd.args(["--stdin", "-z", "filter", "working-tree-encoding", "ident"]);
            let output = run_operation(&mut cmd, Some(&input), cancel)?;
            let fields = output.split(|&b| b == 0).collect::<Vec<_>>();
            if fields.len() != (tracked.len() + untracked.len()) * 9 + 1
                || fields
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .any(|row| !matches!(row[2], b"unset" | b"unspecified"))
            {
                return Err(invalid(
                    "工作区文件有外部过滤器、编码转换或标识替换，不能直接导出",
                ));
            }
        }

        let mut patch = vec![];
        let mut group = Vec::<&Path>::new();
        let mut size = 0;
        // Git diff does not accept pathspecs on stdin. Keep the literal
        // argument vectors under Windows' command-line limit.
        let append = |group: &[&Path], all: &mut Vec<u8>| -> Result<()> {
            let mut cmd = self.export_command(&target);
            cmd.arg("--").args(group);
            let from = all.len();
            append_patch(&mut cmd, &[0], cancel, all)?;
            let paths = group.iter().map(|p| p.to_path_buf()).collect();
            self.verify_export_scope(&all[from..], &paths, cancel)
        };
        for path in &tracked {
            let cost = path.as_os_str().len() + 3;
            if size + cost > 16000 && !group.is_empty() {
                append(&group, &mut patch)?;
                group.clear();
                size = 0;
            }
            group.push(path);
            size += cost;
        }
        if !group.is_empty() {
            append(&group, &mut patch)?;
        }
        for path in &untracked {
            cancel.check()?;
            let mut names = self.command("ls-files");
            names
                .args(["--others", "--exclude-standard", "-z", "--"])
                .arg(path);
            let rows = capture(&mut names, cancel, &[0])?;
            if rows.strip_suffix(b"\0") != Some(on_disk(path)?.as_bytes()) {
                return Err(invalid("未跟踪文件状态或路径已变化，请刷新"));
            }
            let mut cmd = self.export_command(&DiffTarget::Untracked);
            cmd.args(["--", "/dev/null"]);
            if path == Path::new("-") {
                cmd.arg("./-");
            } else {
                cmd.arg(path);
            }
            let from = patch.len();
            append_patch(&mut cmd, &[0, 1], cancel, &mut patch)?;
            self.verify_export_scope(&patch[from..], &BTreeSet::from([path.clone()]), cancel)?;
        }
        Ok(patch)
    }

    fn export_command(&self, target: &DiffTarget) -> Command {
        let mut cmd = if matches!(target, DiffTarget::Commit(_)) {
            self.command("diff-tree")
        } else {
            self.command("diff")
        };
        if *target == DiffTarget::Untracked {
            cmd.arg("--no-index");
        }
        cmd.args([
            "--patch",
            "--binary",
            "--full-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=3",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
        ]);
        match target {
            DiffTarget::Commit(id) => {
                cmd.args([
                    "-r",
                    "--root",
                    "--diff-merges=first-parent",
                    "--no-commit-id",
                    id,
                ]);
            }
            DiffTarget::Range(a, b) => {
                cmd.args([a, b]);
            }
            DiffTarget::Staged => {
                cmd.arg("--cached");
            }
            DiffTarget::Worktree | DiffTarget::Untracked => {}
        }
        cmd
    }

    /// A directory-shaped pathspec or a stale local selection must never
    /// silently export siblings or omit files expected by the caller.
    fn verify_export_scope(
        &self,
        data: &[u8],
        expected: &BTreeSet<PathBuf>,
        cancel: &CancelToken,
    ) -> Result<()> {
        if data.is_empty() {
            return Err(invalid("所选文件没有可导出的差异"));
        }
        let mut cmd = self.command("apply");
        cmd.args(["--numstat", "-z", "--binary", "-p1", "-"]);
        let rows = run_operation(&mut cmd, Some(data), cancel)?;
        let mut names = BTreeSet::new();
        for row in rows.split(|&b| b == 0).filter(|row| !row.is_empty()) {
            let name = row
                .splitn(3, |&b| b == b'\t')
                .nth(2)
                .ok_or_else(|| Error::invalid("patch path"))?;
            names.insert(git_path(name)?);
        }
        if &names != expected {
            return Err(invalid("导出路径与选择不一致，请刷新后重试"));
        }
        Ok(())
    }
}
