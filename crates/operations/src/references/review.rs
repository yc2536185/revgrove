//! Reviewed local ref transactions. Original tag objects (not peeled
//! commits) are saved and compared at publication. No checkout or transport.
use super::{ErrorKind, FileIdentity, Operations, Repository, Result, invalid, run_operation};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "checkout_guard.rs"]
mod checkout_guard;
use checkout_guard::Checkout;
#[path = "retained.rs"]
mod retained;
pub(super) use retained::RetainedHead;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefReviewAction {
    Move {
        branch: String,
        from: String,
        to: String,
    },
    /// Tag short names with the (possibly peeled) OIDs from the visible list.
    DeleteTags(Vec<(String, String)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewedRef {
    pub name: String,
    pub object: String,
    pub kind: String,
    pub peeled: Option<String>,
    pub recovery: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RefReviewPlan {
    owner: Repository,
    ids: [FileIdentity; 3],
    checkouts: Vec<Checkout>,
    action: RefReviewAction,
    records: Vec<ReviewedRef>,
    prefix: String,
    counts: Option<(usize, usize)>,
    restoring: bool,
}

impl fmt::Debug for RefReviewPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefReviewPlan")
            .field("items", &self.records.len())
            .field("restoring", &self.restoring)
            .finish_non_exhaustive()
    }
}

impl RefReviewPlan {
    pub fn records(&self) -> &[ReviewedRef] {
        &self.records
    }
    pub fn destination(&self) -> Option<&str> {
        match &self.action {
            RefReviewAction::Move { to, .. } => Some(to),
            _ => None,
        }
    }
    /// Counts reachable only from the original tip and only from the new tip.
    pub fn counts(&self) -> Option<(usize, usize)> {
        self.counts
    }
    pub fn restoring(&self) -> bool {
        self.restoring
    }

    fn commands(&self) -> Vec<u8> {
        let mut stream = Vec::new();
        let mut field = |s: &str| {
            stream.extend_from_slice(s.as_bytes());
            stream.push(0);
        };
        field("start");
        for item in &self.records {
            field(&format!(
                "{} {}",
                if self.restoring { "verify" } else { "create" },
                item.recovery
            ));
            field(&item.object);
            match (self.destination(), self.restoring) {
                (Some(new), undo) => {
                    field(&format!("update {}", item.name));
                    let (after, before) = if undo {
                        (item.object.as_str(), new)
                    } else {
                        (new, item.object.as_str())
                    };
                    field(after);
                    field(before);
                }
                (None, undo) => {
                    field(&format!(
                        "{} {}",
                        if undo { "create" } else { "delete" },
                        item.name
                    ));
                    field(&item.object);
                }
            }
        }
        field("prepare");
        field("commit");
        stream
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a == b || (cfg!(windows) && a.to_lowercase() == b.to_lowercase())
}
fn full_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn prefix(action: &RefReviewAction) -> Result<String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid("无法生成恢复引用名"))?
        .as_nanos();
    let category = if matches!(action, RefReviewAction::Move { .. }) {
        "branches"
    } else {
        "tags"
    };
    Ok(format!(
        "refs/revgrove/recovery/{category}/{now:x}-{:x}-{:x}/",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn check_storage(repo: &Repository, name: &str) -> Result<()> {
    for base in [repo.common_dir.clone(), repo.common_dir.join("logs")] {
        match std::fs::symlink_metadata(&base) {
            Ok(_) => {
                FileIdentity::read(&base)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
        let mut cursor = base;
        for part in name.split('/') {
            cursor.push(part);
            match std::fs::symlink_metadata(&cursor) {
                Ok(meta) if meta.is_dir() => {
                    FileIdentity::read(&cursor)?;
                }
                Ok(_) => {
                    FileIdentity::single_file(&cursor)?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) => return Err(err.into()),
            }
        }
    }
    Ok(())
}

impl Operations<'_> {
    pub(crate) fn reviewed_fetch_target(&self, branch: Option<&str>) -> Result<Option<String>> {
        checkout_guard::reject_hooks(self)?;
        if let Some(branch) = branch {
            checkout_guard::inspect(self, Some(branch), false)?;
            Ok(Some(self.mutable_branch(branch, false)?.object))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn publication_tag(&self, name: &str) -> Result<(String, String)> {
        self.check_tag_name(name)?;
        let tag = self
            .record(&format!("refs/tags/{name}"))?
            .ok_or_else(|| invalid("找不到指定的本地标签"))?;
        Ok((tag.object, tag.peeled))
    }

    pub fn ref_review_preview(&self, action: RefReviewAction) -> Result<RefReviewPlan> {
        self.guarded(|| {
            let prefix = prefix(&action)?;
            self.prepare_ref_review(&action, &prefix, false, false)
        })
    }

    pub fn ref_review_restore_preview(&self, prior: &RefReviewPlan) -> Result<RefReviewPlan> {
        self.guarded(|| {
            if prior.restoring || prior.owner != *self.repo || prior.ids != self.checkout_ids()? {
                return Err(invalid("恢复来源或工作树已变化"));
            }
            let undo = self.prepare_ref_review(&prior.action, &prior.prefix, true, false)?;
            if prior.records != undo.records {
                return Err(invalid("恢复引用已变化，请重新核对"));
            }
            Ok(undo)
        })
    }

    pub fn ref_review_execute(&self, plan: &RefReviewPlan) -> Result<String> {
        self.guarded(|| {
            if plan.owner != *self.repo || plan.ids != self.checkout_ids()? {
                return Err(invalid("仓库或工作树身份已变化，请重新预览"));
            }
            let _locks = plan
                .checkouts
                .iter()
                .map(Checkout::lock)
                .collect::<Result<Vec<_>>>()?;
            if self.prepare_ref_review(&plan.action, &plan.prefix, plan.restoring, true)? != *plan {
                return Err(invalid("工作树、引用或预览内容已变化，未执行操作"));
            }
            let commands = plan.commands();
            self.check_snapshot()?;
            checkout_guard::reject_hooks(self)?;
            let mut cmd = self.repo.command("update-ref");
            cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
                .env("GIT_ALLOW_PROTOCOL", "")
                .args([
                    "-m",
                    "RevGrove: reviewed local references",
                    "--no-deref",
                    "--stdin",
                    "-z",
                ]);
            self.write(
                &mut cmd,
                Some(&commands),
                if plan.restoring {
                    "已恢复本地引用，保留恢复点"
                } else {
                    "已更新本地引用并保留恢复点"
                },
            )
        })
    }

    fn prepare_ref_review(
        &self,
        action: &RefReviewAction,
        prefix: &str,
        restoring: bool,
        locked: bool,
    ) -> Result<RefReviewPlan> {
        checkout_guard::reject_hooks(self)?;
        let moving = match action {
            RefReviewAction::Move { branch, .. } => Some(branch.as_str()),
            _ => None,
        };
        let checkouts = checkout_guard::inspect(self, moving, locked)?;
        let ids = self.checkout_ids()?;
        let mut counts = None;
        let records = match action {
            RefReviewAction::Move { branch, from, to } => {
                self.checked_short_name(branch)?;
                if from.eq_ignore_ascii_case(to) {
                    return Err(invalid("分支已经指向该提交"));
                }
                self.require_commit(from)?;
                self.require_commit(to)?;
                let full = format!("refs/heads/{branch}");
                let record = self
                    .record(&full)?
                    .ok_or_else(|| invalid("本地分支已消失"))?;
                let expected = if restoring { to } else { from };
                if record.checkout.is_some()
                    || record.kind != "commit"
                    || &record.object != expected
                {
                    return Err(invalid("分支已被占用或指向发生变化"));
                }
                let recovery = format!("{prefix}{branch}");
                let stored = self.record(&recovery)?;
                if restoring {
                    if !stored.is_some_and(|r| r.object == *from && r.kind == "commit") {
                        return Err(invalid("原提交的恢复引用已变化"));
                    }
                } else if stored.is_some() {
                    return Err(invalid("恢复引用已存在，请重新预览"));
                }
                let mut cmd = self.repo.command("rev-list");
                cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
                    .args(["--left-right", "--count"])
                    .arg(format!("{from}...{to}"))
                    .arg("--");
                let bytes = run_operation(&mut cmd, None, self.cancel)?;
                let text = std::str::from_utf8(&bytes).map_err(|_| invalid("无法核对提交数量"))?;
                let Some((left, right)) = text.trim().split_once('\t') else {
                    return Err(invalid("无法核对提交数量"));
                };
                let parse = |s: &str| s.parse::<usize>().map_err(|_| invalid("提交计数无效"));
                counts = Some((parse(left)?, parse(right)?));
                vec![ReviewedRef {
                    name: full,
                    object: from.clone(),
                    kind: "commit".into(),
                    peeled: None,
                    recovery,
                }]
            }
            RefReviewAction::DeleteTags(tags) => self.tag_review(tags, prefix, restoring)?,
        };
        for item in &records {
            check_storage(self.repo, &item.name)?;
            check_storage(self.repo, &item.recovery)?;
        }
        Ok(RefReviewPlan {
            owner: self.repo.clone(),
            ids,
            checkouts,
            action: action.clone(),
            records,
            prefix: prefix.into(),
            counts,
            restoring,
        })
    }

    fn tag_review(
        &self,
        tags: &[(String, String)],
        prefix: &str,
        restoring: bool,
    ) -> Result<Vec<ReviewedRef>> {
        if tags.is_empty() {
            return Err(invalid("请选择本地标签"));
        }
        let mut required = BTreeMap::new();
        let mut normalized = BTreeSet::new();
        for (short, oid) in tags {
            if short.is_empty()
                || short.starts_with('-')
                || short.starts_with("refs/")
                || short.contains(['\0', '\n', '\r'])
                || !full_oid(oid)
                || !normalized.insert(short.to_lowercase())
            {
                return Err(invalid("标签名称重复、无效或对象 ID 不完整"));
            }
            required.insert(short.as_str(), oid.as_str());
        }
        let mut cmd = self.repo.command("for-each-ref");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(*objectname)%00%(symref)",
            "--",
            "refs/tags/",
            prefix,
        ]);
        let raw = run_operation(&mut cmd, None, self.cancel)?;
        let mut result = Vec::new();
        for line in std::str::from_utf8(&raw)
            .map_err(|_| invalid("标签名不是有效的 UTF-8"))?
            .lines()
        {
            let values = line.split('\0').collect::<Vec<_>>();
            let [full, oid, kind, peeled, alias] = values.as_slice() else {
                return Err(invalid("标签记录不完整"));
            };
            let (is_backup, short) = if let Some(short) = full.strip_prefix(prefix) {
                (true, short)
            } else if let Some(short) = full.strip_prefix("refs/tags/") {
                (false, short)
            } else {
                continue;
            };
            let Some(&expected) = required.get(short) else {
                if cfg!(windows) && normalized.contains(&short.to_lowercase()) {
                    return Err(invalid("标签名存在大小写冲突"));
                }
                continue;
            };
            if restoring != is_backup
                || !alias.is_empty()
                || !full_oid(oid)
                || expected != if peeled.is_empty() { *oid } else { *peeled }
            {
                return Err(invalid("标签或恢复引用已改变、已被占用或为符号引用"));
            }
            let name = format!("refs/tags/{short}");
            if restoring {
                self.require_direct_ref(&name)?;
            }
            result.push(ReviewedRef {
                name,
                object: (*oid).into(),
                kind: (*kind).into(),
                peeled: (!peeled.is_empty()).then(|| (*peeled).into()),
                recovery: format!("{prefix}{short}"),
            });
        }
        if result.len() != tags.len() {
            return Err(invalid("部分标签或恢复引用不存在，未更新任何引用"));
        }
        Ok(result)
    }
}
