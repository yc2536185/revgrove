//! The pinned list contains shortcuts into the same immutable ref snapshot.
//! No branch command is executed to add, remove or display a shortcut.
use super::*;
use crate::{checkout_guard::CheckoutGuard, settings::BranchPins};
use model::PinOrder;
use std::{cell::Cell, io, sync::Weak};

/// Manager and sidebar reads share this ordering on the UI thread. Only
/// successfully installed snapshots supersede an older in-flight read.
#[derive(Default)]
pub(super) struct Reads {
    issued: Cell<u64>,
    installed: u64,
    background: Option<u64>,
}

pub(crate) struct TopologyRead {
    key: worker::Key,
    serial: u64,
    owner: Option<String>,
    pins: Weak<PinOrder>,
}

#[derive(Clone)]
pub(crate) struct Topology {
    pub refs: Arc<Vec<Ref>>,
    pub trees: Arc<crate::hub::TreeList>,
}

impl Topology {
    pub(crate) fn load(
        repo: &Repository,
        cancel: &revgrove_git::CancelToken,
    ) -> revgrove_git::Result<Self> {
        let refs = Arc::new(repo.refs(cancel)?);
        let trees =
            Arc::new(crate::hub::TreeList::load(repo, cancel)?.bind_writes(repo, cancel, false));
        Ok(Self { refs, trees })
    }
}

impl TopologyRead {
    pub(crate) fn current(&self, tab: &Tab) -> bool {
        !tab.parked
            && tab.key(Scope::Load) == self.key
            && self.owner == tab.sidebar.pin_owner
            && self.serial > tab.sidebar.reads.installed
    }

    fn owns_pins(&self, tab: &Tab) -> bool {
        !tab.sidebar.filter.pins.is_empty()
            && self.pins.ptr_eq(&Arc::downgrade(&tab.sidebar.filter.pins))
    }
}

impl Sidebar {
    pub(crate) fn bind_pins(&mut self, settings: &Settings, repo: &Repository) {
        let owner = BranchPins::owner(repo);
        let names = owner
            .as_deref()
            .map_or(&[][..], |key| settings.branch_pins.names(key));
        self.pin_owner = owner;
        self.filter.pins = Arc::new(PinOrder::new(names));
        self.reads.background = None;
    }
}

impl Tab {
    pub(crate) fn topology_read(&self) -> TopologyRead {
        let serial = self.sidebar.reads.issued.get() + 1;
        self.sidebar.reads.issued.set(serial);
        TopologyRead {
            key: self.key(Scope::Load),
            serial,
            owner: self.sidebar.pin_owner.clone(),
            pins: Arc::downgrade(&self.sidebar.filter.pins),
        }
    }

    pub(crate) fn background_topology_read(&mut self) -> TopologyRead {
        let read = self.topology_read();
        self.sidebar.reads.background = Some(read.serial);
        self.topology_pending = true;
        read
    }

    pub(crate) fn finish_background_topology(&mut self, read: &TopologyRead) -> bool {
        if read.key != self.key(Scope::Load) || self.sidebar.reads.background != Some(read.serial) {
            return false;
        }
        self.sidebar.reads.background = None;
        self.topology_pending = false;
        read.current(self)
    }

    fn install_topology(&mut self, read: &TopologyRead, data: Topology) -> Option<Topology> {
        if !read.current(self) {
            return None;
        }
        self.sidebar.reads.installed = read.serial;
        // A manager refresh may finish first. Don't leave the outline disabled
        // waiting for a background request that can no longer publish.
        if self
            .sidebar
            .reads
            .background
            .is_some_and(|serial| serial < read.serial)
        {
            self.sidebar.reads.background = None;
            self.topology_pending = false;
        }
        Some(Topology {
            refs: std::mem::replace(&mut self.refs, data.refs),
            trees: std::mem::replace(&mut self.trees, data.trees),
        })
    }
}

