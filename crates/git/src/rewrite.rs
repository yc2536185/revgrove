//! Typed, non-interactive history construction in a disposable object store.
//! No helper scripts, sequence editor or worktree checkout are involved.
use crate::{
    CancelToken, Error, ErrorKind, Repository, Result, is_oid, line, private_repo::Sandbox,
    run_operation,
};
use std::{path::PathBuf, process::Command, sync::Arc};
#[path = "mail_trial.rs"]
mod mail;
pub use mail::{MAILBOX_LIMIT, MailReplay};

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

#[derive(Clone, PartialEq, Eq)]
pub struct Identity {
    name: String,
    email: String,
    date: String,
}

impl Identity {
    pub fn parse(value: &str) -> Result<Self> {
        let (name, rest) = value
            .rsplit_once(" <")
            .ok_or_else(|| invalid("无法解析提交身份"))?;
        let (email, date) = rest
            .split_once("> ")
            .ok_or_else(|| invalid("无法解析提交邮箱"))?;
        let (time, zone) = date
            .split_once(' ')
            .ok_or_else(|| invalid("无法解析提交时间"))?;
        if [name, email].into_iter().any(|s| {
            s.trim().is_empty() || s.len() > 2048 || s.contains(['<', '>', '\r', '\n', '\0'])
        }) || !time.bytes().all(|c| c.is_ascii_digit())
            || time.parse::<i64>().is_err()
            || zone.len() != 5
            || !matches!(zone.as_bytes()[0], b'+' | b'-')
            || !zone.as_bytes()[1..].iter().all(u8::is_ascii_digit)
        {
            return Err(invalid("提交身份或时间超出支持范围"));
        }
        Ok(Self {
            name: name.into(),
            email: email.into(),
            date: format!("@{date}"),
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn email(&self) -> &str {
        &self.email
    }

    fn env(&self, cmd: &mut Command, role: &str) {
        cmd.env(format!("GIT_{role}_NAME"), &self.name)
            .env(format!("GIT_{role}_EMAIL"), &self.email)
            .env(format!("GIT_{role}_DATE"), &self.date);
    }
}

/// Only packs produced by a private trial can be reopened as a trial.
#[derive(Clone)]
pub struct Pack(Arc<[u8]>);

impl Pack {
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

pub struct Trial {
    lab: Sandbox,
    width: usize,
}

impl Trial {
    pub fn new(repo: &Repository, cancel: &CancelToken) -> Result<Self> {
        let head = repo
            .head
            .as_deref()
            .filter(|id| is_oid(id))
            .ok_or_else(|| invalid("缺少原始 HEAD"))?;
        let lab = Sandbox::rewrite(repo, head, cancel)?;
        Ok(Self {
            lab,
            width: head.len(),
        })
    }

    fn require(&self, ids: &[&str]) -> Result<()> {
        if ids.iter().any(|id| id.len() != self.width || !is_oid(id)) {
            return Err(invalid("需要同一仓库格式的完整对象 ID"));
        }
        Ok(())
    }

    pub fn replay_tree(
        &self,
        parent: &str,
        onto: &str,
        change: &str,
        cancel: &CancelToken,
    ) -> Result<String> {
        self.require(&[parent, onto, change])?;
        // --stdin gives a machine-readable success indicator even when
        // merge-tree writes an intermediate tree for a conflict.
        let mut cmd = self.lab.local()?;
        cmd.args([
            "merge-tree",
            "--write-tree",
            "--stdin",
            "--name-only",
            "--no-messages",
            "-z",
        ]);
        let request = format!("{parent} -- {onto} {change}\n");
        let bytes = run_operation(&mut cmd, Some(request.as_bytes()), cancel)?;
        let mut fields = bytes.split(|b| *b == 0);
        let outcome = fields.next();
        let tree = std::str::from_utf8(fields.next().unwrap_or_default())
            .map_err(|_| Error::invalid("trial tree"))?;
        if outcome == Some(b"0") {
            let names = fields
                .take_while(|f| !f.is_empty())
                .take(8)
                .map(|p| String::from_utf8_lossy(p).replace(['\n', '\r'], " "))
                .collect::<Vec<_>>()
                .join("、");
            return Err(invalid(format!(
                "重放时发生冲突。请调整顺序或保留依赖的提交。{names}"
            )));
        }
        if outcome != Some(b"1") || fields.any(|field| !field.is_empty()) {
            return Err(Error::invalid("trial merge status"));
        }
        self.require(&[tree])?;
        Ok(tree.to_owned())
    }

    pub fn commit(
        &self,
        tree: &str,
        parent: &str,
        author: &Identity,
        committer: &Identity,
        message: &str,
        cancel: &CancelToken,
    ) -> Result<String> {
        self.require(&[tree, parent])?;
        if message.contains('\0') || message.len() > 1024 * 1024 {
            return Err(invalid("提交说明无效或超过 1 MiB"));
        }
        let mut cmd = self.lab.local()?;
        author.env(&mut cmd, "AUTHOR");
        committer.env(&mut cmd, "COMMITTER");
        cmd.args(["commit-tree", tree, "-p", parent]);
        let bytes = run_operation(&mut cmd, Some(message.as_bytes()), cancel)?;
        let id = line(&bytes)?;
        self.require(&[id])?;
        Ok(id.to_owned())
    }

    /// Pack only new objects reachable from the reviewed tip. Existing source
    /// objects and superseded squash intermediates are not transferred.
    pub fn pack(&self, base: &str, tip: &str, cancel: &CancelToken) -> Result<Pack> {
        self.require(&[base, tip])?;
        let mut cmd = self.lab.local()?;
        cmd.args([
            "pack-objects",
            "--local",
            "--revs",
            "--stdout",
            "--quiet",
            "--threads=1",
        ]);
        let query = format!("{tip}\n^{base}\n");
        let bytes = run_operation(&mut cmd, Some(query.as_bytes()), cancel)?;
        if !bytes.starts_with(b"PACK") {
            return Err(Error::invalid("private object pack"));
        }
        Ok(Pack(bytes.into()))
    }

    pub fn restore(&self, pack: &Pack, cancel: &CancelToken) -> Result<()> {
        let mut cmd = self.lab.local()?;
        cmd.args(["unpack-objects", "-q", "--strict"]);
        run_operation(&mut cmd, Some(pack.bytes()), cancel)?;
        Ok(())
    }

    /// Let a read-only preflight inspect the proposed objects without making
    /// them reachable or writing them to the user's repository.
    pub fn expose_to(&self, cmd: &mut Command) -> Result<()> {
        let directory = self.lab.path.join("store.git/objects");
        let path = directory
            .to_str()
            .filter(|s| !s.contains(['\n', '\r', '"']))
            .ok_or_else(|| invalid("临时对象目录无法编码"))?;
        let quoted = format!("\"{}\"", path.replace('\\', "\\\\"));
        cmd.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", quoted)
            .env("GIT_NO_REPLACE_OBJECTS", "1");
        Ok(())
    }

    /// Empty private hook directory used only after verifying the source
    /// does not have hooks or a mandatory signing policy.
    pub fn empty_hooks(&self) -> Result<PathBuf> {
        let empty = self.lab.path.join("empty");
        if std::fs::read_dir(&empty)?.next().is_some() {
            return Err(invalid("临时钩子目录已变化"));
        }
        Ok(empty)
    }
}
