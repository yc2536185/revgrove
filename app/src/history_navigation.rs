//! Tab-local commit visits. Store object IDs and query inputs, never an Arc
//! to an old History. Moving within the current list needs no history query.
use super::*;
use crate::glyph::{Glyph, draw};
use crate::preferences::SideButtons;
use std::collections::VecDeque;

pub(super) const MAX_VISITS: usize = 64;

#[derive(Clone, Default, PartialEq, Eq)]
struct Place {
    id: Option<String>,
    base: Option<String>,
    ancestor: Option<relations::AncestryView>,
    snapshot: Option<(String, DiffTarget)>,
    directory: Option<directory::Directory>,
    details: bool,
    scope: HistoryScope,
    label: Option<String>,
    first_parent: bool,
    mode: Search,
    expression_pending: bool,
    query: String,
    depth: usize,
}

/// Only IDs and query inputs survive eviction. No old row or graph is kept.
pub(crate) struct ParkedComparison(Box<Place>);

fn snapshot_rows(
    a: &str,
    b: &str,
    lookup: impl Fn(&str) -> Option<usize>,
) -> (Option<usize>, Option<usize>) {
    let right = lookup(b);
    (right, lookup(a).filter(|i| Some(*i) != right))
}

impl Place {
    fn resolve(
        &self,
        lookup: impl Fn(&str) -> Option<usize>,
    ) -> (Option<usize>, Option<usize>, bool) {
        // Pinned snapshots remain valid if neither endpoint is a result row.
        // Use the actual range (including an explicit merge base) in order.
        if let Some((_, DiffTarget::Range(a, b))) = &self.snapshot {
            let (row, base) = snapshot_rows(a, b, lookup);
            return (row, base, false);
        }
        let row = self.id.as_deref().and_then(&lookup);
        let base = self.base.as_deref().and_then(lookup);
        (
            row,
            base,
            self.id.is_some() != row.is_some() || self.base.is_some() != base.is_some(),
        )
    }
}

#[derive(Default)]
pub(super) struct Trail {
    past: VecDeque<Place>,
    future: VecDeque<Place>,
    pending: Option<Place>,
    resuming: bool,
}

impl Trail {
    fn push(stack: &mut VecDeque<Place>, place: Place) {
        if stack.back() == Some(&place) {
            return;
        }
        if stack.len() == MAX_VISITS {
            stack.pop_front();
        }
        stack.push_back(place);
    }

    fn remember(&mut self, current: Place) {
        self.future.clear();
        Self::push(&mut self.past, current);
    }

    fn step(&mut self, current: Place, forward: bool) -> Option<Place> {
        let (take, save) = if forward {
            (&mut self.future, &mut self.past)
        } else {
            (&mut self.past, &mut self.future)
        };
        while let Some(place) = take.pop_back() {
            if place != current {
                Self::push(save, current);
                return Some(place);
            }
        }
        None
    }

    pub(super) fn counts(&self) -> [usize; 2] {
        [self.past.len(), self.future.len()]
    }
    pub(super) fn restoring(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn cancel(&mut self) {
        self.pending = None;
        self.resuming = false;
    }
}

impl Tab {
    /// Anchor the new read-only window at B. Neither the first history
    /// page nor a later refresh may substitute the current branch tip.
    pub(crate) fn queue_window_view(&mut self, view: crate::snapshot::Target, topo: bool) {
        use crate::snapshot::Target;
        let id = match &view {
            Target::Commit(id) => id,
            Target::Compare { b, .. } => b,
        };
        self.panel.scope = HistoryScope::Tip(id.clone());
        self.panel.tip_label = Some(format!("从 {} 开始", short(id)));
        self.panel.first_parent = false;
        self.query.clear();
        self.panel.quick.clear();
        self.panel.desired = self.panel.query("", topo);
        let mut place = self.position();
        place.id = Some(id.clone());
        place.details = matches!(&view, Target::Commit(_));
        if let Target::Compare { a, b, base } = view {
            let (label, pair, ancestor) = relations::AncestryView::window_comparison(a, b, base);
            place.snapshot = Some((label, pair));
            place.ancestor = ancestor;
        }
        self.panel.trail.pending = Some(place);
    }

