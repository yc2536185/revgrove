//! Deliberate double-click actions share the same worker queue and refresh
//! path as confirmed writes. The old tab identity stays with the request.
use super::{Shell, Tab, trace, worker};
use gpui::{Context, Window};
use revgrove_git::{CancelToken, RefKind, Repository};
use revgrove_operations::{AutoBranch, Operations};

pub(crate) struct PendingBranch {
    pub(crate) owner: worker::Key,
    pub(crate) visited: u64,
    pub(crate) label: &'static str,
}

impl PendingBranch {
    pub(crate) fn current(&self, tab: Option<&Tab>) -> bool {
        tab.is_some_and(|t| t.id == self.owner.0 && t.visited == self.visited)
    }
}

fn usable_id(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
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
        self.start_auto_branch(AutoBranch::Commit { oid }, w, cx)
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
        self.auto_branch_write = Some(PendingBranch {
            owner,
            visited: tab.visited,
            label,
        });
        self.actions.busy = true;
        self.actions.error.clear();
        self.notice = format!("正在{label}…");
        self.focus.focus(w, cx);
        trace(self.startup, event);
        self.jobs.write(owner, move || {
            Operations::new(&repo, &CancelToken::new()).auto_branch(target)
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{AutoBranch, PendingBranch, RefKind, Tab, displays, usable_id, worker::Scope};
    use revgrove_git::Ref;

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
        };
        assert!(pending.current(Some(&tab)));
        assert!(!pending.current(None));
        tab.visited += 1;
        assert!(!pending.current(Some(&tab)));
        let other = Tab::new(12, "repo".into(), false);
        assert!(!pending.current(Some(&other)));
    }
}
