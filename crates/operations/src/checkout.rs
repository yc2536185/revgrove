//! Local switch, detached checkout and creation from an existing remote
//! tracking ref. Never fetch or resolve a short name via a remote guess.
use super::{
    Operations, ReferenceAction, invalid,
    reset::{CheckoutFiles, inspect_checkout, inspect_direct_checkout},
};
use revgrove_git::{
    CancelToken, FileIdentity, Repository, Result, journal::parallel_reads, run_operation,
};
use std::{
    fmt,
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
};
mod advance;
mod auto;
mod content;
mod progress;
pub(crate) const NETWORK_WORKERS: usize = 4;

pub(crate) fn unc_checkout(path: &Path) -> bool {
    matches!(path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

#[cfg(all(test, windows))]
#[test]
fn unc_detection_includes_git_slashes_but_not_local_or_device_paths() {
    for name in [
        r"\\server\share\demo",
        "//server/share/demo",
        r"\\?\UNC\server\share\demo",
    ] {
        assert!(unc_checkout(Path::new(name)), "{name}");
    }
    for name in [
        r"C:\demo",
        "C:/demo",
        r"\\?\C:\demo",
        r"\\.\device",
        "relative",
    ] {
        assert!(!unc_checkout(Path::new(name)), "{name}");
    }
}
pub use advance::CheckoutAdvance;
pub use auto::AutoBranch;
pub(crate) use progress::Reporter;
pub use progress::{CheckoutCounts, CheckoutProgress, CheckoutStage};

/// Preview never follows a write. An error may occur after Git has started
/// and must never trigger an automatic retry.
#[derive(Debug)]
pub enum CheckoutOutcome {
    Switched(String),
    Preview(Box<CheckoutPlan>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckoutAction {
    Local(String),
    /// Existing remote-tracking short name, new local name, switch now.
    Track {
        remote: String,
        branch: String,
        switch: bool,
    },
    /// Full commit ID, not a revision expression or a tag object.
    Detach(String),
}

impl CheckoutAction {
    fn branch(&self) -> Option<&str> {
        match self {
            Self::Local(name) | Self::Track { branch: name, .. } => Some(name),
            Self::Detach(_) => None,
        }
    }

    fn switches(&self) -> bool {
        !matches!(self, Self::Track { switch: false, .. })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CheckoutPlan {
    owner: Repository,
    ids: [FileIdentity; 3],
    action: CheckoutAction,
    target: String,
    tracked: Option<String>,
    // Effective config may include URLs and branch descriptions. Bind it to
    // the confirmation without exposing raw values in Debug or UI output.
    settings: Vec<u8>,
    files: Option<CheckoutFiles>,
    summary: String,
}

impl fmt::Debug for CheckoutPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckoutPlan")
            .field("action", &self.action)
            .field("target", &self.target)
            .field("paths", &self.affected().len())
            .finish_non_exhaustive()
    }
}

impl CheckoutPlan {
    pub fn action(&self) -> &CheckoutAction {
        &self.action
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    /// The local checkout can optionally offer a separate offline fast-forward review.
    pub fn tracked(&self) -> Option<&str> {
        self.tracked.as_deref()
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn affected(&self) -> &[PathBuf] {
        self.files.as_ref().map_or(&[], |f| f.affected.as_slice())
    }
    pub fn has_local_changes(&self) -> bool {
        self.files.as_ref().is_some_and(|f| f.checkout_dirty)
    }
}

impl Operations<'_> {
    /// Legacy local switch, using the same guards as the preview workflow.
    pub fn switch_branch(&self, name: &str) -> Result<String> {
        self.guarded(|| {
            let plan = self.prepare_checkout(&CheckoutAction::Local(name.into()))?;
            self.perform_checkout(&plan)
        })
    }

    pub fn checkout_preview(&self, action: CheckoutAction) -> Result<CheckoutPlan> {
        self.measured_checkout("preview", |ops| ops.prepare_checkout(&action))
    }

    pub fn checkout_execute(&self, shown: &CheckoutPlan) -> Result<String> {
        self.measured_checkout("execute", |ops| {
            if *ops.repo != shown.owner || ops.prepare_checkout(&shown.action)? != *shown {
                return Err(invalid("检出目标、配置、文件或工作树已变化，请重新预览"));
            }
            ops.perform_checkout(shown)
        })
    }

    /// Only an already displayed local ref and repository snapshot may
    /// authorize a single clean switch. Reopen the snapshot under the same
    /// common-directory mutex used by the confirmed flow. A detached HEAD
    /// or unrelated edits require a separate explicit checkout_execute.
    pub fn checkout_local_direct(&self, branch: &str, target_oid: &str) -> Result<CheckoutOutcome> {
        self.measured_checkout("direct", |ops| {
            if ops.repo.checkout_identities().is_none() {
                return Err(invalid("无法核对工作树身份，请刷新后重试"));
            }
            let action = CheckoutAction::Local(branch.to_owned());
            let plan = ops.prepare_bound_checkout(&action, Some(target_oid))?;
            ops.check_cancellation()?;
            if ops.repo.branch.is_none() || plan.has_local_changes() {
                return Ok(CheckoutOutcome::Preview(Box::new(plan)));
            }
            ops.perform_checkout(&plan).map(CheckoutOutcome::Switched)
        })
    }

    fn prepare_checkout(&self, action: &CheckoutAction) -> Result<CheckoutPlan> {
        self.prepare_bound_checkout(action, None)
    }

    fn local_metadata(&self, name: &str) -> Result<(String, String, Vec<u8>)> {
        let ((id, upstream), settings) = parallel_reads(
            || self.existing_checkout_ref(name),
            || self.branch_settings(name),
        )?;
        Ok((id, upstream, settings.join(&0)))
    }

    fn switch_ids(&self) -> Result<[FileIdentity; 3]> {
        // The main checkout usually reports the very same .git path twice.
        // Linked checkouts still need all three identities on every pass.
        if self.repo.git_dir.as_os_str() != self.repo.common_dir.as_os_str() {
            return self.checkout_ids();
        }
        let root = FileIdentity::read(&self.repo.root)?;
        let private = FileIdentity::read(&self.repo.git_dir)?;
        Ok([root, private, private])
    }

    fn prepare_bound_checkout(
        &self,
        action: &CheckoutAction,
        expected: Option<&str>,
    ) -> Result<CheckoutPlan> {
        self.check_idle()?;
        if self.repo.bare {
            return Err(invalid("检出需要可用的工作树"));
        }
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树还没有提交"))?;
        let ids = self.switch_ids()?;
        if self.repo.checkout_identities() != Some(ids) {
            return Err(invalid("工作树已被替换，请刷新"));
        }
        self.checkout_stage(CheckoutStage::References);
        let mut tracked = None;
        let (target, settings, mut summary) = match action {
            CheckoutAction::Local(name) => {
                // At most three independent read-only Git children. The
                // owner and HEAD have already been checked under the mutex.
                let ((), (id, upstream, settings)) = parallel_reads(
                    || self.require_unoccupied(name),
                    || self.local_metadata(name),
                )?;
                if expected.is_some_and(|shown| !id.eq_ignore_ascii_case(shown)) {
                    return Err(invalid("目标分支的提交已变化，请刷新后重试"));
                }
                if upstream.starts_with("refs/remotes/") {
                    tracked = Some(upstream);
                }
                (id, settings, format!("切换到本地分支 {name}"))
            }
            CheckoutAction::Track {
                remote,
                branch,
                switch,
            } => {
                self.require_unoccupied(branch)?;
                let full = format!("refs/remotes/{remote}");
                let mut check = self.repo.command("check-ref-format");
                run_operation(check.arg(&full), None, self.cancel)?;
                let (id, _) = self.checkout_ref(&full)?;
                let settings = self.checkout_tracking_config(remote)?;
                self.prepare_reference(&ReferenceAction::CreateBranch {
                    name: branch.clone(),
                    target: id.clone(),
                })?;
                let verb = if *switch {
                    "创建并切换到"
                } else {
                    "创建"
                };
                (
                    id,
                    settings,
                    format!(
                        "{verb}本地分支 {branch}\n设置上游 {remote}。使用本地已有的远程跟踪记录，不会联网抓取。"
                    ),
                )
            }
            CheckoutAction::Detach(id) => {
                self.require_commit(id)?;
                if self.repo.branch.is_none() && id.eq_ignore_ascii_case(head) {
                    return Err(invalid("当前已在该提交处于分离 HEAD 状态"));
                }
                (
                    id.to_ascii_lowercase(),
                    Vec::new(),
                    "分离 HEAD 检出指定提交。此后新提交没有分支名，请在切换前为它们创建本地分支。"
                        .into(),
                )
            }
        };
        summary.push_str(&format!("\n目标提交 {target}"));
        let files = if action.switches() {
            let checked = if expected.is_some() && self.repo.branch.is_some() {
                inspect_direct_checkout(self, head, &target)?
            } else {
                self.inspect_switch(head, &target)?
            };
            summary.push_str(&format!(
                "\n切换涉及 {} 个路径，保留无关的本地改动。不会强制覆盖文件。",
                checked.affected.len()
            ));
            Some(checked)
        } else {
            summary.push_str("\n当前分支、工作区和暂存区保持不变。");
            None
        };
        Ok(CheckoutPlan {
            owner: self.repo.clone(),
            ids,
            action: action.clone(),
            target,
            tracked,
            settings,
            files,
            summary,
        })
    }

    fn require_unoccupied(&self, branch: &str) -> Result<()> {
        if let Some(tree) = self.repo.worktrees(self.cancel)?.iter().find(|tree| {
            tree.branch.as_deref().is_some_and(|used| {
                used == branch || cfg!(windows) && used.to_lowercase() == branch.to_lowercase()
            })
        }) {
            return Err(invalid(format!(
                "该分支名已由工作树占用 {}",
                tree.path.display()
            )));
        }
        Ok(())
    }

    fn inspect_switch(&self, head: &str, target: &str) -> Result<CheckoutFiles> {
        if self.repo.branch.is_none() && target != head {
            self.require_retained_head(head)?;
        }
        inspect_checkout(self, head, target)
    }

    fn require_retained_head(&self, head: &str) -> Result<()> {
        let mut cmd = self.repo.command("for-each-ref");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .arg(format!("--contains={head}"))
            .args([
                "--count=1",
                "--format=%(refname)",
                "--",
                "refs/heads/",
                "refs/tags/",
            ]);
        if run_operation(&mut cmd, None, self.cancel)?.is_empty() {
            return Err(invalid(
                "分离 HEAD 上有未被本地分支或标签保留的提交，请先在当前提交创建分支",
            ));
        }
        Ok(())
    }

    fn perform_checkout(&self, plan: &CheckoutPlan) -> Result<String> {
        self.perform_scoped_checkout(plan, matches!(plan.action, CheckoutAction::Local(_)))
    }

    pub(crate) fn write_checkout(&self, cmd: &mut Command) -> Result<()> {
        self.check_cancellation()?;
        revgrove_git::run_checkout_write(cmd)
    }

    fn network_checkout_default(&self, affected: usize) -> Result<bool> {
        // Git still applies its threshold to the actual number of files
        // it will materialize. Leave both explicit settings untouched.
        if affected < 100 || !unc_checkout(&self.repo.root) {
            return Ok(false);
        }
        let mut cmd = self.repo.command("config");
        cmd.args([
            "--name-only",
            "--get-regexp",
            r"^checkout\.(workers|thresholdforparallelism)$",
        ]);
        match run_operation(&mut cmd, None, self.cancel) {
            Ok(_) => Ok(false),
            Err(error) if error.kind == revgrove_git::ErrorKind::Git && error.code == Some(1) => {
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }

    fn checkout_command(&self, switching: bool, offline: bool, parallel: bool) -> Command {
        let mut cmd = if switching && parallel {
            let mut cmd = self.repo.command("-c");
            cmd.arg(format!("checkout.workers={NETWORK_WORKERS}"))
                .arg("switch");
            cmd
        } else {
            self.repo
                .command(if switching { "switch" } else { "branch" })
        };
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        if offline {
            cmd.env("GIT_ALLOW_PROTOCOL", "")
                .env("GIT_LFS_SKIP_SMUDGE", "1");
        }
        if switching {
            cmd.args([
                "--no-guess",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
            ]);
        }
        cmd
    }

    fn perform_scoped_checkout(&self, plan: &CheckoutPlan, offline: bool) -> Result<String> {
        self.checkout_stage(CheckoutStage::Recheck);
        let switching = plan.action.switches();
        let parallel = if let CheckoutAction::Local(name) = &plan.action {
            let (parallel, ((), (id, upstream, settings))) = parallel_reads(
                || self.network_checkout_default(plan.affected().len()),
                || parallel_reads(|| self.check_snapshot(), || self.local_metadata(name)),
            )?;
            let tracked = upstream.starts_with("refs/remotes/").then_some(upstream);
            if id != plan.target || tracked != plan.tracked || settings != plan.settings {
                return Err(invalid("目标分支或配置已变化，请重新预览"));
            }
            parallel
        } else {
            self.check_snapshot()?;
            self.network_checkout_default(plan.affected().len())?
        };
        let mut cmd = self.checkout_command(switching, offline, parallel);
        let message = match &plan.action {
            CheckoutAction::Local(name) => {
                cmd.args(["--", name]);
                format!("已切换到本地分支 {name}")
            }
            CheckoutAction::Track {
                remote,
                branch,
                switch,
            } => {
                let full = format!("refs/remotes/{remote}");
                if self.checkout_ref(&full)?.0 != plan.target
                    || self.checkout_tracking_config(remote)? != plan.settings
                {
                    return Err(invalid("远程跟踪分支或映射已变化，请重新预览"));
                }
                cmd.arg("--track=direct");
                if *switch {
                    cmd.args(["--create", branch, "--", &full]);
                    format!("已创建并切换到本地分支 {branch}，上游为 {remote}")
                } else {
                    cmd.args(["--", branch, &full]);
                    format!("已创建本地分支 {branch}，上游为 {remote}")
                }
            }
            CheckoutAction::Detach(_) => {
                cmd.args(["--detach", "--", &plan.target]);
                format!("已分离 HEAD，当前提交 {}", &plan.target[..8])
            }
        };
        self.check_idle()?;
        self.checkout_stage(CheckoutStage::Switching);
        self.check_cancellation()?;
        if self.switch_ids()? != plan.ids {
            return Err(invalid("工作树已被替换，请刷新"));
        }
        if let Some(files) = &plan.files {
            files.verify_checkout_index(self)?;
        }
        self.write_checkout(&mut cmd).map_err(|mut error| {
            if error.kind != revgrove_git::ErrorKind::Cancelled {
                error.message = format!(
                    "操作未完整成功。分支或工作树可能已变化，请先刷新核对。{}",
                    error.message
                );
            }
            error
        })?;
        self.checkout_stage(CheckoutStage::Verify);
        let cancel = CancelToken::new();
        let (fresh, ()) = parallel_reads(
            || self.repo.git().open(&self.repo.root, &cancel),
            || {
                plan.files
                    .as_ref()
                    .map_or(Ok(()), |f| f.verify_materialized(self))
            },
        )?;
        let matches = if switching {
            fresh.head.as_ref() == Some(&plan.target)
                && fresh.branch.as_deref() == plan.action.branch()
        } else {
            fresh == plan.owner
        };
        if !matches || !fresh.same_checkout(&plan.owner) {
            return Err(invalid(
                "Git 已执行，但当前分支或提交与预览不同，请刷新核对",
            ));
        }
        if let CheckoutAction::Track { remote, branch, .. } = &plan.action {
            let (id, upstream) =
                Operations::new(&fresh, &cancel).checkout_ref(&format!("refs/heads/{branch}"))?;
            if id != plan.target || upstream != format!("refs/remotes/{remote}") {
                return Err(invalid("已创建本地分支，请刷新核对提交及上游设置"));
            }
        }
        Ok(message)
    }
}

mod tracking;