    fn visible_snapshot_rows(&self, a: &str, b: &str) -> (Option<usize>, Option<usize>) {
        snapshot_rows(a, b, |id| {
            self.history
                .index(id)
                .filter(|i| self.visible.binary_search(i).is_ok())
        })
    }

    // Passive updates to the same graph must not choose a fallback row or
    // start a fresh diff. B may enter the loaded pages only on a later append.
    pub(super) fn sync_snapshot_rows(&mut self) -> bool {
        let (Some(_), Some(DiffTarget::Range(a, b))) = (&self.custom_compare, &self.target) else {
            return false;
        };
        let rows = self.visible_snapshot_rows(a, b);
        if (self.selected, self.base) != rows {
            (self.selected, self.base) = rows;
            self.highlight_selection();
        }
        true
    }

    pub(super) fn bind_snapshot_rows(&mut self, a: &str, b: &str) {
        // If B is filtered out or on another page, a previous commit must
        // not be offered to BranchHere / TagHere on its behalf.
        let (selected, base) = self.visible_snapshot_rows(a, b);
        self.panel.selection = None;
        self.selected = selected;
        self.base = base;
        if let Some(pos) = selected.and_then(|i| self.visible.binary_search(&i).ok()) {
            self.list_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
        self.highlight_selection();
    }

    pub(crate) fn history_popup_open(&self) -> bool {
        self.panel.menu.is_some() || self.panel.picker.is_some()
    }

    pub(super) fn neighbour_source(&self) -> Option<&str> {
        if !self.settled()
            || self.panel.menu.is_some()
            || self.panel.picker.is_some()
            || self.panel.selection.is_some()
            || self.panel.trail.restoring()
        {
            return None;
        }
        self.current_history_id()
    }

    fn can_travel(&self, visit: HistoryVisit, forward: bool) -> bool {
        self.history_visit() == visit
            && self.settled()
            && self.panel.menu.is_none()
            && !self.panel.trail.restoring()
            && self.panel.trail.counts()[usize::from(forward)] != 0
    }

    fn settled(&self) -> bool {
        !self.loading
            && !self.panel.filtering
            && self.panel.due.is_none()
            && !self.panel.opening
            && !self.show_local
            && !self.demo
    }

    fn position(&self) -> Place {
        let oid = |row: Option<usize>| {
            row.and_then(|i| self.history.commits.get(i))
                .map(|c| c.id.clone())
        };
        Place {
            id: oid(self.selected),
            base: oid(self.base),
            ancestor: self.active_base().cloned(),
            snapshot: self.custom_compare.clone().zip(self.target.clone()),
            directory: self.panel.directory.clone(),
            details: self.detail_open,
            scope: self.panel.scope.clone(),
            label: self.panel.tip_label.clone(),
            first_parent: self.panel.first_parent,
            mode: self.panel.search,
            expression_pending: self.panel.regex.waiting(),
            query: self.query.clone(),
            depth: self.limit.max(PAGE),
        }
    }

    pub(crate) fn parked_comparison(&self) -> Option<ParkedComparison> {
        // A second eviction may happen before a pending quick filter replies.
        let place = if let Some(place) = &self.panel.trail.pending {
            place.snapshot.as_ref()?;
            place.clone()
        } else {
            self.custom_compare.as_ref()?;
            if self.panel.desired != self.history.query
                || self.panel.filtering
                || self.panel.due.is_some()
            {
                return None;
            }
            self.position()
        };
        matches!(place.snapshot, Some((_, DiffTarget::Range(..))))
            .then(|| ParkedComparison(Box::new(place)))
    }

    pub(super) fn queue_comparison(&mut self, saved: ParkedComparison) {
        let place = *saved.0;
        if place.mode == self.panel.search
            && place.query == self.query
            && place.scope == self.panel.scope
            && place.first_parent == self.panel.first_parent
            && place.expression_pending == self.panel.regex.waiting()
        {
            self.panel.trail.pending = Some(place);
            self.panel.trail.resuming = true;
        }
    }

    pub(super) fn remember_position(&mut self) {
        if self.settled() && !self.panel.trail.restoring() {
            self.panel.trail.remember(self.position());
        }
        self.panel.trail.cancel();
    }

    pub(crate) fn visit_commit(&mut self, index: usize, compare: bool, jobs: &Jobs) {
        if self.selected != Some(index) || self.base.is_some() || self.custom_compare.is_some() {
            self.remember_position();
        }
        self.choose(index, compare, jobs);
        self.report_history("visit");
    }

    // Called only after both the correct generation and its quick filter
    // have completed. A changed ref must never select a replacement row.
    pub(super) fn finish_recall(&mut self, jobs: &Jobs) {
        let Some(place) = self.panel.trail.pending.take() else {
            return;
        };
        let resumed = std::mem::take(&mut self.panel.trail.resuming);
        let lookup = |id: &str| {
            self.history
                .index(id)
                .filter(|i| self.visible.binary_search(i).is_ok())
        };
        let (row, base, lost) = place.resolve(lookup);
        if let Some((title, target)) = place.snapshot
            && self.show_snapshot(target, title, jobs)
        {
            self.selected = row;
            self.base = base;
            self.panel.ancestor = place.ancestor;
            self.highlight_selection();
        } else if let Some(i) = row {
            if self.detail_open != place.details {
                self.metadata.clear();
                self.detail_open = place.details;
            }
            self.selected = base;
            self.choose(i, base.is_some(), jobs);
        } else {
            self.clear_history_selection();
        }
        if let Some(pos) = row.and_then(|i| self.visible.binary_search(&i).ok()) {
            self.list_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
        if lost {
            self.problem = "部分提交已不在原查询范围内，请用全仓 ID 定位".into();
        }
        self.report_history(if resumed {
            "comparison-resumed"
        } else {
            "recalled"
        });
    }

    fn recall(&mut self, place: Place, topo: bool, jobs: &Jobs) {
        let p = &mut self.panel;
        p.picker = None;
        p.hints.clear();
        p.directory = place.directory.clone();
        p.selection = None;
        p.scope = place.scope.clone();
        p.tip_label = place.label.clone();
        p.first_parent = place.first_parent;
        p.search = place.mode;
        p.menu = None;
        p.jump = None;
        let query = p.query(&place.query, topo);
        let quick = if query.search.is_none() {
            place.query.to_lowercase()
        } else {
            String::new()
        };
        let same_filter = p.quick == quick;
        let reload = p.regex.waiting()
            || self.history.query != query
            || (self.history.next.is_some() && place.depth > self.history.commits.len());
        self.query = place.query.clone();
        p.desired = query;
        p.quick = quick;
        p.accepting_preload = false;
        p.fetch = false;
        p.due = None;
        let waiting = place.expression_pending
            && matches!(p.desired.search, Some(HistorySearch::ChangedLinesRegex(_)));
        if reload || waiting {
            self.limit = place.depth;
        }
        p.trail.pending = Some(place);
        p.trail.resuming = false;
        if waiting {
            // An explicit A/B comparison is independent of the unsubmitted
            // expression. Resolve the OIDs against the empty graph, without
            // running -G or substituting a previously selected history row.
            p.regex = RegexState::Editing;
            p.request.next();
            self.hold_expression(jobs);
            self.finish_recall(jobs);
            return;
        }
        p.regex = RegexState::Ready;
        self.problem.clear();
        if reload {
            self.start_load(jobs, false);
        } else if same_filter {
            self.finish_recall(jobs);
        } else {
            self.filter_loaded(0, jobs);
            if !self.panel.filtering {
                self.finish_recall(jobs);
            }
        }
    }
}

impl Shell {
    pub(crate) fn directory_history(
        &mut self,
        id: String,
        folder: PathBuf,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.path_history(id, folder, true, w, cx)
    }
    pub(crate) fn path_history(
        &mut self,
        id: String,
        folder: PathBuf,
        is_directory: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = folder
            .to_str()
            .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        else {
            self.notice = "路径无法放入单行搜索栏".into();
            cx.notify();
            return;
        };
        let path = path.replace('\\', "/");
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| !t.demo && t.repo.is_some())
        else {
            return;
        };
        t.remember_position();
        t.show_local = false;
        t.panel.menu = None;
        t.panel.jump = None;
        t.panel.scope = HistoryScope::Tip(id.clone());
        t.panel.tip_label = Some(format!(
            "{} · {}",
            if is_directory { "目录" } else { "文件" },
            short(&id)
        ));
        t.panel.first_parent = false;
        t.panel.search = Search::Path;
        t.panel.directory = is_directory.then(|| directory::Directory {
            tip: id,
            path: PathBuf::from(&path),
            all: false,
        });
        t.query = path.clone();
        self.search
            .update(cx, |f, c| f.set_value(path.clone(), w, c));
        t.history_input(&path, self.settings.topo, &self.jobs, false);
        if !t.loading
            && let Some(i) = t.selected
        {
            t.choose(i, false, &self.jobs);
        }
        self.overview = false;
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn travel(&mut self, forward: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open() || self.overview || self.search.read(cx).is_composing() {
            return;
        }
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.settled() && t.panel.menu.is_none())
        else {
            return;
        };
        let Some(place) = t.panel.trail.step(t.position(), forward) else {
            return;
        };
        t.recall(place, self.settings.topo, &self.jobs);
        self.search
            .update(cx, |field, c| field.set_value(t.query.clone(), w, c));
        self.focus.focus(w, cx);
        cx.notify();
    }

    // Ctrl+Alt+Up/Down must reach the same Diff route as Ctrl+Alt+Home/End.
    // Alt and Alt+Shift arrows remain reserved even if there is no neighbour.
    pub(crate) fn history_handles_arrow(key: &Keystroke) -> bool {
        key.modifiers.alt && !key.modifiers.control && matches!(key.key.as_str(), "up" | "down")
    }

    pub(crate) fn history_navigation_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &ev.keystroke;
        let m = key.modifiers;
        // Consume these combinations before plain up/down can choose an
        // unrelated row, including when a menu, IME or selection is active.
        if Self::history_handles_arrow(key) {
            if !m.platform
                && !ev.is_held
                && self.focus.is_focused(w)
                && !self.search.read(cx).is_composing()
            {
                self.step_neighbour(key.key == "up", m.shift, w, cx);
            }
            return true;
        }
        if self.history_ref_key(ev, w, cx)
            || self.reveal_history_key(ev, w, cx)
            || self.selection_key(ev, w, cx)
        {
            return true;
        }
        if !m.alt
            || m.shift
            || m.control
            || m.platform
            || !self.focus.is_focused(w)
            || self.overview
            || !self.can_open()
            || self
                .tabs
                .get(self.active)
                .is_none_or(|t| t.show_local || t.demo || t.panel.menu.is_some())
        {
            return false;
        }
        match key.key.as_str() {
            "left" | "right" => {
                if !ev.is_held {
                    self.travel(key.key == "right", w, cx);
                }
                true
            }
            _ => false,
        }
    }

