//! Export a pinned linear series through Git's mail formatter in a private
//! bare store. Git never sees the chosen destination. The confirmed bytes
//! are exactly those generated for preview, even if the source ref moves.
use crate::{
    CancelToken, Change, Error, ErrorKind, Repository, Result, archive::ExportTarget,
    diff::parse_names, is_oid, private_repo::Sandbox, process,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub const MAIL_COMMIT_LIMIT: usize = 64;
const MAX_FILES: usize = 50_000;
const MAX_LIST_BYTES: usize = 8 * 1024 * 1024;

fn invalid(reason: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, reason)
}

#[derive(Debug)]
pub struct MailCommit {
    pub id: String,
    pub parent: Option<String>,
    pub author: String,
    pub email: String,
    pub subject: String,
    pub files: Vec<Change>,
}

pub struct MailPatchPlan {
    repo: Repository,
    target: ExportTarget,
    destination: PathBuf,
    commits: Vec<MailCommit>,
    bytes: Vec<u8>,
}

impl MailPatchPlan {
    pub fn commits(&self) -> &[MailCommit] {
        &self.commits
    }
    pub fn destination(&self) -> &Path {
        &self.destination
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Publish only into the originally inspected directory. The same-volume
    /// hard link is atomic, including a competing writer after the last check.
    pub fn publish(&self, cancel: &CancelToken) -> Result<()> {
        let recheck = || {
            if ExportTarget::mail(&self.repo, &self.destination, cancel)? != self.target {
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

fn metadata(
    store: &Sandbox,
    id: &str,
    budget: &mut usize,
    cancel: &CancelToken,
) -> Result<MailCommit> {
    let raw = store.run(
        &[
            "show",
            "--no-patch",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "--format=%H%x00%P%x00%an%x00%ae%x00%s",
            id,
            "--",
        ],
        cancel,
    )?;
    *budget = budget
        .checked_sub(raw.len())
        .ok_or_else(|| invalid("提交预览信息超过 8 MiB，请缩小选择范围"))?;
    let fields = raw
        .strip_suffix(b"\n")
        .unwrap_or(&raw)
        .split(|b| *b == 0)
        .collect::<Vec<_>>();
    let [oid, parents, author, email, subject] = fields.as_slice() else {
        return Err(invalid("无法解析邮件提交信息"));
    };
    if *oid != id.as_bytes() {
        return Err(invalid("邮件补丁只支持完整的提交对象 ID"));
    }
    let parent = if parents.is_empty() {
        None
    } else {
        let text = std::str::from_utf8(parents).map_err(|_| invalid("无法读取父提交"))?;
        if !is_oid(text) || text.len() != id.len() {
            return Err(invalid("合并提交无法导出为单父邮件补丁，请重新选择"));
        }
        Some(text.to_string())
    };
    let display = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace(char::is_control, " ");
    Ok(MailCommit {
        id: id.to_owned(),
        parent,
        author: display(author),
        email: display(email),
        subject: display(subject),
        files: Vec::new(),
    })
}

fn linear_order(mut entries: BTreeMap<String, MailCommit>) -> Result<Vec<MailCommit>> {
    let message = "请选择连续的单父提交。不能跳过中间提交或跨分支混选。";
    let parents: BTreeSet<_> = entries
        .values()
        .filter_map(|c| c.parent.as_deref())
        .collect();
    let mut tips = entries.keys().filter(|id| !parents.contains(id.as_str()));
    let mut current = tips.next().cloned().ok_or_else(|| invalid(message))?;
    if tips.next().is_some() {
        return Err(invalid(message));
    }
    let mut chain = Vec::with_capacity(entries.len());
    while let Some(commit) = entries.remove(&current) {
        let parent = commit.parent.clone();
        chain.push(commit);
        let Some(parent) = parent else { break };
        current = parent;
    }
    if !entries.is_empty() {
        return Err(invalid(message));
    }
    chain.reverse();
    Ok(chain)
}

fn verify_envelopes(data: &[u8], commits: &[MailCommit], cancel: &CancelToken) -> Result<()> {
    let mut expected = commits.iter();
    for (i, line) in data.split(|b| *b == b'\n').enumerate() {
        if i.is_multiple_of(2048) {
            cancel.check()?;
        }
        if let Some(id) = line
            .strip_prefix(b"From ")
            .and_then(|rest| rest.strip_suffix(b" Mon Sep 17 00:00:00 2001"))
        {
            if expected.next().is_none_or(|c| c.id.as_bytes() != id) {
                return Err(invalid("邮件边界与所选提交不一致，请取消导出"));
            }
        } else if i == 0 {
            return Err(invalid("Git 没有生成有效的邮件补丁"));
        }
    }
    if expected.next().is_some() {
        return Err(invalid("邮件补丁遗漏了选中的提交，未输出文件"));
    }
    Ok(())
}

impl Repository {
    pub fn preview_mail_patch(
        &self,
        ids: &[String],
        destination: &Path,
        cancel: &CancelToken,
    ) -> Result<MailPatchPlan> {
        cancel.check()?;
        if ids.is_empty() || ids.len() > MAIL_COMMIT_LIMIT {
            return Err(invalid("请一次选择 1 至 64 个提交"));
        }
        let seed = &ids[0];
        if ids.iter().any(|id| !is_oid(id) || id.len() != seed.len()) {
            return Err(invalid("请使用完整、同一格式的提交 ID"));
        }
        let target = ExportTarget::mail(self, destination, cancel)?;
        let store = Sandbox::mail(self, seed, cancel)?;
        let shallow = store.path.join("store.git/shallow");
        let boundary = if shallow.try_exists()? {
            fs::read_to_string(shallow)?
        } else {
            String::new()
        };
        let mut entries = BTreeMap::new();
        let mut budget = MAX_LIST_BYTES;
        for oid in ids {
            cancel.check()?;
            let id = oid.to_ascii_lowercase();
            if entries.contains_key(&id) {
                return Err(invalid("所选提交重复"));
            }
            if boundary.lines().any(|s| s.eq_ignore_ascii_case(&id)) {
                return Err(invalid("所选提交位于浅克隆边界，无法验证第一父提交"));
            }
            let entry = metadata(&store, &id, &mut budget, cancel)?;
            entries.insert(id, entry);
        }
        let mut commits = linear_order(entries)?;
        let mut count = 0;
        for commit in &mut commits {
            cancel.check()?;
            let raw = store.run(
                &[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "-r",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-status",
                    "-z",
                    &commit.id,
                    "--",
                ],
                cancel,
            )?;
            budget = budget
                .checked_sub(raw.len())
                .ok_or_else(|| invalid("文件清单过大，请缩小选择范围"))?;
            count += raw.iter().filter(|&&b| b == 0).count() / 2;
            if count > MAX_FILES {
                return Err(invalid("邮件补丁文件变更总数超过 50,000"));
            }
            commit.files = parse_names(&raw, cancel)?;
            if commit.files.is_empty() {
                return Err(invalid("所选范围包含空提交，无法导出完整的邮件系列"));
            }
        }
        let tip = &commits
            .last()
            .ok_or_else(|| invalid("没有可导出的提交"))?
            .id;
        let mut cmd = store.local()?;
        cmd.args([
            "format-patch",
            "--stdout",
            "--root",
            "--binary",
            "--full-index",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-notes",
            "--no-color",
            "--no-thread",
            "--no-cover-letter",
            "--no-signature",
            "--subject-prefix=PATCH",
        ]);
        if commits.len() > 1 {
            cmd.arg("--numbered");
        }
        cmd.arg(format!("--max-count={}", commits.len()))
            .arg(tip)
            .arg("--");
        let bytes = process::capture(&mut cmd, cancel, &[0])?;
        verify_envelopes(&bytes, &commits, cancel)?;
        Ok(MailPatchPlan {
            repo: self.clone(),
            target,
            destination: destination.to_owned(),
            commits,
            bytes,
        })
    }
}
