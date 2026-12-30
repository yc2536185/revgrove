//! Deliberate double-click actions share the same worker queue and refresh
//! path as confirmed writes. The old tab identity stays with the request.
use super::{Shell, Tab, trace, worker};
use gpui::{Context, Window};
use revgrove_git::{CancelToken, Ref, RefKind, Repository};
use revgrove_operations::{AutoBranch, CheckoutProgress, CheckoutStage, Operations};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone)]
struct AutoProgress {
    started: Instant,
    token: CancelToken,
    latest: Arc<Mutex<Option<CheckoutProgress>>>,
}

impl AutoProgress {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            token: CancelToken::new(),
            latest: Arc::default(),
        }
    }

    fn cancellable(stage: CheckoutStage) -> bool {
        !matches!(
            stage,
            CheckoutStage::Switching | CheckoutStage::Verify | CheckoutStage::Finished
        )
    }
}

pub(crate) struct PendingBranch {
    pub(crate) owner: worker::Key,
    pub(crate) visited: u64,
    pub(crate) label: &'static str,
    progress: AutoProgress,
}

impl PendingBranch {
    pub(crate) fn current(&self, tab: Option<&Tab>) -> bool {
        tab.is_some_and(|t| t.id == self.owner.0 && t.visited == self.visited)
    }

    pub(crate) fn cancel_checks(&self) {
        let latest = self.progress.latest.lock().unwrap();
        if latest.is_none_or(|p| AutoProgress::cancellable(p.stage)) {
            self.progress.token.cancel();
        }
    }

    pub(crate) fn status(&self) -> String {
        let latest = *self.progress.latest.lock().unwrap();
        let stage = latest.map_or(CheckoutStage::Waiting, |p| p.stage);
        let text = if self.progress.token.is_cancelled() {
            "正在取消检查"
        } else {
            match stage {
                CheckoutStage::Switching => "Git 正在创建分支",
                CheckoutStage::Verify => "正在核对分支、工作树和检出文件",
                _ => stage.label(),
            }
        };
        let mut label = format!("{} · {text}", self.label);
        if let Some(p) = latest
            && p.total > 0
        {
            label.push_str(&format!(" {}/{}", p.done, p.total));
        }
        label.push_str(&format!(
            " · {:.1} 秒",
            self.progress.started.elapsed().as_secs_f32()
        ));
        if AutoProgress::cancellable(stage) && !self.progress.token.is_cancelled() {
            label.push_str(" · Esc 取消");
        }
        label
    }
}

fn usable_id(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Debug, PartialEq, Eq)]
enum GraphTip<'a> {
    Create,
    Current,
    Switch(&'a str),
    Choose,
    Stale,
}

/// A graph node identifies a commit, not a particular decoration. Keep the
/// user's named branch ahead of a duplicate left by an older client. Never
/// pick between two equally valid local names based on their sort order.
fn graph_tip<'a>(refs: &'a [Ref], oid: &str) -> GraphTip<'a> {
    if !usable_id(oid) {
        return GraphTip::Stale;
    }
    let mut named = None;
    let mut temporary = None;
    let mut ambiguous = false;
    for r in refs {
        if r.kind != RefKind::Local || r.id != oid {
            continue;
        }
        if r.name.is_empty() || r.full_name.strip_prefix("refs/heads/") != Some(r.name.as_str()) {
            return GraphTip::Stale;
        }
        if r.name.strip_prefix("head-") == oid.get(..12) {
            temporary = Some(r);
        } else if r.current {
            return GraphTip::Current;
        } else if named.replace(r).is_some() {
            ambiguous = true;
        }
    }
    if ambiguous {
        return GraphTip::Choose;
    }
    match named.or(temporary) {
        Some(r) if r.current => GraphTip::Current,
        Some(r) => GraphTip::Switch(&r.name),
        None => GraphTip::Create,
    }
}

pub(crate) fn graph_tip_hint(tab: &Tab, oid: &str) -> String {
    if tab.topology_pending {
        return "正在刷新本地分支".into();
    }
    match graph_tip(&tab.refs, oid) {
        GraphTip::Current => "当前分支已在此提交，双击不会新建分支".into(),
        GraphTip::Choose => "双击从指向此提交的多个本地分支中选择".into(),
        GraphTip::Switch(name) if tab.trees.iter().any(|t| t.branch.as_deref() == Some(name)) => {
            format!("双击核对并打开本地分支 {name} 所在的工作树")
        }
        GraphTip::Switch(name) => format!("双击切换到已有的本地分支 {name}"),
        GraphTip::Create => format!(
            "双击创建并切换到 head-{}\n有未提交改动时仅创建分支",
            &oid[..12]
        ),
        GraphTip::Stale => "无法确认引用，请先刷新".into(),
    }
}