fn live_local<'a>(refs: &'a [Ref], full: &str) -> Option<&'a Ref> {
    let name = full.strip_prefix("refs/heads/")?;
    let index = refs
        .binary_search_by(|r| r.full_name.as_str().cmp(full))
        .ok()?;
    refs.get(index)
        .filter(|r| r.kind == RefKind::Local && r.name == name)
}

fn surviving_names(refs: &[Ref], names: &[String]) -> Option<Vec<String>> {
    let first = names
        .iter()
        .position(|name| live_local(refs, name).is_none())?;
    let mut retained = names[..first].to_vec();
    retained.extend(
        names[first + 1..]
            .iter()
            .filter(|name| live_local(refs, name).is_some())
            .cloned(),
    );
    Some(retained)
}

pub(super) struct PinTarget {
    frame: OutlineFrame,
    owner: String,
    index: usize,
    name: String,
    oid: String,
    pinned: bool,
}

impl PinTarget {
    pub(super) fn new(t: &Tab, index: usize) -> Option<Self> {
        let r = t.refs.get(index)?;
        if r.kind != RefKind::Local
            || r.full_name.strip_prefix("refs/heads/") != Some(r.name.as_str())
        {
            return None;
        }
        Some(Self {
            frame: OutlineFrame::new(t),
            owner: t.sidebar.pin_owner.clone()?,
            index,
            name: r.full_name.clone(),
            oid: r.id.clone(),
            pinned: t.sidebar.filter.pins.contains(r),
        })
    }

    fn current(&self, t: &Tab) -> bool {
        self.frame.current(t)
            && !t.demo
            && t.sidebar.pin_owner.as_ref() == Some(&self.owner)
            && t.refs.get(self.index).is_some_and(|r| {
                r.kind == RefKind::Local
                    && r.full_name == self.name
                    && r.id == self.oid
                    && t.sidebar.filter.pins.contains(r) == self.pinned
            })
    }

    fn change(&self, names: &[String]) -> Option<Vec<String>> {
        let position = names.iter().position(|name| *name == self.name);
        if self.pinned != position.is_some() {
            return None;
        }
        let mut next = names.to_vec();
        if let Some(i) = position {
            next.remove(i);
        } else {
            next.push(self.name.clone());
        }
        Some(next)
    }
}

impl Shell {
    /// One path for successful manager and background snapshots. A sibling
    /// worktree may have saved a new pin order while this read was in flight.
    pub(crate) fn publish_topology(&mut self, index: usize, read: TopologyRead, data: Topology) {
        let t = &mut self.tabs[index];
        let Some(old) = t.install_topology(&read, data) else {
            return;
        };
        self.jobs.retire(old);
        if !read.owns_pins(t) || !self.prune_branch_pins(index) {
            self.tabs[index].outline(&self.jobs);
        }
    }

    fn publish_branch_pins(
        &mut self,
        index: usize,
        owner: &str,
        names: Vec<String>,
    ) -> Result<(), String> {
        let repo = self
            .tabs
            .get(index)
            .and_then(|t| t.repo.as_ref())
            .filter(|r| BranchPins::owner(r).as_deref() == Some(owner))
            .ok_or("仓库身份已变化，请刷新后重试。")?;
        let guard = CheckoutGuard::capture(repo)?;
        let order = Arc::new(PinOrder::new(&names));
        self.settings
            .save_branch_pins(owner, names, || guard.check().map_err(io::Error::other))
            .map_err(|e| e.to_string())?;
        for tab in &mut self.tabs {
            if tab.sidebar.pin_owner.as_deref() != Some(owner) || tab.parked || tab.repo.is_none() {
                continue;
            }
            // Replacing this Arc also invalidates earlier topology reads in
            // sibling worktrees, including a request predating a new pin.
            if tab.sidebar.filter.pins.is_empty() && !order.is_empty() {
                tab.sidebar.filter.closed[Group::Pinned as usize] = false;
            }
            tab.sidebar.filter.pins = order.clone();
            tab.outline(&self.jobs);
        }
        Ok(())
    }

