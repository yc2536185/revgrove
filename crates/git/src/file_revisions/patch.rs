//! Export just the selected tree entries. A path-limited commit diff would
//! also include unrelated occupants of either historical name.
use super::{FileRevision, invalid};
use crate::{
    CancelToken, Error, ErrorKind, PreviewContent, Repository, Result,
    archive::{ExportTarget, safe_component},
    capture, is_oid, line,
    private_repo::Sandbox,
    run_operation,
};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePairEndpoint {
    pub revision: FileRevision,
    pub oid: Option<String>,
    pub mode: Option<String>,
    pub size: u64,
    pub lfs: bool,
}

pub struct FilePairPatch {
    repo: Repository,
    destination: PathBuf,
    target: ExportTarget,
    endpoints: [FilePairEndpoint; 2],
    bytes: Vec<u8>,
    binary: bool,
}

impl FilePairPatch {
    pub fn endpoints(&self) -> &[FilePairEndpoint; 2] {
        &self.endpoints
    }

    pub fn destination(&self) -> &Path {
        &self.destination
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn binary(&self) -> bool {
        self.binary
    }

    /// Publish the exact reviewed bytes to the original directory, with a
    /// second checkout and destination check just before the no-replace link.
    pub fn publish(&self, cancel: &CancelToken) -> Result<()> {
        let recheck = || {
            if destination(&self.repo, &self.destination, cancel)? != self.target {
                return Err(invalid("补丁保存目录已变化，请重新预览"));
            }
            Ok(())
        };
        recheck()?;
        self.target.publish(
            &mut self.bytes.as_slice(),
            self.bytes.len() as u64,
            cancel,
            recheck,
        )
    }
}

fn destination(repo: &Repository, path: &Path, cancel: &CancelToken) -> Result<ExportTarget> {
    cancel.check()?;
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("patch"))
    {
        return Err(invalid("请选择仓库外的新 .patch 文件"));
    }
    if repo.folders.is_none() || !repo.same_checkout(&repo.git().open(&repo.root, cancel)?) {
        return Err(invalid("工作树身份已变化，请重新打开仓库"));
    }
    ExportTarget::mail(repo, path, cancel)
}

struct Source {
    end: FilePairEndpoint,
    path: String,
    bytes: Vec<u8>,
}

impl Source {
    fn read(repo: &Repository, entry: &FileRevision, cancel: &CancelToken) -> Result<Self> {
        let path = entry
            .path
            .to_str()
            .ok_or_else(|| invalid("历史路径不是 UTF-8"))?;
        let path = if cfg!(windows) {
            path.replace('\\', "/")
        } else {
            path.to_owned()
        };
        if path.len() > 4096 || !path.split('/').all(safe_component) {
            return Err(invalid("历史路径过长或包含不能安全应用的名称"));
        }
        let mut end = FilePairEndpoint {
            revision: entry.clone(),
            oid: None,
            mode: None,
            size: 0,
            lfs: false,
        };
        let bytes = match repo.file_revision_snapshot(entry, cancel)? {
            None => Vec::new(),
            Some(file) => {
                end.lfs = file.is_lfs_pointer();
                end.oid = file.oid;
                end.mode = file.mode;
                end.size = file.size;
                let PreviewContent::Bytes(bytes) = file.content else {
                    return Err(Error::new(
                        ErrorKind::OutputLimit,
                        "每端最多导出 16 MiB 的完整文件对象",
                    ));
                };
                if bytes.len() as u64 != end.size || end.oid.is_none() || end.mode.is_none() {
                    return Err(invalid("无法核实完整的历史文件"));
                }
                bytes
            }
        };
        Ok(Self { end, path, bytes })
    }

