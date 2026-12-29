//! A relation panel can show a parent, child or pinned endpoint unrelated
//! to the selected row of the main graph. Scope every action to that panel.
use super::{
    App, ClickEvent, Context, HistoryRelations, Inspector, Scope, Shell, Tab, Window, worker,
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RelationFrame {
    pub serial: usize,
    owner: worker::Key,
    visit: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Control {
    Back,
    Refresh,
    Close,
    Copy,
    Tree,
    Publish,
    Move,
    Tags,
    Compare,
    Swap,
    Bases,
}

impl RelationFrame {
    pub fn new(tab: &Tab) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            serial: NEXT.fetch_add(1, Ordering::Relaxed),
            owner: tab.key(Scope::Load),
            visit: tab.visited,
        }
    }

    pub fn click(
        self,
        action: Control,
        cx: &Context<Shell>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |shell, _, w, cx| shell.relation_control(self, action, w, cx))
    }

    pub fn item(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |shell, _, w, cx| {
            cx.stop_propagation();
            if shell.live_relations(self).is_some() {
                action(shell, w, cx);
            }
        })
    }
}

impl Inspector {
    /// Stamp even the stale view's refresh and close buttons with the visit
    /// that painted them. No other control may operate on stale data.
    pub(super) fn shown(&self, tab: &Tab) -> Option<RelationFrame> {
        if self.tab != tab.id
            || tab.demo
            || self.cancel.is_cancelled()
            || self.review.is_some()
            || self.replay.is_some()
            || self.bases.is_some()
            || self.candidates.is_some()
            || self.neighbours.is_some()
        {
            return None;
        }
        Some(RelationFrame {
            serial: self.graph?.serial,
            owner: tab.key(Scope::Load),
            visit: tab.visited,
        })
    }

    pub(super) fn graph_data(&self, tab: &Tab, shown: RelationFrame) -> Option<&HistoryRelations> {
        if self.graph != Some(shown) || self.shown(tab) != Some(shown) || !self.error.is_empty() {
            return None;
        }
        self.data.as_ref().filter(|data| data.commit.id == self.oid)
    }

    // Only the currently painted refresh/close controls can recover a
    // stale view. Commands acting on an object require a verified center.
    fn target(
        &self,
        tab: &Tab,
        shown: RelationFrame,
        control: Control,
        writable: bool,
    ) -> Option<&str> {
        if self.shown(tab) != Some(shown) {
            return None;
        }
        match control {
            Control::Close | Control::Refresh => Some(&self.oid),
            Control::Back if self.graph == Some(shown) => self.previous.back().map(String::as_str),
            Control::Back => None,
            Control::Publish | Control::Move | Control::Tags if !writable => None,
            _ => Some(&self.graph_data(tab, shown)?.commit.id),
        }
    }

    pub(super) fn install_graph(
        &mut self,
        tab: &Tab,
        request: RelationFrame,
        requested: &str,
        result: Result<HistoryRelations, String>,
    ) -> bool {
        if self.graph != Some(request)
            || self.shown(tab) != Some(request)
            || self.oid != requested
            || self.data.is_some()
            || !self.error.is_empty()
        {
            return false;
        }
        match result {
            Ok(data) if data.commit.id == requested => self.data = Some(data),
            Ok(_) => self.error = "提交关系的对象与请求不一致，请刷新。".into(),
            Err(message) => self.error = message,
        }
        true
    }
}

impl Shell {
    fn graph_window(&self, shown: RelationFrame) -> Option<(&Inspector, &Tab)> {
        if self.overview
            || self.actions.busy
            || self.actions.page.is_some()
            || self.plan.is_some()
            || self.draft_review.is_some()
            || self.session_warning.is_some()
            || self.input_menu.is_some()
        {
            return None;
        }
        let tab = self.tabs.get(self.active)?;
        let panel = self.relations.as_ref()?;
        (panel.shown(tab) == Some(shown)).then_some((panel, tab))
    }

    pub(super) fn live_relations(&self, shown: RelationFrame) -> Option<&HistoryRelations> {
        let (panel, tab) = self.graph_window(shown)?;
        tab.repo.as_ref()?;
        panel.graph_data(tab, shown)
    }

