//! Keep an ordinary local reference to the selected commit. Never rewrite
//! stash reflog files or invoke a combined apply-and-delete operation.
use super::{Operations, StashAction, StashEntry, StashPlan, invalid, parse_entry};
use revgrove_git::{CancelToken, ErrorKind, Result, run_operation};
use std::collections::HashSet;

const RECOVERY: &str = "refs/revgrove/stash-recovery/";

impl StashEntry {
    pub fn is_recovery(&self) -> bool {
        self.selector.starts_with(RECOVERY)
    }

    pub(super) fn recovery_ref(&self) -> String {
        format!("{RECOVERY}{}", self.oid)
    }
}

impl Operations<'_> {
    /// Active reflog entries first, then local recovery refs that are no
    /// longer in the stack. These refs cannot be passed to stash drop.
    pub fn stashes_with_recovery(&self) -> Result<Vec<StashEntry>> {
        let mut entries = self.stashes()?;
        let active = entries
            .iter()
            .map(|e| e.oid.clone())
            .collect::<HashSet<_>>();
        let mut cmd = self.repo.command("for-each-ref");
        cmd.args([
            "--sort=-committerdate",
            "--format=%(refname)%00%(objecttype)%00%(symref)%00%(objectname)%00%(subject)%00%(committerdate:unix)%00%(parent)",
            "--",
            RECOVERY,
        ]);
        let refs = run_operation(&mut cmd, None, self.cancel)?;
        for line in refs.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
            let mut parts = line.split(|b| *b == 0);
            let Some(name) = parts.next().and_then(|p| std::str::from_utf8(p).ok()) else {
                continue;
            };
            if parts.next() != Some(b"commit") || parts.next() != Some(b"") {
                continue;
            }
            let item = parse_entry(name.into(), &mut parts)?;
            if item.selector == item.recovery_ref() && !active.contains(&item.oid) {
                entries.push(item);
            }
        }
        Ok(entries)
    }

    /// This is a new, independent preview. Never silently re-target a slot
    /// if any worktree has edited the stash reflog after application.
    pub fn stash_drop_after_apply_preview(&self, applied: &StashPlan) -> Result<StashPlan> {
        self.guarded(|| {
            let StashAction::ApplyThenReview { entry } = &applied.action else {
                return Err(invalid("请选择应用后保留的原始储藏"));
            };
            if *self.repo != applied.owner || self.checkout_ids()? != applied.ids {
                return Err(invalid("应用后的仓库或工作树已变化，已停止删除"));
            }
            let current = self.prepare_stash(&StashAction::Drop {
                entry: entry.clone(),
            })?;
            if current.stack != applied.stack || !current.backed_up {
                return Err(invalid("储藏列表或恢复引用已变化，已停止删除"));
            }
            Ok(current)
        })
    }

    pub fn stash_restore_preview(&self, source: &str) -> Result<StashPlan> {
        self.guarded(|| {
            let entry = self.resolve_stash_source(source.trim())?;
            self.prepare_stash(&StashAction::Restore { entry })
        })
    }

    pub(super) fn has_stash_backup(&self, entry: &StashEntry) -> Result<bool> {
        let name = entry.recovery_ref();
        self.require_direct_ref(&name)?;
        let mut exists = self.repo.command("show-ref");
        match run_operation(
            exists.args(["--verify", "--quiet", "--", &name]),
            None,
            self.cancel,
        ) {
            Ok(_) => {}
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => return Ok(false),
            Err(e) => return Err(e),
        }
        if self.read_stash_ref(&name)? != entry.oid {
            return Err(invalid("恢复引用指向其他对象，不能覆盖"));
        }
        Ok(true)
    }

    pub(super) fn keep_stash_commit(&self, entry: &StashEntry) -> Result<()> {
        if !self.has_stash_backup(entry)? {
            let mut cmd = self.repo.command("update-ref");
            cmd.args([
                "--no-deref",
                &entry.recovery_ref(),
                &entry.oid,
                &"0".repeat(entry.oid.len()),
            ]);
            self.write(&mut cmd, None, "已保存本地恢复引用")?;
        }
        Ok(())
    }

    fn read_stash_ref(&self, source: &str) -> Result<String> {
        let mut show = self.repo.command("show-ref");
        let hash = run_operation(
            show.args(["--verify", "--hash", "--", source]),
            None,
            self.cancel,
        )?;
        String::from_utf8(hash.trim_ascii_end().to_vec()).map_err(|_| invalid("储藏引用无效"))
    }

    /// Accept only full commit IDs and exact local ref names. Reject ranges,
    /// selectors, DWIM abbreviations, arbitrary expressions and ordinary tips.
    pub(super) fn resolve_stash_source(&self, source: &str) -> Result<StashEntry> {
        let is_ref = [RECOVERY, "refs/heads/", "refs/tags/"]
            .iter()
            .any(|p| source.starts_with(p));
        let object = if is_ref {
            let mut check = self.repo.command("check-ref-format");
            run_operation(check.arg(source), None, self.cancel)?;
            self.require_direct_ref(source)?;
            self.read_stash_ref(source)?
        } else {
            self.require_commit(source)?;
            source.to_owned()
        };
        let mut log = self.repo.command("log");
        log.args([
            "-1",
            "--no-patch",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--encoding=UTF-8",
            "-z",
            "--format=%H%x00%s%x00%ct%x00%P",
            &format!("{object}^{{commit}}"),
            "--",
        ]);
        let metadata = run_operation(&mut log, None, self.cancel)?;
        let mut parts = metadata.split(|b| *b == 0);
        let entry = parse_entry(source.into(), &mut parts)?;
        if entry.is_recovery() && (entry.selector != entry.recovery_ref() || entry.oid != object) {
            return Err(invalid("恢复引用与目标提交不符"));
        }
        let [base, index, extra @ ..] = entry.parents.as_slice() else {
            return Err(invalid("该提交不包含储藏的原始提交和暂存快照"));
        };
        if extra.len() > 1 {
            return Err(invalid("储藏的父提交数量无效"));
        }
        // A saved index is a single child of the base. The optional
        // untracked snapshot is a root commit, not another merge parent.
        let mut parents = self.repo.command("rev-list");
        parents
            .args(["--parents", "--no-walk=unsorted", index])
            .args(extra)
            .arg("--");
        let actual = run_operation(&mut parents, None, self.cancel)?;
        let mut expected = format!("{index} {base}\n");
        if let Some(untracked) = extra.first() {
            expected.push_str(&format!("{untracked}\n"));
        }
        if actual != expected.as_bytes() {
            return Err(invalid("提交的暂存或未跟踪快照结构不符合储藏格式"));
        }
        Ok(entry)
    }

    pub(super) fn store_stash(&self, plan: &StashPlan) -> Result<String> {
        let entry = plan.action.entry();
        let mut cmd = self.repo.command("stash");
        cmd.args([
            "store",
            &format!("--message={}", entry.message),
            "--",
            &entry.oid,
        ]);
        self.write(&mut cmd, None, "已恢复储藏")?;
        let actual = Operations::new(self.repo, &CancelToken::new()).stashes()?;
        let expected = std::iter::once(entry).chain(&plan.stack).map(|e| &e.oid);
        if !actual.iter().map(|e| &e.oid).eq(expected) {
            return Err(invalid("Git 已执行恢复，列表另有变化，请刷新核对"));
        }
        Ok(format!("已将 {} 恢复到储藏列表顶部", &entry.oid[..8]))
    }
}