    /// Populate a fresh index with zero or one literal entry. NUL framing
    /// avoids argument parsing, quoting and worktree conversion entirely.
    fn tree(&self, lab: &Sandbox, cancel: &CancelToken) -> Result<String> {
        lab.run(&["read-tree", "--empty"], cancel)?;
        if let (Some(id), Some(mode)) = (&self.end.oid, &self.end.mode) {
            let object = run_operation(
                lab.local()?
                    .args(["hash-object", "-w", "--no-filters", "--stdin"]),
                Some(&self.bytes),
                cancel,
            )?;
            if line(&object)? != id {
                return Err(invalid("历史内容与所选文件对象 ID 不一致"));
            }
            let entry = format!("{mode} {id}\t{}\0", self.path);
            run_operation(
                lab.local()?
                    .args(["update-index", "--add", "-z", "--index-info"]),
                Some(entry.as_bytes()),
                cancel,
            )?;
            let actual = lab.run(&["ls-files", "--stage", "-z"], cancel)?;
            if actual != format!("{mode} {id} 0\t{}\0", self.path).as_bytes() {
                return Err(invalid("补丁的文件路径、模式或对象发生变化"));
            }
        }
        let tree = lab.run(&["write-tree"], cancel)?;
        let id = line(&tree)?;
        if !is_oid(id) || id.len() != self.end.revision.commit.len() {
            return Err(invalid("无法验证补丁文件树"));
        }
        Ok(id.to_owned())
    }
}

impl Repository {
    /// Build a standard full-index patch from a pair of immutable revisions.
    /// No reader options, worktree files or changes from the surrounding
    /// commits participate. A rename is a removal plus an addition.
    pub fn preview_file_pair_patch(
        &self,
        a: &FileRevision,
        b: &FileRevision,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<FilePairPatch> {
        let target = destination(self, path, cancel)?;
        if a.commit.len() != b.commit.len() || (a.deleted && b.deleted) {
            return Err(invalid("请选择可比较的两个版本，至少一端需有文件"));
        }
        let old = Source::read(self, a, cancel)?;
        let new = Source::read(self, b, cancel)?;
        if !b.deleted && old.path != new.path {
            if !a.deleted
                && (old.path.to_lowercase() == new.path.to_lowercase()
                    || a.path.starts_with(&b.path)
                    || b.path.starts_with(&a.path))
            {
                return Err(invalid("两个历史路径在本机重叠，无法安全生成单文件补丁"));
            }
            let mut check = self.preview_command("ls-tree");
            check.args(["--full-tree", "-z", &a.commit, "--", &new.path]);
            if !capture(&mut check, cancel, &[0])?.is_empty() {
                return Err(invalid("A 版本中目标路径已被占用，无法只导出所选文件"));
            }
        }
        let (bytes, expected) = {
            let lab = Sandbox::file_pair(self, &a.commit, cancel)?;
            let left = old.tree(&lab, cancel)?;
            let right = new.tree(&lab, cancel)?;
            if left == right {
                return Err(invalid("两端文件的内容、路径和模式相同，没有可导出的改动"));
            }
            let bytes = lab.run(
                &[
                    "diff-tree",
                    "-r",
                    "--no-commit-id",
                    "--patch",
                    "--binary",
                    "--full-index",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--unified=3",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    &left,
                    &right,
                    "--",
                ],
                cancel,
            )?;
            if bytes.is_empty() {
                return Err(invalid("无法生成完整的文件版本补丁"));
            }
            (bytes, right)
        };
        // The generating object database is gone. Without the new blob or
        // any alternates, even binary content must come from the patch.
        let replay = Sandbox::file_pair(self, &a.commit, cancel)?;
        old.tree(&replay, cancel)?;
        for check in [true, false] {
            let mut apply = replay.local()?;
            apply.args([
                "apply",
                "--cached",
                "--binary",
                "--whitespace=nowarn",
                "-p1",
            ]);
            if check {
                apply.arg("--check");
            }
            run_operation(apply.arg("-"), Some(&bytes), cancel)?;
        }
        if line(&replay.run(&["write-tree"], cancel)?)? != expected {
            return Err(invalid("补丁回放与目标文件的路径、模式或内容不匹配"));
        }
        cancel.check()?;
        let binary = bytes
            .split(|&b| b == b'\n')
            .any(|row| row == b"GIT binary patch");
        Ok(FilePairPatch {
            repo: self.clone(),
            destination: path.to_owned(),
            target,
            endpoints: [old.end, new.end],
            bytes,
            binary,
        })
    }
}