    /// Called only after a successful, current, complete refs + worktrees
    /// response. An empty search result must never remove preferences.
    fn prune_branch_pins(&mut self, index: usize) -> bool {
        let t = &self.tabs[index];
        let Some(owner) = t.sidebar.pin_owner.clone() else {
            return false;
        };
        let names = self.settings.branch_pins.names(&owner);
        let Some(retained) = surviving_names(&t.refs, names) else {
            return false;
        };
        match self.publish_branch_pins(index, &owner, retained) {
            Ok(()) => {
                trace(self.startup, "branch-pins-pruned");
                true
            }
            Err(reason) => {
                self.notice = format!("无法更新已消失的固定分支 · {reason}");
                false
            }
        }
    }

    fn toggle_branch_pin(&mut self, target: &PinTarget, cx: &mut Context<Self>) {
        if self.overview
            || !self.can_open()
            || self
                .tabs
                .get(self.active)
                .is_none_or(|t| !target.current(t) || !t.sidebar.filter_applied(cx))
        {
            trace(self.startup, "branch-pin-stale");
            return;
        }
        let Some(next) = target.change(self.settings.branch_pins.names(&target.owner)) else {
            trace(self.startup, "branch-pin-stale");
            return;
        };
        match self.publish_branch_pins(self.active, &target.owner, next) {
            Ok(()) => {
                let verb = if target.pinned {
                    "已取消固定"
                } else {
                    "已固定本地分支"
                };
                let scope = if self.settings.temporary_pins() {
                    " · 仅当前窗口"
                } else {
                    ""
                };
                self.notice = format!("{verb}{scope}");
                trace(
                    self.startup,
                    if target.pinned {
                        "branch-unpinned"
                    } else {
                        "branch-pinned"
                    },
                );
            }
            Err(reason) => {
                trace(self.startup, "branch-pin-save-failed");
                self.notice = format!("未更新固定分支 · {reason}");
            }
        }
        cx.notify();
    }