    // Reuse the existing option row instead of covering graph rows or
    // reserving extra toolbar space. The Relations button also works on
    // narrow windows where the two toolbar arrows are not shown.
    pub(super) fn open_listed_neighbours(
        &mut self,
        visit: HistoryVisit,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let Some(tab) = self.active_history_visit(visit) else {
            return;
        };
        if self.search.read(cx).is_composing()
            || (tab.panel.menu != Some(Menu::Neighbours) && tab.neighbour_source().is_none())
        {
            return;
        }
        self.history_menu(Menu::Neighbours);
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(super) fn listed_neighbour_controls(&self, p: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let tab = &self.tabs[self.active];
        let frame = tab.history_frame();
        let ready = tab.accepts_history_frame(frame) && tab.current_history_id().is_some();
        let mut controls = row()
            .id(frame.element("listed-neighbours"))
            .flex_wrap()
            .gap_1()
            .child(badge(p, "当前列表"));
        for (id, children, code, label, shortcut) in [
            (
                "history-listed-child",
                true,
                "\u{e74a}",
                "子提交",
                "Alt+Shift+↑",
            ),
            (
                "history-listed-parent",
                false,
                "\u{e74b}",
                "父提交",
                "Alt+Shift+↓",
            ),
        ] {
            controls = controls.child(
                btn(id, p, false)
                    .h(px(23.))
                    .px_1()
                    .gap_1()
                    .child(icon(code))
                    .child(label)
                    .tooltip(tip(format!("保留筛选，定位直接{label} · {shortcut}"), p))
                    .when(!ready, |d| d.opacity(0.45).cursor_default())
                    .when(ready, |d| {
                        d.on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                            if !e.is_right_click()
                                && s.accepts_history_frame(frame)
                                && s.tabs[s.active].panel.menu == Some(Menu::Neighbours)
                                && !s.search.read(cx).is_composing()
                            {
                                s.close_history_menu();
                                s.step_neighbour(children, true, w, cx);
                                cx.notify();
                            }
                        }))
                    }),
            );
        }
        controls
    }

    pub(super) fn travel_controls(&self, t: &Tab, p: Colors, cx: &Context<Self>) -> Div {
        let mut controls = row().gap_1();
        let visit = t.history_visit();
        let mouse = self.settings.choices.side_buttons == SideButtons::History;
        for (id, forward, glyph, caption) in [
            (
                "history-back",
                false,
                Glyph::Back,
                if mouse {
                    "后退 · Alt+← · 列表内鼠标后退键"
                } else {
                    "后退 · Alt+←"
                },
            ),
            (
                "history-forward",
                true,
                Glyph::Forward,
                if mouse {
                    "前进 · Alt+→ · 列表内鼠标前进键"
                } else {
                    "前进 · Alt+→"
                },
            ),
        ] {
            // Opacity reflects this paint. Back can enable Forward before a
            // new frame, so always route the click through the current trail.
            let enabled = t.can_travel(visit, forward);
            controls = controls.child(
                btn(id, p, false)
                    .px_1()
                    .child(draw(glyph, 15.))
                    .tooltip(tip(caption, p))
                    .when(!enabled, |d| d.opacity(0.4))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.tabs
                            .get(s.active)
                            .is_some_and(|t| t.can_travel(visit, forward))
                        {
                            s.travel(forward, w, cx)
                        }
                    })),
            );
        }
        controls = controls.child(self.history_head_button(t, p, cx));
        if self.nav.width >= 1190. {
            let enabled = self.can_open() && t.neighbour_source().is_some();
            for (id, children, code, label, shortcut) in [
                (
                    "history-child",
                    true,
                    "\u{e74a}",
                    "转到直接子提交 · Alt+↑",
                    "Alt+Shift+↑",
                ),
                (
                    "history-parent",
                    false,
                    "\u{e74b}",
                    "转到直接父提交 · Alt+↓",
                    "Alt+Shift+↓",
                ),
            ] {
                controls = controls.child(
                    btn(id, p, false)
                        .px_1()
                        .child(icon(code))
                        .aria_label(label)
                        .tooltip(tip(
                            format!(
                                "{label}\n右键打开当前列表导航 · Shift 点击或 {shortcut} 直接定位"
                            ),
                            p,
                        ))
                        .when(!enabled, |d| d.opacity(0.45))
                        .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                            if !event.is_right_click() && s.active_history_visit(visit).is_some() {
                                s.step_neighbour(children, event.modifiers().shift, w, cx)
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, _, w, cx| s.open_listed_neighbours(visit, w, cx)),
                        ),
                );
            }
        }
        controls
    }

    // Bind exactly one surface. A side click over the graph bubbles to the
    // window in tab mode, but never moves both the selection and the tab.
    pub(crate) fn mouse_navigation(
        &self,
        mut area: Div,
        target: SideButtons,
        cx: &Context<Self>,
    ) -> Div {
        if self.settings.choices.side_buttons != target {
            return area;
        }
        for (direction, forward) in [
            (NavigationDirection::Back, false),
            (NavigationDirection::Forward, true),
        ] {
            area = area.on_mouse_down(
                MouseButton::Navigate(direction),
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    if s.settings.choices.side_buttons != target
                        || e.first_mouse
                        || e.modifiers.modified()
                        || s.overview
                        || !s.focus.is_focused(w)
                        || !s.can_open()
                        || s.drag != 0
                        || s.scroll_drag.is_some()
                        || cx.has_active_drag()
                        || s.search.read(cx).is_composing()
                        || s.tabs.get(s.active).is_none_or(Tab::history_popup_open)
                    {
                        return;
                    }
                    match target {
                        SideButtons::History => s.travel(forward, w, cx),
                        SideButtons::Tabs if s.tabs.len() > 1 => s.step_tab(!forward, w, cx),
                        SideButtons::Tabs => {}
                    }
                }),
            );
        }
        area
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Jobs, MAX_VISITS, PAGE, Place, Tab, Trail};
    fn at(i: usize) -> Place {
        Place {
            id: Some(i.to_string()),
            depth: PAGE,
            ..Place::default()
        }
    }

    #[test]
    fn revisiting_a_failed_expression_restores_unsubmitted_text_only() {
        use super::{HistorySearch, RegexState, Search};
        let (jobs, _) = Jobs::new();
        let mut tab = Tab::new(8, "sample".into(), false);
        tab.query = "[".into();
        tab.panel.search = Search::LineRegex;
        tab.panel.regex = RegexState::Failed;
        let waiting = tab.position();
        assert!(waiting.expression_pending);
        tab.panel.search = Search::Quick;
        tab.panel.regex = RegexState::Ready;
        tab.query.clear();
        tab.recall(waiting, false, &jobs);
        assert_eq!(tab.query, "[");
        assert!(tab.panel.search == Search::LineRegex && tab.panel.regex == RegexState::Editing);
        assert_eq!(
            tab.panel.desired.search,
            Some(HistorySearch::ChangedLinesRegex("[".into()))
        );
        assert!(!tab.loading && !tab.panel.fetch && !tab.history_due(&jobs));
        assert!(!tab.panel.trail.restoring());
    }

    #[test]
    fn unsubmitted_regex_restores_the_explicit_pair_on_back_refresh_and_cache_eviction() {
        use super::{DiffTarget, RegexState, Scope, Search, relations::AncestryView};
        use crate::{
            open_location::companion_tests::{Sample, init},
            snapshot::Target,
            worker::{Event, Payload},
        };
        use revgrove_git::{CancelToken, run_operation};

        let sample = Sample::new();
        let repo = init(&sample.0);
        let object = |sub, args: &[&str]| {
            let mut cmd = repo.command(sub);
            cmd.args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", sample.0.join("no-config"))
                .env("GIT_AUTHOR_NAME", "Fixture")
                .env("GIT_COMMITTER_NAME", "Fixture")
                .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
            String::from_utf8(run_operation(&mut cmd, None, &CancelToken::new()).unwrap())
                .unwrap()
                .trim()
                .to_owned()
        };
        let tree = object("mktree", &[]);
        let origin = object("commit-tree", &[&tree, "-m", "origin"]);
        let a = object("commit-tree", &[&tree, "-p", &origin, "-m", "A"]);
        let b = object("commit-tree", &[&tree, "-p", &origin, "-m", "B"]);
        let (jobs, events) = Jobs::new();
        for (stage, base) in [
            (RegexState::Editing, None),
            (RegexState::Failed, Some(origin.clone())),
        ] {
            let mut tab = Tab::new(2, repo.root.clone(), false);
            tab.repo = Some(repo.clone());
            let (title, target, ancestor) =
                AncestryView::window_comparison(a.clone(), b.clone(), base.clone());
            tab.panel.search = Search::LineRegex;
            tab.query = "[".into();
            tab.history_input("[", false, &jobs, true);
            tab.panel.regex = stage;
            tab.custom_compare = Some(title);
            tab.target = Some(target.clone());
            tab.panel.ancestor = ancestor;
            let waiting = tab.position();
            let expected = Target::Compare {
                a: a.clone(),
                b: b.clone(),
                base,
            };
            let verify = |tab: &Tab| {
                assert_eq!(tab.snapshot_pair().as_ref(), Some(&expected));
                assert_eq!(tab.target.as_ref(), Some(&target));
                assert!(tab.panel.regex.waiting() && !tab.loading && !tab.panel.fetch);
                assert!(tab.saved.is_none() && !tab.panel.trail.restoring());
                assert!(tab.visible.is_empty() && tab.history.commits.is_empty());
                assert_eq!((tab.selected, tab.base), (None, None));
                assert_eq!(tab.history.query, tab.panel.desired);
                let Event(key, Payload::Files(files)) = events.recv_blocking().unwrap() else {
                    panic!("only a two-tree diff should be requested");
                };
                assert_eq!(key, tab.key(Scope::Detail));
                assert!(files.is_empty());
            };
            // A warm refresh cancels the old detail request and must replace it.
            tab.panel.reset_requests();
            let key = tab.key(Scope::History);
            let old_detail = tab.key(Scope::Detail);
            tab.history_opened(&jobs, false, false);
            assert_eq!(tab.key(Scope::History), key);
            assert_ne!(tab.key(Scope::Detail), old_detail);
            assert!(tab.panel.regex == stage);
            verify(&tab);

            tab.park(&jobs, std::time::Instant::now());
            assert!(tab.saved.as_ref().unwrap().comparison.is_some());
            tab.parked = false;
            let key = tab.key(Scope::History);
            tab.history_opened(&jobs, false, false);
            assert_eq!(tab.key(Scope::History), key);
            assert!(tab.panel.regex == stage);
            verify(&tab);

            tab.target = Some(DiffTarget::Commit(a.clone()));
            tab.custom_compare = None;
            tab.panel.search = Search::Quick;
            tab.panel.regex = RegexState::Ready;
            tab.query.clear();
            tab.recall(waiting, false, &jobs);
            assert!(tab.panel.regex == RegexState::Editing);
            assert_eq!(tab.query, "[");
            verify(&tab);
        }
    }

    #[test]
    fn standalone_ranges_keep_the_real_pair_and_only_use_the_base_for_the_diff() {
        use super::{DiffTarget, HistoryScope};
        use crate::snapshot::Target;
        let mut tab = Tab::new(2, "folder".into(), false);
        tab.queue_window_view(Target::Commit("b".into()), false);
        let p = tab.panel.trail.pending.take().unwrap();
        assert_eq!(p.scope, HistoryScope::Tip("b".into()));
        assert_eq!(p.id.as_deref(), Some("b"));
        assert!(p.details && p.snapshot.is_none());
        for base in [None, Some("base".to_string())] {
            let requested = Target::Compare {
                a: "a".into(),
                b: "b".into(),
                base: base.clone(),
            };
            tab.queue_window_view(requested.clone(), true);
            let p = tab.panel.trail.pending.take().unwrap();
            assert_eq!(p.id.as_deref(), Some("b"));
            assert_eq!(p.scope, HistoryScope::Tip("b".into()));
            let Some((title, target)) = p.snapshot else {
                panic!()
            };
            assert_eq!(
                target,
                DiffTarget::Range(base.clone().unwrap_or("a".into()), "b".into())
            );
            tab.custom_compare = Some(title);
            tab.target = Some(target);
            tab.panel.ancestor = p.ancestor;
            assert_eq!(tab.snapshot_pair().as_ref(), Some(&requested));
            tab.panel.ancestor = None;
            tab.target = None;
            tab.custom_compare = None;
        }
    }

    #[test]
    fn explicit_and_restored_comparisons_select_identical_endpoints() {
        use super::{super::tests::history, DiffTarget};
        let mut tab = Tab::new(1, "fixture".into(), true);
        tab.history = Arc::new(history(&[
            ("head", &["origin"]),
            ("b", &["origin"]),
            ("c", &["origin"]),
            ("origin", &[]),
        ]));
        tab.selected = Some(2);
        tab.visible = vec![0, 1, 2, 3];
        tab.bind_snapshot_rows("head", "b");
        assert_eq!((tab.selected, tab.base), (Some(1), Some(0)));
        tab.custom_compare = Some("title".into());
        tab.target = Some(DiffTarget::Range("head".into(), "b".into()));
        let place = tab.position();
        for visible in [vec![2], vec![0, 2], vec![1, 2], vec![0, 1, 2]] {
            tab.visible = visible;
            tab.selected = Some(2);
            tab.bind_snapshot_rows("head", "b");
            let (selected, base, lost) =
                place.resolve(|id| tab.history.index(id).filter(|i| tab.visible.contains(i)));
            assert!(!lost);
            assert_eq!((tab.selected, tab.base), (selected, base));
            assert_ne!(tab.selected, Some(2));
        }
        tab.bind_snapshot_rows("head", "unloaded");
        assert_eq!((tab.selected, tab.base), (None, Some(0)));
        tab.bind_snapshot_rows("unloaded", "b");
        assert_eq!((tab.selected, tab.base), (Some(1), None));
    }

    #[test]
    fn parked_comparisons_never_substitute_fallback_rows() {
        use super::DiffTarget;
        let mut place = at(0);
        place.snapshot = Some((
            "title".into(),
            DiffTarget::Range("left".into(), "right".into()),
        ));
        assert_eq!(
            place.resolve(|id| (id == "0").then_some(0)),
            (None, None, false)
        );
        let lookup = |id: &str| match id {
            "left" => Some(7),
            "right" => Some(4),
            _ => None,
        };
        assert_eq!(place.resolve(lookup), (Some(4), Some(7), false));
        place.snapshot = Some((
            "reversed".into(),
            DiffTarget::Range("right".into(), "left".into()),
        ));
        assert_eq!(place.resolve(lookup), (Some(7), Some(4), false));
        place.snapshot = Some((
            "empty".into(),
            DiffTarget::Range("right".into(), "right".into()),
        ));
        assert_eq!(place.resolve(lookup), (Some(4), None, false));
        place.snapshot = None;
        assert_eq!(place.resolve(lookup), (None, None, true));
    }

    #[test]
    fn forward_uses_the_new_trail_before_a_repaint_and_rejects_an_old_tab_visit() {
        let mut t = Tab::new(4, "repo".into(), false);
        let visit = t.history_visit();
        let old = Place {
            id: Some("old".into()),
            ..Place::default()
        };
        let new = Place {
            id: Some("new".into()),
            ..Place::default()
        };
        t.panel.trail.remember(old.clone());
        assert!(t.can_travel(visit, false));
        assert!(!t.can_travel(visit, true));
        assert!(t.panel.trail.step(new.clone(), false) == Some(old.clone()));
        t.panel.trail.pending = Some(old.clone());
        assert!(!t.can_travel(visit, true));
        t.panel.trail.pending = None;
        assert!(t.can_travel(visit, true));
        t.visited += 1;
        assert!(!t.can_travel(visit, true));
        assert!(t.can_travel(t.history_visit(), true));
        assert!(t.panel.trail.step(old, true) == Some(new));
    }

    #[test]
    fn travel_is_bounded_and_a_new_jump_discards_forward_history() {
        let mut trail = Trail::default();
        for i in 0..100 {
            trail.remember(at(i));
            trail.remember(at(i));
        }
        assert_eq!(trail.counts(), [MAX_VISITS, 0]);
        assert!(trail.step(at(100), false) == Some(at(99)));
        assert!(trail.step(at(99), true) == Some(at(100)));
        let new = trail.step(at(100), false).unwrap();
        trail.remember(new);
        assert_eq!(trail.counts(), [MAX_VISITS, 0]);
        assert!(trail.step(at(101), true).is_none());
    }

    #[test]
    fn restoring_filtered_selection_uses_ids_even_when_rows_shift_or_vanish() {
        use super::super::tests::history;
        let (jobs, _events) = Jobs::new();
        let mut tab = Tab::new(1, "sample".into(), true);
        let old = history(&[("new", &["old"]), ("old", &[])]);
        tab.install_history(Arc::new(old), true, true, &jobs);
        tab.choose(1, false, &jobs);
        tab.choose(0, true, &jobs);
        let place = tab.position();
        tab.panel.trail.pending = Some(place.clone());
        tab.install_history(
            Arc::new(history(&[
                ("later", &["new"]),
                ("new", &["old"]),
                ("old", &[]),
            ])),
            true,
            true,
            &jobs,
        );
        assert_eq!((tab.selected, tab.base), (Some(1), Some(2)));
        tab.panel.trail.pending = Some(place);
        tab.install_history(Arc::new(history(&[("other", &[])])), true, true, &jobs);
        assert_eq!((tab.selected, tab.base), (None, None));
        assert!(!tab.problem.is_empty());
    }
}