fn displays(tab: &Tab, target: &AutoBranch) -> bool {
    if tab.demo || tab.parked || tab.stale || tab.offline.is_some() || tab.opening_view.is_some() {
        return false;
    }
    match target {
        // A single click can request an older history page while the topology
        // and its full remote ref remain current. The worker also checks Git.
        AutoBranch::Remote { reference, oid } => {
            usable_id(oid)
                && reference.starts_with("refs/remotes/")
                && tab
                    .refs
                    .iter()
                    .any(|r| r.kind == RefKind::Remote && r.full_name == *reference && r.id == *oid)
        }
        AutoBranch::Commit { oid } => {
            usable_id(oid)
                && tab.marked_rows().is_none()
                && tab
                    .visible
                    .iter()
                    .any(|&index| tab.history.commits.get(index).is_some_and(|c| c.id == *oid))
        }
    }
}

impl Shell {
    pub(crate) fn refresh_written_checkout(&mut self, key: worker::Key) {
        let Some(common) = self
            .tabs
            .iter()
            .find(|t| t.id == key.0)
            .and_then(|t| t.repo.as_ref())
            .map(|r| r.common_dir.clone())
        else {
            return;
        };
        for t in &mut self.tabs {
            if t.repo.as_ref().is_some_and(|r| r.common_dir == common) {
                if t.id == key.0 {
                    t.refresh(&self.jobs)
                } else {
                    t.stale = true
                }
            }
        }
    }

    pub(crate) fn auto_track_branch(
        &mut self,
        reference: String,
        oid: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_auto_branch(AutoBranch::Remote { reference, oid }, w, cx)
    }

    pub(crate) fn auto_commit_branch(
        &mut self,
        oid: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.branch_gesture_source(cx).is_none() {
            return;
        }
        let tab = &self.tabs[self.active];
        let target = AutoBranch::Commit { oid: oid.clone() };
        if tab.topology_pending || !displays(tab, &target) {
            self.notice = "分支列表已变化或正在刷新，请稍后重试".into();
            cx.notify();
            return;
        }
        match graph_tip(&tab.refs, &oid) {
            GraphTip::Create => self.start_auto_branch(target, w, cx),
            GraphTip::Current => {
                trace(self.startup, "graph-branch-current");
                self.notice = "当前分支已在该提交".into();
                cx.notify();
            }
            GraphTip::Choose => {
                trace(self.startup, "graph-branch-choose");
                self.open_matching_local_branches(&oid, w, cx);
            }
            GraphTip::Switch(name) => {
                if let Some(tree) = tab
                    .trees
                    .iter()
                    .find(|tree| tree.branch.as_deref() == Some(name))
                {
                    if tree.head.as_ref() != Some(&oid) {
                        self.notice = "分支与工作树记录不一致，请刷新后重试".into();
                        cx.notify();
                        return;
                    }
                    trace(self.startup, "graph-branch-occupied");
                    self.open_outline_tree(tree.clone(), w, cx);
                } else {
                    let name = name.to_owned();
                    trace(self.startup, "graph-branch-switch");
                    self.switch_local_branch(&name, &oid, w, cx);
                }
            }
            GraphTip::Stale => {
                self.notice = "无法确认该提交的分支，请刷新后重试".into();
                cx.notify();
            }
        }
    }

    pub(crate) fn branch_gesture_source(&self, cx: &Context<Self>) -> Option<&Repository> {
        let tab = self.tabs.get(self.active)?;
        let repo = tab.repo.as_ref()?;
        (!self.overview
            && !self.version_window
            && !self.actions.readonly
            && self.can_open()
            && self.auto_branch_write.is_none()
            && self.drag == 0
            && self.scroll_drag.is_none()
            && !cx.has_active_drag()
            && !repo.bare
            && repo.root == tab.path
            && !tab.history_popup_open()
            && !self.search.read(cx).is_composing()
            && !tab.side_composing(cx))
        .then_some(repo)
    }

