use super::{
    CancelToken, DeleteBranchesPlan, ErrorKind, Operations, Result, invalid, run_operation,
};
use std::collections::{HashMap, HashSet};

/// The current observation is deliberately neutral about whether the last
/// command or an external process caused the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchObservation {
    Unchanged,
    Moved(String),
    Missing,
    MissingWithSettings,
    Unknown,
}

pub struct DeleteBranchesReport {
    pub attempted: bool,
    /// One result per DeleteBranchesPlan::targets(), in the same order.
    pub states: Vec<BranchObservation>,
}

impl DeleteBranchesReport {
    pub(super) fn all_removed(&self) -> bool {
        self.states.iter().all(|s| *s == BranchObservation::Missing)
    }

    pub fn can_preview_again(&self) -> bool {
        self.states
            .iter()
            .all(|s| *s == BranchObservation::Unchanged)
    }

    pub fn summary(&self) -> String {
        let (mut same, mut moved, mut missing, mut settings, mut unknown) = (0, 0, 0, 0, 0);
        for state in &self.states {
            match state {
                BranchObservation::Unchanged => same += 1,
                BranchObservation::Moved(_) => moved += 1,
                BranchObservation::Missing => missing += 1,
                BranchObservation::MissingWithSettings => {
                    missing += 1;
                    settings += 1;
                }
                BranchObservation::Unknown => unknown += 1,
            }
        }
        let start = if self.attempted {
            "已尝试删除"
        } else {
            "核对未通过，未执行删除"
        };
        let retained = if settings == 0 {
            String::new()
        } else {
            format!("\n其中 {settings} 个缺失分支仍有本地配置，请单独核对。")
        };
        format!(
            "{start} · 原选 {} 项\n未改变 {same} · 已移动 {moved} · 已缺失 {missing} · 无法核实 {unknown}{retained}\n结果为重新读取时的本地状态。分支缺失可能来自其他操作。",
            self.states.len()
        )
    }
}

impl Operations<'_> {
    pub(super) fn observe_deletion(
        &self,
        plan: &DeleteBranchesPlan,
        cancel: &CancelToken,
        attempted: bool,
    ) -> DeleteBranchesReport {
        let states = self
            .read_selected_refs(plan, cancel)
            .unwrap_or_else(|_| vec![BranchObservation::Unknown; plan.targets.len()]);
        DeleteBranchesReport { attempted, states }
    }

    fn read_selected_refs(
        &self,
        plan: &DeleteBranchesPlan,
        cancel: &CancelToken,
    ) -> Result<Vec<BranchObservation>> {
        let verify = || -> Result<()> {
            if !self.repo.same_checkout(&plan.owner)
                || self.checkout_ids()? != plan.ids
                || !plan
                    .owner
                    .same_checkout(&self.repo.git().open(&self.repo.root, cancel)?)
            {
                return Err(invalid("原工作树已变化，无法核对分支"));
            }
            Ok(())
        };
        verify()?;
        let mut input = Vec::new();
        let mut wanted = HashMap::with_capacity(plan.targets.len());
        for (i, (name, _)) in plan.targets.iter().enumerate() {
            let full = format!("refs/heads/{name}");
            input.extend_from_slice(full.as_bytes());
            input.push(b'\n');
            wanted.insert(full, i);
        }
        let mut cmd = self.repo.command("for-each-ref");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .args([
                "--stdin",
                "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
            ]);
        let data = run_operation(&mut cmd, Some(&input), cancel)?;
        let mut states = vec![BranchObservation::Missing; plan.targets.len()];
        for line in std::str::from_utf8(&data)
            .map_err(|_| invalid("无法读取本地分支结果"))?
            .lines()
        {
            let fields: Vec<_> = line.split('\0').collect();
            let [full, oid, kind, symref] = fields.as_slice() else {
                return Err(invalid("分支记录不完整"));
            };
            // Git also returns refs below a matching prefix. Only exact names
            // from the reviewed list are eligible for a result row.
            let Some(&i) = wanted.get(*full) else {
                continue;
            };
            states[i] = if !symref.is_empty()
                || *kind != "commit"
                || !matches!(oid.len(), 40 | 64)
                || !oid.bytes().all(|b| b.is_ascii_hexdigit())
            {
                BranchObservation::Unknown
            } else if plan.targets[i].1 == *oid {
                BranchObservation::Unchanged
            } else {
                BranchObservation::Moved(oid.to_string())
            };
        }
        // Git can exit successfully after failing to remove branch config.
        // Read local key names only. Never copy user settings into a report.
        if states.contains(&BranchObservation::Missing) {
            let mut config = self.repo.command("config");
            config.args([
                "--local",
                "--no-includes",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^branch\.",
            ]);
            let keys = match run_operation(&mut config, None, cancel) {
                Ok(bytes) => bytes,
                Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => vec![],
                Err(e) => return Err(e),
            };
            let configured = keys
                .split(|b| *b == 0)
                .filter_map(|key| {
                    let name = key
                        .strip_prefix(b"branch.")?
                        .rsplitn(2, |b| *b == b'.')
                        .nth(1)?;
                    std::str::from_utf8(name).ok()
                })
                .collect::<HashSet<_>>();
            for (i, status) in states.iter_mut().enumerate() {
                if *status == BranchObservation::Missing
                    && configured.contains(plan.targets[i].0.as_str())
                {
                    *status = BranchObservation::MissingWithSettings;
                }
            }
        }
        verify()?;
        Ok(states)
    }
}