    pub(super) fn branch_pin_button(
        &self,
        t: &Tab,
        index: usize,
        shortcut: bool,
        p: Colors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let Some(target) = PinTarget::new(t, index).filter(|target| target.current(t)) else {
            let disabled = if shortcut {
                "unpin-shortcut-disabled"
            } else {
                "pin-disabled"
            };
            return btn((disabled, index), p, false)
                .w(px(22.))
                .h(px(22.))
                .px_1()
                .cursor_default()
                .opacity(0.4)
                .child(draw(Glyph::Pin, 13.))
                .tooltip(tip("正在刷新或无法核对仓库身份，暂时不能固定分支", p))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation());
        };
        let key = if shortcut {
            "unpin-shortcut"
        } else if target.pinned {
            "unpin-local"
        } else {
            "pin-local"
        };
        let action = if target.pinned {
            "取消固定"
        } else {
            "固定到侧栏"
        };
        let scope = if self.settings.temporary_pins() {
            "仅当前窗口"
        } else {
            "同仓库的工作树共享"
        };
        let hint = format!("{action} · {scope}\n{}", target.name);
        btn((key, index), p, target.pinned)
            .w(px(22.))
            .h(px(22.))
            .px_1()
            .justify_center()
            .child(draw(Glyph::Pin, 13.))
            .aria_label(action)
            .tooltip(tip(hint, p))
            // Keep the filter focused and never arm the enclosing row. A
            // release over the name must not turn the pin press into a jump.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |s, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if event.click_count() == 1 {
                    s.toggle_branch_pin(&target, cx)
                } else {
                    trace(s.startup, "branch-pin-multiclick");
                }
            }))
    }

    pub(super) fn open_pinned_branch(
        &mut self,
        target: &PinTarget,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open()
            || self.overview
            || !target.pinned
            || self.search.read(cx).is_composing()
            || self
                .tabs
                .get(self.active)
                .is_none_or(|t| !target.current(t) || !t.sidebar.filter_applied(cx))
        {
            return;
        }
        let Some(repo) = self.tabs[self.active].repo.as_ref() else {
            return;
        };
        if let Err(reason) = CheckoutGuard::capture(repo) {
            self.notice = reason;
            cx.notify();
            return;
        }
        self.jump(&target.oid, w, cx);
        trace(self.startup, "branch-pin-located");
    }

    pub(super) fn pinned_branch_row(
        &self,
        t: &Tab,
        index: usize,
        active: bool,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let target = PinTarget::new(t, index)?;
        let r = t.refs.get(index)?;
        let hint = format!(
            "定位到固定分支，不切换检出\n{}\n{}",
            target.name, target.oid
        );
        Some(
            btn(("pinned-branch", index), p, active || r.current)
                .w_full()
                .h(px(30.))
                .pl(px(10.))
                .pr_1()
                .gap_1()
                // After pinning a single filtered match, the new shortcut
                // occupies the old row. Keep its inverse action at the other
                // end so a rapid second click cannot silently undo the pin.
                .child(self.branch_pin_button(t, index, true, p, cx))
                .child(cut().flex_1().child(r.name.clone()))
                .when(r.current, |d| d.child(draw(Glyph::Check, 13.)))
                .tooltip(tip(hint, p))
                .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                    cx.stop_propagation();
                    if event.click_count() == 1 {
                        s.open_pinned_branch(&target, w, cx);
                    }
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, PinOrder, PinTarget, Ref, RefKind, Scope, Tab, Topology, surviving_names};

    fn branch(name: &str) -> Ref {
        Ref {
            name: name.into(),
            full_name: format!("refs/heads/{name}"),
            kind: RefKind::Local,
            id: "a".repeat(40),
            current: false,
            upstream: None,
        }
    }

    fn sample() -> Tab {
        let mut t = Tab::new(8, "repo".into(), false);
        let tag = Ref {
            kind: RefKind::Tag,
            full_name: "refs/tags/main".into(),
            ..branch("main")
        };
        t.refs = Arc::new(vec![branch("main"), branch("team/one"), tag]);
        t.sidebar.pin_owner = Some("1".repeat(64));
        t
    }

    #[test]
    fn menu_targets_and_pin_order_follow_exact_names_and_one_tab_visit() {
        let mut t = sample();
        assert!(PinTarget::new(&t, 2).is_none());
        let first = PinTarget::new(&t, 1).unwrap();
        assert!(first.current(&t));
        let names = first.change(&[]).unwrap();
        assert!(first.change(&names).is_none());
        t.sidebar.filter.pins = Arc::new(PinOrder::new(&names));
        assert!(!first.current(&t));
        let second = PinTarget::new(&t, 0).unwrap();
        let both = second.change(&names).unwrap();
        assert_eq!(both, ["refs/heads/team/one", "refs/heads/main"]);
        let remove = PinTarget::new(&t, 1).unwrap();
        assert!(remove.pinned);
        assert_eq!(remove.change(&both).unwrap(), ["refs/heads/main"]);
        assert!(remove.change(&[]).is_none());
        t.visited += 1;
        assert!(!remove.current(&t));
        let old = PinTarget::new(&t, 1).unwrap();
        t.requests[Scope::Summary as usize].next();
        assert!(!old.current(&t));
        let old = PinTarget::new(&t, 1).unwrap();
        t.topology_pending = true;
        assert!(!old.current(&t));
        t.topology_pending = false;
        Arc::make_mut(&mut t.refs)[1].id = "b".repeat(40);
        assert!(!old.current(&t));
        let moved = PinTarget::new(&t, 1).unwrap();
        assert!(moved.pinned);
        t.sidebar.pin_owner = Some("2".repeat(64));
        assert!(!moved.current(&t));
    }

    #[test]
    fn only_a_current_complete_refresh_may_drop_names_missing_from_local_refs() {
        let mut t = sample();
        let names = vec![
            "refs/heads/team/one".to_owned(),
            "refs/heads/main".to_owned(),
        ];
        t.sidebar.filter.pins = Arc::new(PinOrder::new(&names));
        assert!(surviving_names(&t.refs, &names).is_none());
        let read = t.topology_read();
        // A sibling worktree changed the list while this one was reading.
        t.sidebar.filter.pins = Arc::new(PinOrder::new(&names[..1]));
        assert!(!read.owns_pins(&t));
        let read = t.background_topology_read();
        t.sidebar.filter.text = "does not exist".into();
        assert!(t.sidebar.filter.rows(&[], &t.refs, || false).is_empty());
        assert!(t.finish_background_topology(&read));
        assert!(read.owns_pins(&t));
        assert!(!t.finish_background_topology(&read));
        assert!(surviving_names(&t.refs, &names).is_none());
        let remaining = &t.refs[1..]; // same-named tag still exists
        assert_eq!(surviving_names(remaining, &names).unwrap(), &names[..1]);
        assert!(surviving_names(&[], &names).unwrap().is_empty());
    }

    #[test]
    fn manager_observes_deletion_before_late_background_and_same_name_recreation() {
        let mut t = sample();
        let names = vec![
            "refs/heads/main".to_owned(),
            "refs/heads/team/one".to_owned(),
        ];
        t.sidebar.filter.pins = Arc::new(PinOrder::new(&names));
        let old = t.background_topology_read();
        let manager = t.topology_read();
        // The same-named tag still exists. A complete read must prune main
        // even when the manager itself is displaying tags or a filtered list.
        let shortened = Topology {
            refs: Arc::new(t.refs[1..].to_vec()),
            trees: Arc::default(),
        };
        let original = t.install_topology(&manager, shortened.clone()).unwrap();
        assert!(manager.owns_pins(&t));
        assert!(Arc::ptr_eq(&shortened.refs, &t.refs));
        assert!(Arc::ptr_eq(&shortened.trees, &t.trees));
        let kept = surviving_names(&t.refs, &names).unwrap();
        assert_eq!(kept, &names[1..]);
        t.sidebar.filter.pins = Arc::new(PinOrder::new(&kept));
        assert!(!t.topology_pending);
        let newer = t.background_topology_read();
        assert!(!t.finish_background_topology(&old));
        assert!(t.topology_pending);
        assert!(t.install_topology(&old, original.clone()).is_none());
        assert!(Arc::ptr_eq(&shortened.refs, &t.refs));
        assert!(t.finish_background_topology(&newer));
        t.install_topology(&newer, original).unwrap();
        assert!(!PinTarget::new(&t, 0).unwrap().pinned);
        assert!(PinTarget::new(&t, 1).unwrap().pinned);
    }

    #[test]
    fn topology_rejects_stale_manager_other_checkout_and_previous_load() {
        let mut t = sample();
        let data = Topology {
            refs: Arc::default(),
            trees: Arc::default(),
        };
        let stale = t.topology_read();
        let fresh = t.background_topology_read();
        assert!(t.finish_background_topology(&fresh));
        t.install_topology(&fresh, data.clone()).unwrap();
        assert!(t.install_topology(&stale, data.clone()).is_none());
        assert!(t.install_topology(&fresh, data.clone()).is_none());
        let prior_load = t.topology_read();
        t.requests[Scope::Load as usize].next();
        assert!(t.install_topology(&prior_load, data.clone()).is_none());
        let prior_owner = t.topology_read();
        t.sidebar.pin_owner = Some("2".repeat(64));
        assert!(t.install_topology(&prior_owner, data.clone()).is_none());
        let parked = t.topology_read();
        t.parked = true;
        assert!(t.install_topology(&parked, data).is_none());
    }
}
