//! Explicit one-ref transfers. Remote inspection is opt-in. The raw
//! advertisements, porcelain output and transport errors stay in this layer.
use super::*;
use crate::{ErrorKind, is_oid};

impl TransferEndpoint {
    fn validate_full(
        &self,
        repo: &Repository,
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        let name = reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.strip_prefix("refs/tags/"))
            .ok_or_else(|| invalid("请选择完整的远端分支或标签"))?;
        self.validate_branch(repo, name, cancel)
    }

    /// The requested remote may have a distinct push URL. ls-remote reads
    /// the fetch URL, so refuse any split or rewritten address before I/O.
    pub fn advertised_ref(
        &self,
        repo: &Repository,
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        self.validate_full(repo, reference, cancel)?;
        let mut cmd = self.command(repo, self.pushing, cancel)?;
        if self.pushing {
            let data = Config::read(repo, false, cancel)?;
            let remote = data
                .remotes
                .get(&self.name)
                .ok_or_else(|| invalid("远程已变化"))?;
            if data.raw != self.config
                || (!remote.pushurl.is_empty() && remote.pushurl != remote.url)
                || repo.transfer_endpoint(&self.name, false, cancel)?.protocol != self.protocol
            {
                return Err(invalid("抓取和推送地址不同，无法安全核对新目标"));
            }
        }
        cmd.args(["ls-remote", "--refs", "--", &self.name, reference]);
        let rows = process::capture(&mut cmd, cancel, &[0]).map_err(|e| {
            if e.kind == ErrorKind::Cancelled {
                sanitized(e)
            } else {
                invalid("无法核对远端目标，请检查地址、协议和权限")
            }
        })?;
        let mut result = None;
        for line in rows.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
            let item = std::str::from_utf8(line).map_err(|_| invalid("无法解码远端引用"))?;
            let (oid, name) = item
                .split_once('\t')
                .ok_or_else(|| invalid("远端返回了不完整的引用"))?;
            if name == reference {
                if result.is_some() || !is_oid(oid) {
                    return Err(invalid("不能唯一确认远端对象"));
                }
                result = Some(oid.to_owned());
            }
        }
        Ok(result)
    }

    /// Download only the reviewed object, without changing any local ref,
    /// FETCH_HEAD, worktree content or implicit tags.
    pub fn fetch_reviewed_object(
        &self,
        repo: &Repository,
        oid: &str,
        cancel: &CancelToken,
        progress: &mut impl FnMut(SyncProgress),
    ) -> Result<()> {
        if !is_oid(oid) {
            return Err(invalid("请使用完整提交 ID 抓取"));
        }
        let mut cmd = self.command(repo, false, cancel)?;
        cmd.args([
            "fetch",
            "--progress",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
            "--no-write-fetch-head",
            "--refmap=",
            "--",
            &self.name,
            oid,
        ]);
        process::clone_progress::sync(&mut cmd, cancel, false, progress)
    }

    /// Create-only compare-and-swap. The trailing colon is mandatory: the
    /// expected old value is absence, even if the other tip is an ancestor.
    /// This API has no way to supply a non-empty lease or a force refspec.
    pub fn create_remote_ref(
        &self,
        repo: &Repository,
        oid: &str,
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        if !is_oid(oid) {
            return Err(invalid("请选择完整的发布对象 ID"));
        }
        self.validate_full(repo, reference, cancel)?;
        let mut cmd = self.command(repo, true, cancel)?;
        // Push interprets a bare hex source as a branch/tag name first.
        // ^{object} forces object resolution without peeling annotated tags.
        let spec = format!("{oid}^{{object}}:{reference}");
        cmd.args([
            "-c",
            "push.autoSetupRemote=false",
            "-c",
            "push.pushOption=",
            "-c",
            "push.useForceIfIncludes=false",
            "push",
            "--porcelain",
            "--no-force",
            "--no-mirror",
            "--no-follow-tags",
            "--no-prune",
            "--no-set-upstream",
            "--recurse-submodules=no",
        ])
        .arg(format!("--force-with-lease={reference}:"))
        .args(["--", &self.name, &spec]);
        let result = process::capture(&mut cmd, cancel, &[0]).map_err(|mut e| {
            e.message = if e.kind == ErrorKind::Cancelled {
                "已取消发布。远端可能已收到对象，请重新核对。"
            } else {
                "新建远端引用未获确认。目标可能已被占用或服务器拒绝，请刷新并重新核对。"
            }
            .into();
            e
        })?;
        // Git exits successfully for "up to date" when the racing value
        // equals our source. Only a '*' porcelain row proves creation.
        let mut rows = result
            .split(|&b| b == b'\n')
            .filter(|row| row.get(1) == Some(&b'\t'));
        let created = rows.next().is_some_and(|row| {
            row.starts_with(b"*\t") && row.split(|&b| b == b'\t').nth(1) == Some(spec.as_bytes())
        });
        if !created || rows.next().is_some() {
            return Err(invalid(
                "远端没有确认新建该引用，可能已有相同对象。请刷新并重新核对。",
            ));
        }
        Ok(())
    }
}
