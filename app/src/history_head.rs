//! HEAD follows the actual checkout. The first displayed row may instead
//! belong to another branch or a sparse query, and has its own scroll action.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct HeadFrame {
    list: HistoryFrame,
    outline: worker::Key,
}

impl Tab {
    fn head_frame(&self) -> Option<HeadFrame> {
        let repo = self.repo.as_ref()?;
        repo.head.as_ref()?;
        let list = self.history_frame();
        if self.demo
            || !self.accepts_history_frame(list)
            || self.panel.menu.is_some()
            || self.panel.selection.is_some()
            || self.panel.jump.is_some()
            || (repo.branch.is_some()
                && (self.topology_pending || self.current_branch_index().is_none()))
        {
            return None;
        }
        Some(HeadFrame {
            list,
            outline: self.key(Scope::Summary),
        })
    }

    fn center_selected_head(&mut self, oid: &str) -> bool {
        if !self.query.is_empty()
            || self.history.query.search.is_some()
            || !matches!(&self.target, Some(DiffTarget::Commit(id)) if id == oid)
        {
            return false;
        }
        let Some(row) = self
            .history
            .index(oid)
            .filter(|i| self.selected == Some(*i))
            .and_then(|i| self.visible.binary_search(&i).ok())
        else {
            return false;
        };
        // Returning to a still-selected HEAD should not add a duplicate
        // visit, discard Forward, or force the selected file to reload.
        self.highlight_selection();
        self.list_scroll
            .scroll_to_item_strict(row, ScrollStrategy::Center);
        true
    }

    fn scroll_history_top(&self, frame: HistoryFrame) -> bool {
        if !self.accepts_history_frame(frame)
            || self.visible.is_empty()
            || self.panel.menu.is_some()
        {
            return false;
        }
        self.list_scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
        self.report_history("scroll-top");
        true
    }
}

fn unchanged_head(before: &Repository, fresh: &Repository) -> bool {
    before.same_checkout(fresh)
        && before.head.is_some()
        && before.head == fresh.head
        && before.branch == fresh.branch
}

impl Shell {
    fn locate_head(&mut self, frame: HeadFrame, w: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_history_frame(frame.list) || self.search.read(cx).is_composing() {
            return;
        }
        let t = &mut self.tabs[self.active];
        if t.head_frame() != Some(frame) || t.side_composing(cx) {
            return;
        }
        let Some(repo) = t.repo.clone() else { return };
        let Some(oid) = repo.head.clone() else { return };
        t.panel.locator.next();
        let cancel = t.panel.locator.token.clone();
        cx.spawn_in(w, async move |this, cx| {
            let expected = repo.clone();
            let worker = cancel.clone();
            let verified = cx
                .background_executor()
                .spawn(async move {
                    expected
                        .git()
                        .open(&expected.root, &worker)
                        .is_ok_and(|fresh| unchanged_head(&expected, &fresh))
                })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                if cancel.is_cancelled()
                    || !s.accepts_history_frame(frame.list)
                    || s.search.read(cx).is_composing()
                {
                    return;
                }
                let tab = &mut s.tabs[s.active];
                if tab.head_frame() != Some(frame)
                    || tab.side_composing(cx)
                    || tab.repo.as_ref().is_none_or(|r| !unchanged_head(&repo, r))
                {
                    return;
                }
                if !verified {
                    s.notice = "无法确认当前工作树和 HEAD，请刷新后重试。".into();
                    cx.notify();
                    return;
                }
                if repo.branch.is_some() {
                    s.settings.collapse_sidebar = false;
                    tab.reveal_current_branch(&s.jobs, w, cx);
                }
                if tab.center_selected_head(&oid) {
                    s.focus.focus(w, cx);
                } else {
                    s.jump(&oid, w, cx);
                }
                trace(s.startup, "history-head");
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn history_head_button(&self, t: &Tab, p: Colors, cx: &Context<Shell>) -> Div {
        let frame = t.head_frame();
        let available = frame.is_some();
        let label = match &t.repo {
            Some(r) if r.head.is_none() => "当前分支尚无提交".to_owned(),
            Some(r) if r.branch.is_none() => "定位分离的 HEAD，不选择同名分支或标签".to_owned(),
            _ => "定位 HEAD，并在侧栏展开当前本地分支".to_owned(),
        };
        // A press in a previous visit cannot land on another checkout.
        row().flex_shrink_0().child(
            row()
                .id(t
                    .history_frame()
                    .element(&format!("head-{}-{available}", t.key(Scope::Summary).2)))
                .child(
                    btn("history-head", p, false)
                        .px_1()
                        .text_size(p.font(12.))
                        .child("HEAD")
                        .aria_label("定位 HEAD")
                        .tooltip(tip(label, p))
                        .when(!available, |d| d.opacity(0.4).cursor_default())
                        .when_some(frame, |d, shown| {
                            d.on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                if e.click_count() == 1 {
                                    s.locate_head(shown, w, cx);
                                }
                            }))
                        }),
                ),
        )
    }