    pub(super) fn relation_control(
        &mut self,
        shown: RelationFrame,
        action: Control,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((panel, tab)) = self.graph_window(shown) else {
            return;
        };
        if tab.repo.is_none() && !matches!(action, Control::Close) {
            return;
        }
        let writable = !self.actions.readonly && tab.repo.as_ref().is_some_and(|r| !r.bare);
        let Some(target) = panel.target(tab, shown, action, writable) else {
            return;
        };
        let oid = target.to_owned();
        match action {
            Control::Back => self.relation_back(w, cx),
            Control::Refresh => self.relate(oid, false, w, cx),
            Control::Close => self.close_relations(w, cx),
            Control::Publish => {
                self.relations = None;
                self.publish_commit(oid, w, cx);
            }
            Control::Move => self.open_branch_move(oid, None, w, cx),
            Control::Tags => self.open_tag_removal(Vec::new(), w, cx),
            Control::Copy => cx.write_to_clipboard(gpui::ClipboardItem::new_string(oid)),
            Control::Tree => {
                self.relations = None;
                self.open_revision(oid, w, cx);
            }
            Control::Compare => self.compare_relations(w, cx),
            Control::Swap => self.swap_relation(cx),
            Control::Bases => {
                // Closing the base chooser reveals this same Inspector again.
                // It must not make a pre-chooser press actionable a second time.
                if let Some(panel) = &mut self.relations {
                    panel.graph = Some(RelationFrame::new(&self.tabs[self.active]));
                }
                self.open_comparison_bases(true, w, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Control, HistoryRelations, Inspector, RelationFrame, Scope, Tab};
    use revgrove_git::RelatedCommit;
    use std::collections::VecDeque;

    // Same short ID and title. Only the full object identifies the center.
    const A: &str = "0123456789abcdef0123456789abcdef0123456a";
    const B: &str = "0123456789abcdef0123456789abcdef0123456b";

    fn data(oid: &str) -> HistoryRelations {
        HistoryRelations {
            commit: RelatedCommit {
                id: oid.into(),
                subject: "same".into(),
                author: String::new(),
                timestamp: 0,
            },
            parents: Vec::new(),
            children: Vec::new(),
            refs: Vec::new(),
            parents_truncated: false,
            children_truncated: false,
            refs_truncated: false,
        }
    }

    fn reject_all(panel: &Inspector, tab: &Tab, shown: RelationFrame) {
        use Control::*;
        assert!(panel.graph_data(tab, shown).is_none());
        for action in [
            Back, Refresh, Close, Copy, Tree, Publish, Move, Tags, Compare, Swap, Bases,
        ] {
            assert!(panel.target(tab, shown, action, true).is_none());
        }
    }

    #[test]
    fn a_parent_visit_uses_the_panel_center_even_if_the_main_selection_changes() {
        let mut tab = Tab::new(19, "repo".into(), false);
        let (_, first) = Inspector::for_graph(&tab, A.into(), VecDeque::new());
        let (mut parent, second) = Inspector::for_graph(&tab, B.into(), [A.to_owned()].into());
        assert_ne!(first.serial, second.serial);
        reject_all(&parent, &tab, first);
        assert!(
            parent
                .target(&tab, second, Control::Publish, true)
                .is_none()
        );
        assert!(parent.install_graph(&tab, second, B, Ok(data(B))));
        reject_all(&parent, &tab, first);
        for selected in [Some(17), None] {
            tab.selected = selected;
            for action in [
                Control::Publish,
                Control::Move,
                Control::Copy,
                Control::Tree,
                Control::Refresh,
            ] {
                assert_eq!(parent.target(&tab, second, action, true), Some(B));
            }
        }
        for action in [Control::Publish, Control::Move, Control::Tags] {
            assert!(parent.target(&tab, second, action, false).is_none());
        }
        assert_eq!(parent.target(&tab, second, Control::Tree, false), Some(B));
        assert_eq!(parent.target(&tab, second, Control::Back, false), Some(A));
    }

    #[test]
    fn returning_to_the_same_oid_rejects_old_success_error_and_press() {
        let tab = Tab::new(1, "repo".into(), false);
        let (_, old) = Inspector::for_graph(&tab, A.into(), VecDeque::new());
        let (_, parent) = Inspector::for_graph(&tab, B.into(), VecDeque::new());
        let (mut back, fresh) = Inspector::for_graph(&tab, A.into(), VecDeque::new());
        for stale in [old, parent] {
            assert!(!back.install_graph(&tab, stale, A, Ok(data(A))));
            assert!(!back.install_graph(&tab, stale, A, Err("late".into())));
            reject_all(&back, &tab, stale);
        }
        assert!(!back.install_graph(&tab, fresh, B, Ok(data(B))));
        assert!(back.data.is_none() && back.error.is_empty());
        assert!(back.install_graph(&tab, fresh, A, Ok(data(A))));
        assert!(!back.install_graph(&tab, fresh, A, Err("duplicate".into())));
        reject_all(&back, &tab, old);
        assert_eq!(back.target(&tab, fresh, Control::Publish, true), Some(A));
        let (mut refreshed, request) = Inspector::for_graph(&tab, A.into(), VecDeque::new());
        assert!(!refreshed.install_graph(&tab, fresh, A, Ok(data(A))));
        assert!(refreshed.install_graph(&tab, request, A, Ok(data(B))));
        assert!(refreshed.data.is_none() && !refreshed.error.is_empty());
        assert!(
            refreshed
                .target(&tab, request, Control::Move, true)
                .is_none()
        );
    }

    #[test]
    fn tab_visits_reload_cancel_and_pin_changes_invalidate_prior_controls() {
        let mut tab = Tab::new(7, "repo".into(), false);
        let (mut panel, shown) = Inspector::for_graph(&tab, A.into(), VecDeque::new());
        let other = Tab::new(8, "repo".into(), false);
        assert!(!panel.install_graph(&other, shown, A, Ok(data(A))));
        assert!(panel.install_graph(&tab, shown, A, Ok(data(A))));
        reject_all(&panel, &other, shown);
        let after_pin = RelationFrame::new(&tab);
        panel.graph = Some(after_pin);
        reject_all(&panel, &tab, shown);
        assert_eq!(
            panel.target(&tab, after_pin, Control::Compare, false),
            Some(A)
        );
        tab.visited += 1;
        reject_all(&panel, &tab, after_pin);
        let (mut pending, request) = Inspector::for_graph(&tab, A.into(), VecDeque::new());
        tab.requests[Scope::Load as usize].next();
        assert!(!pending.install_graph(&tab, request, A, Ok(data(A))));
        reject_all(&pending, &tab, request);
        let recovery = pending.shown(&tab).unwrap();
        assert_eq!(
            pending.target(&tab, recovery, Control::Refresh, false),
            Some(A)
        );
        assert!(
            pending
                .target(&tab, recovery, Control::Publish, true)
                .is_none()
        );
        pending.cancel.cancel();
        reject_all(&pending, &tab, recovery);
    }
}
