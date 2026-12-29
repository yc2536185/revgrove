//! Only direct branch.<short-name>.description values may be displayed or
//! edited. Do not touch included, global, system or per-worktree settings.
use super::{Operations, atomic, config_command, invalid, safe_error};
use revgrove_git::{CancelToken, ErrorKind, FileIdentity, Repository, Result, run_operation};
use std::{collections::HashMap, fmt, path::Path};

type Notes = HashMap<String, Option<String>>;

#[derive(Default)]
pub struct BranchDirectory {
    notes: Notes,
    upstream: HashMap<String, String>,
}

impl BranchDirectory {
    pub fn description(&self, branch: &str) -> Option<&str> {
        self.notes.get(branch).and_then(|v| v.as_deref())
    }
    pub fn editable(&self, branch: &str) -> bool {
        !matches!(self.notes.get(branch), Some(None))
    }
    /// Fully qualified names distinguish a tracking ref from an identically
    /// named local branch or a tag.
    pub fn upstream(&self, branch: &str) -> Option<&str> {
        self.upstream.get(branch).map(String::as_str)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DescriptionPlan {
    owner: Repository,
    ids: [FileIdentity; 3],
    stamp: atomic::Stamp,
    name: String,
    target: String,
    before: Option<String>,
    after: Option<String>,
    summary: String,
}
impl DescriptionPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
}
impl fmt::Debug for DescriptionPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DescriptionPlan")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

fn valid_description(text: &str) -> bool {
    text.len() <= 8192
        && text
            .chars()
            .all(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'))
}

impl Operations<'_> {
    fn local_descriptions(&self, file: Option<&Path>, cancel: &CancelToken) -> Result<Notes> {
        let mut cmd = config_command(self);
        if let Some(file) = file {
            cmd.arg("--file").arg(file);
        } else {
            cmd.arg("--local");
        }
        cmd.args([
            "--no-includes",
            "--null",
            "--get-regexp",
            r"^branch\..+\.description$",
        ]);
        let data = match run_operation(&mut cmd, None, cancel) {
            Ok(bytes) => bytes,
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => return Ok(Notes::new()),
            Err(e) => return Err(safe_error(e)),
        };
        let mut notes = Notes::new();
        for row in data.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let mut fields = row.splitn(2, |b| *b == b'\n');
            let name = fields
                .next()
                .and_then(|key| std::str::from_utf8(key).ok())
                .and_then(|key| key.strip_prefix("branch."))
                .and_then(|key| key.strip_suffix(".description"))
                .ok_or_else(|| invalid("本地分支说明名称无效"))?;
            let text = fields
                .next()
                .and_then(|data| std::str::from_utf8(data).ok())
                .filter(|text| valid_description(text))
                .map(str::to_owned);
            // Preserve duplicate or unreadable settings without exposing a
            // misleading single value or silently replacing several values.
            notes
                .entry(name.to_owned())
                .and_modify(|v| *v = None)
                .or_insert(text);
        }
        Ok(notes)
    }

    pub fn branch_directory(&self) -> Result<BranchDirectory> {
        let notes = self.local_descriptions(None, self.cancel)?;
        let mut refs = self.repo.command("for-each-ref");
        refs.args([
            "--format=%(refname)%00%(upstream)%00%(symref)",
            "--",
            "refs/heads/",
        ]);
        let bytes = run_operation(&mut refs, None, self.cancel)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| invalid("无法核对本地分支的上游"))?;
        let upstream = text
            .lines()
            .filter_map(|row| {
                let (name, rest) = row.split_once('\0')?;
                let (tracking, alias) = rest.split_once('\0')?;
                if !alias.is_empty() || tracking.is_empty() {
                    return None;
                }
                Some((
                    name.strip_prefix("refs/heads/")?.to_owned(),
                    tracking.to_owned(),
                ))
            })
            .collect();
        Ok(BranchDirectory { notes, upstream })
    }

    pub fn description_preview(
        &self,
        branch: &str,
        target: &str,
        before: Option<&str>,
        text: &str,
    ) -> Result<DescriptionPlan> {
        self.guarded(|| self.prepare_description(branch, target, before, text))
            .map_err(safe_error)
    }

    fn prepare_description(
        &self,
        branch: &str,
        target: &str,
        before: Option<&str>,
        text: &str,
    ) -> Result<DescriptionPlan> {
        self.check_idle()?;
        self.checked_short_name(branch)?;
        if self.checkout_ref(&format!("refs/heads/{branch}"))?.0 != target {
            return Err(invalid("分支提交已变化，请刷新后重新编辑说明"));
        }
        let path = self.repo.common_dir.join("config");
        let stamp = atomic::Stamp::read(&path)?;
        let data = self.local_descriptions(None, self.cancel)?;
        let saved = data.get(branch);
        if matches!(saved, Some(None)) {
            return Err(invalid("分支说明含重复、过长或不可读的值，已保留原配置"));
        }
        if saved.and_then(|v| v.as_deref()) != before || atomic::Stamp::read(&path)? != stamp {
            return Err(invalid("本地分支说明已变化，请刷新后重新编辑"));
        }
        let text = text.trim();
        if !valid_description(text) {
            return Err(invalid(
                "说明不能超过 8192 个 UTF-8 字节，不能包含特殊控制字符",
            ));
        }
        let after = (!text.is_empty()).then_some(text);
        if before == after {
            return Err(invalid("分支说明没有变化"));
        }
        let summary = format!(
            "本地分支 {branch}\n原说明  {}\n新说明  {}\n仅更新当前仓库的共享配置，所有工作树可见。分支提交、索引和文件保持不变。",
            before.unwrap_or("未设置"),
            after.unwrap_or("移除本地说明")
        );
        Ok(DescriptionPlan {
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            stamp,
            name: branch.into(),
            target: target.into(),
            before: before.map(str::to_owned),
            after: after.map(str::to_owned),
            summary,
        })
    }

    pub fn description_execute(&self, plan: &DescriptionPlan) -> Result<String> {
        self.guarded(|| {
            if &plan.owner != self.repo
                || self.prepare_description(
                    &plan.name,
                    &plan.target,
                    plan.before.as_deref(),
                    plan.after.as_deref().unwrap_or(""),
                )? != *plan
            {
                return Err(invalid("分支、仓库配置或工作树已变化，请重新预览"));
            }
            let path = self.repo.common_dir.join("config");
            let mut pending = atomic::PendingFile::begin(&path, Some(&plan.stamp), true)?;
            let mut cmd = config_command(self);
            let key = format!("branch.{}.description", plan.name);
            cmd.arg("--file")
                .arg(pending.temporary_path())
                .arg("--no-includes");
            if let Some(value) = &plan.after {
                cmd.args(["--replace-all", "--", &key, value]);
            } else {
                cmd.args(["--unset-all", "--", &key]);
            }
            let commit = CancelToken::new();
            run_operation(&mut cmd, None, &commit)?;
            pending.record_replacement()?;
            let written = self.local_descriptions(Some(pending.temporary_path()), &commit)?;
            if written.get(&plan.name) != plan.after.as_ref().map(|_| &plan.after) {
                return Err(invalid("待写入的分支说明与预览不符"));
            }
            self.check_snapshot()?;
            if self.checkout_ids()? != plan.ids
                || self.checkout_ref(&format!("refs/heads/{}", plan.name))?.0 != plan.target
            {
                return Err(invalid("操作期间分支或工作树发生变化，请重新预览"));
            }
            pending.commit()?;
            Ok("已更新本地分支说明".into())
        })
        .map_err(safe_error)
    }
}