    pub(super) fn history_scroll_buttons(
        &self,
        frame: HistoryFrame,
        compact: bool,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        row()
            .id(frame.element("history-scroll"))
            .flex_shrink_0()
            .gap(px(if compact { 1. } else { 4. }))
            .child(
                btn("history-top", p, false)
                    .h(px(23.))
                    .px_1()
                    .aria_label("回顶")
                    .when(compact, |b| b.w(px(19.)).px_0().justify_center())
                    .child(if compact { "↑" } else { "回顶" })
                    .tooltip(tip("回顶，保留选择与差异", p))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.accepts_history_frame(frame)
                            && s.tabs[s.active].scroll_history_top(frame)
                        {
                            s.tabs[s.active].focus_history_viewport();
                            cx.notify();
                        }
                    })),
            )
            .child(self.history_reveal_button(frame, compact, p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, DiffTarget, Scope, Tab, unchanged_head};
    use crate::history::tests::history;
    use crate::open_location::companion_tests::{Sample, init};
    use gpui::ScrollStrategy;
    use revgrove_git::{Ref, RefKind};

    #[test]
    fn head_requires_the_same_checkout_branch_oid_and_visit_but_allows_detached() {
        let sample = Sample::new();
        let mut repo = init(&sample.0);
        let mut tab = Tab::new(1, repo.root.clone(), false);
        tab.repo = Some(repo.clone());
        assert!(tab.head_frame().is_none());
        assert!(!unchanged_head(&repo, &repo));
        let head = "a".repeat(40);
        repo.head = Some(head.clone());
        repo.branch = Some("team/main".to_owned());
        tab.repo = Some(repo.clone());
        assert!(tab.head_frame().is_none());
        let local = Ref {
            full_name: "refs/heads/team/main".into(),
            name: "team/main".into(),
            kind: RefKind::Local,
            current: true,
            id: head.clone(),
            upstream: None,
        };
        let tag = Ref {
            full_name: "refs/tags/team/main".into(),
            current: false,
            kind: RefKind::Tag,
            ..local.clone()
        };
        tab.refs = Arc::new(vec![tag.clone()]);
        assert!(tab.head_frame().is_none());
        tab.refs = Arc::new(vec![local, tag]);
        let frame = tab.head_frame().unwrap();
        assert_eq!(tab.current_branch_index(), Some(0));
        assert!(unchanged_head(&repo, tab.repo.as_ref().unwrap()));
        tab.requests[Scope::Summary as usize].next();
        assert!(tab.head_frame() != Some(frame));
        let before = tab.head_frame();
        tab.visited += 1;
        assert!(tab.head_frame() != before);
        tab.topology_pending = true;
        assert!(tab.head_frame().is_none());
        tab.topology_pending = false;
        let mut moved = repo.clone();
        moved.head = Some("b".repeat(40));
        assert!(!unchanged_head(&repo, &moved));
        tab.repo = Some(moved);
        assert!(tab.head_frame().is_none());
        let mut other = repo.clone();
        other.root = other.root.join("other");
        assert!(!unchanged_head(&repo, &other));
        let mut detached = repo.clone();
        detached.branch = None;
        assert!(!unchanged_head(&repo, &detached));
        assert!(unchanged_head(&detached, &detached));
        tab.repo = Some(detached);
        assert!(tab.head_frame().is_some());
        assert_eq!(tab.current_branch_index(), None);
    }

    #[test]
    fn top_only_scrolls_and_recentering_a_selected_head_reveals_its_lane() {
        let mut t = Tab::new(7, "repo".into(), false);
        assert!(!t.scroll_history_top(t.history_frame()));
        t.history = Arc::new(history(&[
            ("n0", &["p0"]),
            ("n1", &["p1"]),
            ("n2", &["p2"]),
            ("n3", &["p3"]),
            ("n4", &["p4"]),
            ("n5", &["p5"]),
            ("n6", &["p6"]),
            ("n7", &["p7"]),
            ("n8", &["p8"]),
            ("head", &["p9"]),
        ]));
        t.visible = (0..10).collect();
        t.panel.width = 460.;
        t.panel.lane_limit = 6;
        t.selected = Some(9);
        t.target = Some(DiffTarget::Commit("head".into()));
        t.file = Some(4);
        t.remember_position();
        let trail = t.panel.trail.counts();
        let frame = t.history_frame();
        let lane = t.history.graph.row(9).unwrap().column;
        assert!(!t.viewport().columns().contains(&lane));
        assert!(t.center_selected_head("head"));
        assert!(t.viewport().columns().contains(&lane));
        let column = t.panel.first_column;
        assert!(t.scroll_history_top(frame));
        let scroll = t.list_scroll.0.borrow().deferred_scroll_to_item.unwrap();
        assert_eq!(scroll.item_index, 0);
        assert_eq!(scroll.strategy, ScrollStrategy::Top);
        assert!(scroll.scroll_strict);
        assert_eq!(t.panel.first_column, column);
        assert_eq!(t.panel.trail.counts(), trail);
        assert_eq!(t.history_frame(), frame);
        assert_eq!((t.selected, t.file), (Some(9), Some(4)));
        assert_eq!(t.target, Some(DiffTarget::Commit("head".into())));
        t.panel.filter.next();
        t.visible = vec![4, 9];
        t.query = "narrow".into();
        assert!(!t.scroll_history_top(frame));
        assert!(!t.center_selected_head("head"));
        assert!(t.scroll_history_top(t.history_frame()));
        assert_eq!(t.query, "narrow");
        assert_eq!(t.visible, [4, 9]);
        assert_eq!(t.selected, Some(9));
    }
}