    fn start_auto_branch(&mut self, target: AutoBranch, w: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self
            .branch_gesture_source(cx)
            .filter(|_| displays(&self.tabs[self.active], &target))
            .cloned()
        else {
            trace(self.startup, "auto-branch-rejected");
            if !self.actions.busy && !self.actions.readonly && !self.overview {
                self.notice = "当前视图或分支已变化，请刷新后重试".into();
                cx.notify();
            }
            return;
        };
        let (label, event) = match target {
            AutoBranch::Remote { .. } => ("创建跟踪分支", "auto-track-start"),
            AutoBranch::Commit { .. } => ("从提交创建分支", "auto-head-start"),
        };
        let tab = &self.tabs[self.active];
        let owner = tab.key(worker::Scope::Load);
        let progress = AutoProgress::new();
        self.auto_branch_write = Some(PendingBranch {
            owner,
            visited: tab.visited,
            label,
            progress: progress.clone(),
        });
        self.actions.busy = true;
        self.actions.error.clear();
        self.notice = format!("正在{label}…");
        self.focus.focus(w, cx);
        trace(self.startup, event);
        let startup = self.startup;
        self.jobs.write(owner, move || {
            let report = |p: CheckoutProgress| {
                *progress.latest.lock().unwrap() = Some(p);
                if p.stage == CheckoutStage::Finished
                    && std::env::var_os("REVGROVE_TIMINGS").is_some()
                {
                    trace(startup, &format!("auto-branch-metrics={}", p.diagnostics()));
                }
            };
            Operations::new(&repo, &progress.token)
                .with_checkout_progress(&report)
                .auto_branch(target)
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{AutoBranch, PendingBranch, RefKind, Tab, displays, usable_id, worker::Scope};
    use super::{GraphTip, graph_tip};
    use revgrove_git::Ref;

    #[test]
    fn node_prefers_the_single_named_local_tip_even_with_a_legacy_head_alias() {
        let oid = "a".repeat(40);
        let branch = |name: &str| Ref {
            name: name.into(),
            full_name: format!("refs/heads/{name}"),
            kind: RefKind::Local,
            id: oid.clone(),
            current: false,
            upstream: None,
        };
        let mut refs = vec![branch("head-aaaaaaaaaaaa")];
        assert_eq!(
            graph_tip(&refs, &oid),
            GraphTip::Switch("head-aaaaaaaaaaaa")
        );
        refs.push(branch("team/开发"));
        assert_eq!(graph_tip(&refs, &oid), GraphTip::Switch("team/开发"));
        refs.reverse();
        assert_eq!(graph_tip(&refs, &oid), GraphTip::Switch("team/开发"));
        refs.push(branch("other"));
        assert_eq!(graph_tip(&refs, &oid), GraphTip::Choose);
        refs[0].current = true;
        assert_eq!(graph_tip(&refs, &oid), GraphTip::Current);
    }

    #[test]
    fn graph_lookup_requires_a_local_ref_and_the_full_commit_id() {
        let oid = "b".repeat(64);
        let mut entry = Ref {
            name: "topic".into(),
            full_name: "refs/heads/topic".into(),
            kind: RefKind::Local,
            id: format!("{}a", &oid[..63]),
            current: false,
            upstream: None,
        };
        assert_eq!(
            graph_tip(std::slice::from_ref(&entry), &oid),
            GraphTip::Create
        );
        assert_eq!(
            graph_tip(std::slice::from_ref(&entry), &oid[..12]),
            GraphTip::Stale
        );
        entry.id = oid.clone();
        assert_eq!(
            graph_tip(std::slice::from_ref(&entry), &oid),
            GraphTip::Switch("topic")
        );
        entry.kind = RefKind::Remote;
        entry.full_name = "refs/remotes/origin/topic".into();
        assert_eq!(
            graph_tip(std::slice::from_ref(&entry), &oid),
            GraphTip::Create
        );
        entry.kind = RefKind::Tag;
        entry.full_name = "refs/tags/topic".into();
        assert_eq!(graph_tip(&[entry], &oid), GraphTip::Create);
    }

    #[test]
    fn a_remote_gesture_requires_the_displayed_full_name_and_object() {
        let oid = "7".repeat(40);
        let name = "refs/remotes/origin/feature/topic";
        let mut tab = Tab::new(11, "repo".into(), false);
        tab.refs = vec![Ref {
            name: "origin/feature/topic".into(),
            full_name: name.into(),
            kind: RefKind::Remote,
            id: oid.clone(),
            current: false,
            upstream: None,
        }]
        .into();
        let remote = |reference: &str, oid: &str| AutoBranch::Remote {
            reference: reference.into(),
            oid: oid.into(),
        };
        let valid = remote(name, &oid);
        tab.loading = true;
        assert!(displays(&tab, &valid));
        assert!(!displays(&tab, &remote("refs/heads/feature/topic", &oid)));
        assert!(!displays(&tab, &remote(name, &"8".repeat(40))));
        assert!(!displays(&tab, &remote(name, "HEAD")));
        tab.stale = true;
        assert!(!displays(&tab, &valid));
        tab.stale = false;
        tab.parked = true;
        assert!(!displays(&tab, &valid));
        assert!(usable_id(&"a".repeat(64)));
        assert!(!usable_id("abcdefgh1234"));
    }

    #[test]
    fn a_finished_gesture_cannot_notify_a_reopened_or_revisited_tab() {
        let mut tab = Tab::new(11, "repo".into(), false);
        let pending = PendingBranch {
            owner: tab.key(Scope::Load),
            visited: tab.visited,
            label: "跟踪",
            progress: super::AutoProgress::new(),
        };
        assert!(pending.current(Some(&tab)));
        assert!(!pending.current(None));
        tab.visited += 1;
        assert!(!pending.current(Some(&tab)));
        let other = Tab::new(12, "repo".into(), false);
        assert!(!pending.current(Some(&other)));
    }
}
