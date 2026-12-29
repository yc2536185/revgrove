//! Compare the real A/B, even when the files below the graph show base → B.
//! The inspector owns the Git processes. A jump goes through the ordinary
//! local-ID resolver, so Back restores the exact range and history query.
use super::*;
use crate::snapshot::Target;
use revgrove_git::ComparisonSide;
#[path = "history_candidate_pages.rs"]
mod pages;
#[path = "history_candidate_view.rs"]
mod view;
pub(in crate::history) use pages::Positions;
use pages::{Bookmark, PageState, Turn, generation};

const STALE: &str = "仓库或比较已刷新，请从当前比较重新打开分叉提交。";

pub(super) struct Dialog {
    id: usize,
    owner: worker::Key,
    visit: u64,
    checkout: Option<String>,
    pair: [String; 2],
    restore: Option<Bookmark>,
    sides: Option<[ComparisonSide; 2]>,
    pages: [PageState; 2],
    error: Option<String>,
    active: usize,
    selected: [usize; 2],
    scroll: [UniformListScrollHandle; 2],
}

impl Dialog {
    fn new(t: &Tab, owner: worker::Key) -> Option<Self> {
        if !t.still_showing(owner) || t.panel.trail.restoring() || t.panel.opening {
            return None;
        }
        let Target::Compare { a, b, .. } = t.snapshot_pair()? else {
            return None;
        };
        let pair = [a, b];
        let checkout = t.repo.as_ref().and_then(Repository::checkout_stamp);
        let restore = checkout
            .as_deref()
            .and_then(|stamp| t.panel.candidate_positions.get(stamp, &pair));
        Some(Self {
            id: generation(),
            owner,
            visit: t.visited,
            checkout,
            pair,
            restore,
            sides: None,
            pages: Default::default(),
            error: None,
            active: 0,
            selected: [0, 0],
            scroll: std::array::from_fn(|_| UniformListScrollHandle::new()),
        })
    }

    fn current(&self, t: &Tab) -> bool {
        t.visited == self.visit
            && t.still_showing(self.owner)
            && !t.panel.trail.restoring()
            && !t.panel.opening
            && t.repo.as_ref().and_then(Repository::checkout_stamp) == self.checkout
            && matches!(t.snapshot_pair(), Some(Target::Compare { a, b, .. }) if a == self.pair[0] && b == self.pair[1])
    }

    fn item(&self, side: usize, row: usize) -> Option<&RelatedCommit> {
        self.sides.as_ref()?.get(side)?.commits.get(row)
    }

    fn select(&mut self, side: usize, frame: usize, row: usize, id: &str) -> bool {
        if self.pages.get(side).is_none_or(|p| !p.ready(frame))
            || self.item(side, row).is_none_or(|c| c.id != id)
        {
            return false;
        }
        self.active = side;
        self.selected[side] = row;
        true
    }

    fn step(&mut self, key: &str) {
        let Some(sides) = &self.sides else { return };
        match key {
            "left" if !sides[0].commits.is_empty() => self.active = 0,
            "right" if !sides[1].commits.is_empty() => self.active = 1,
            _ => {}
        }
        if self.pages[self.active].pending.is_some() {
            return;
        }
        let Some(last) = sides[self.active].commits.len().checked_sub(1) else {
            return;
        };
        let row = &mut self.selected[self.active];
        *row = match key {
            "up" => row.saturating_sub(1),
            "down" => (*row + 1).min(last),
            "home" => 0,
            "end" => last,
            "left" | "right" => *row,
            _ => return,
        };
        self.scroll[self.active].scroll_to_item(*row, ScrollStrategy::Nearest);
    }

    fn trace(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_BASE_TRACE") else {
            return;
        };
        let data = self.sides.as_ref().map(|sides| {
            [0, 1].map(|i| {
                let side = &sides[i];
                serde_json::json!({
                    "total":side.total, "truncated":side.truncated, "offset":side.offset,
                    "next":side.next, "selected":self.item(i,self.selected[i]).map(|c| &c.id),
                    "pending":self.pages[i].pending.is_some(),
                    "ids":side.commits.iter().map(|c| &c.id).collect::<Vec<_>>()
                })
            })
        });
        let record = serde_json::json!({
            "event":event, "pair":self.pair, "active":self.active, "sides":data,
            "failed":self.error.is_some() || self.pages.iter().any(|v| v.failure.is_some())
        });
        if let Ok(mut out) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
        {
            let _ = writeln!(out, "{record}");
        }
    }
}

impl Shell {
    fn candidate_dialog(&mut self) -> Option<&mut Dialog> {
        let tab = self.tabs.get(self.active)?;
        self.relations
            .as_mut()?
            .candidates
            .as_deref_mut()
            .filter(|d| d.current(tab))
    }

    pub(super) fn open_candidates(
        &mut self,
        owner: worker::Key,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open() || self.overview || self.search.read(cx).is_composing() {
            return;
        }
        let Some(t) = self.tabs.get(self.active).filter(|t| t.repo.is_some()) else {
            return;
        };
        let Some(dialog) = Dialog::new(t, owner) else {
            return;
        };
        let offsets = dialog.offsets();
        let mut panel = Inspector::new(t.id, dialog.pair[1].clone(), VecDeque::new());
        let cancel = panel.cancel.clone();
        panel.candidates = Some(Box::new(dialog));
        self.relations = Some(panel);
        self.focus.focus(w, cx);
        self.read_candidates(
            cancel,
            move |repo, [a, b], token| repo.comparison_candidates_at(&a, &b, offsets, token),
            |d, result| {
                match result {
                    Ok(sides) => d.install(sides),
                    Err(message) => d.error = Some(message),
                }
                d.trace("candidates");
            },
            w,
            cx,
        );
    }

    fn read_candidates<T: Send + 'static>(
        &mut self,
        cancel: CancelToken,
        query: impl FnOnce(&Repository, [String; 2], &CancelToken) -> revgrove_git::Result<T>
        + Send
        + 'static,
        receive: impl FnOnce(&mut Dialog, Result<T, String>) + 'static,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self
            .relations
            .as_ref()
            .and_then(|p| p.candidates.as_deref())
        else {
            return;
        };
        let Some(repo) = self
            .tabs
            .get(self.active)
            .filter(|t| d.current(t))
            .and_then(|t| t.repo.clone())
        else {
            self.notice = STALE.into();
            self.close_relations(w, cx);
            return;
        };
        let id = d.id;
        let pair = d.pair.clone();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = cancel.clone();
            let expected = repo.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let reopen = || {
                        let current = expected
                            .git()
                            .open(&expected.root, &worker)
                            .map_err(|e| e.to_string())?;
                        if !expected.same_checkout(&current) {
                            return Err("工作树已变化，请重新打开。".to_owned());
                        }
                        Ok(current)
                    };
                    let value = query(&reopen()?, pair, &worker).map_err(|e| e.to_string())?;
                    reopen()?;
                    Ok(value)
                })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                if cancel.is_cancelled() {
                    return;
                }
                let Some(state) = s
                    .relations
                    .as_mut()
                    .and_then(|p| p.candidates.as_deref_mut())
                    .filter(|d| d.id == id)
                else {
                    return;
                };
                if s.tabs.get(s.active).is_none_or(|t| {
                    !state.current(t) || t.repo.as_ref().is_none_or(|r| !r.same_checkout(&repo))
                }) {
                    s.notice = STALE.into();
                    s.close_relations(w, cx);
                    return;
                }
                receive(state, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn turn_candidates(
        &mut self,
        side: usize,
        frame: usize,
        forward: bool,
        click_count: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.candidate_dialog() else {
            return;
        };
        let Some(page) = d.sides.as_ref().and_then(|v| v.get(side)) else {
            return;
        };
        let Some(turn) = Turn::new(page, forward) else {
            return;
        };
        let Some((request, cancel)) = d.pages[side].begin(frame, click_count) else {
            return;
        };
        d.active = side;
        let offset = turn.offset;
        self.read_candidates(
            cancel,
            move |repo, pair, token| {
                repo.comparison_candidate_page(&pair[1 - side], &pair[side], offset, token)
            },
            move |d, result| {
                if d.install_page(side, request, turn, result) {
                    d.trace("candidate-page");
                }
            },
            w,
            cx,
        );
    }

    fn cancel_candidate_page(&mut self, side: usize, request: usize, cx: &mut Context<Self>) {
        if let Some(d) = self.candidate_dialog()
            && d.cancel_page(side, request)
        {
            d.trace("candidate-cancel");
            cx.notify();
        }
    }

    fn leave_candidates(
        &mut self,
        id: usize,
        restart: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self
            .relations
            .as_ref()
            .and_then(|p| p.candidates.as_deref())
            .filter(|d| d.id == id)
        else {
            return;
        };
        let owner = d.owner;
        let mut reopen = false;
        if let Some(t) = self.tabs.get_mut(self.active).filter(|t| d.current(t)) {
            if restart {
                if let Some(stamp) = &d.checkout {
                    t.panel.candidate_positions.forget(stamp, &d.pair);
                }
                reopen = true;
            } else if let Some(mark) = d.bookmark() {
                t.panel.candidate_positions.save(mark);
            }
        }
        self.close_relations(w, cx);
        if reopen {
            self.open_candidates(owner, w, cx);
        }
    }

    fn choose_candidate(
        &mut self,
        side: usize,
        frame: usize,
        row: usize,
        id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.candidate_dialog() else {
            return;
        };
        if !d.select(side, frame, row, id) {
            return;
        }
        let owner = d.owner;
        let shown = d.id;
        self.leave_candidates(shown, false, w, cx);
        self.locate_local_id(owner, id.to_owned(), w, cx);
    }

    pub(super) fn candidate_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        if k.modifiers.alt || k.modifiers.control || k.modifiers.platform || k.modifiers.shift {
            return;
        }
        // Closing must still work after a background checkout refresh.
        if k.key == "escape" {
            if let Some(d) = self
                .relations
                .as_ref()
                .and_then(|p| p.candidates.as_deref())
            {
                self.leave_candidates(d.id, false, w, cx);
            }
            return;
        }
        let Some(d) = self.candidate_dialog() else {
            return;
        };
        let side = d.active;
        let frame = d.pages[side].frame;
        match k.key.as_str() {
            "pageup" | "pagedown" if !ev.is_held => {
                self.turn_candidates(side, frame, k.key == "pagedown", 1, w, cx)
            }
            "enter" if !ev.is_held => {
                let row = d.selected[side];
                if let Some(id) = d.item(side, row).map(|c| c.id.clone()) {
                    self.choose_candidate(side, frame, row, &id, w, cx);
                }
            }
            key => {
                d.step(key);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AncestryView, ComparisonSide, Dialog, DiffTarget, Positions, RelatedCommit, Scope, Tab,
        Turn,
    };
    use revgrove_git::HISTORY_LINK_LIMIT as LIMIT;

    fn side(ids: &[&str]) -> ComparisonSide {
        ComparisonSide {
            total: ids.len(),
            offset: 0,
            next: None,
            truncated: false,
            commits: ids
                .iter()
                .map(|id| RelatedCommit {
                    id: (*id).into(),
                    author: String::new(),
                    timestamp: 0,
                    subject: "same title".into(),
                })
                .collect(),
        }
    }

    #[test]
    fn page_requests_complete_independently_and_stale_row_callbacks_do_nothing() {
        let mut d = dialog();
        d.install([page(0, 0), page(1, 0)]);
        let old = d.pages.each_ref().map(|p| p.frame);
        let a = Turn::new(&d.sides.as_ref().unwrap()[0], true).unwrap();
        let b = Turn::new(&d.sides.as_ref().unwrap()[1], true).unwrap();
        let (request_a, _) = d.pages[0].begin(old[0], 1).unwrap();
        assert!(d.pages[0].begin(old[0], 1).is_none());
        let previous = d.item(0, 0).unwrap().id.clone();
        assert!(!d.select(0, old[0], 0, &previous));
        let (request_b, _) = d.pages[1].begin(old[1], 1).unwrap();
        d.active = 1;
        assert!(d.install_page(1, request_b, b, Ok(page(1, LIMIT))));
        assert_eq!(d.sides.as_ref().unwrap()[0].offset, 0);
        assert!(d.pages[0].pending.is_some());
        assert!(d.install_page(0, request_a, a, Ok(page(0, LIMIT))));
        assert_eq!(d.active, 1);
        let current = d.item(0, 0).unwrap().id.clone();
        let frame = d.pages[0].frame;
        assert!(!d.select(0, old[0], 0, &current));
        assert!(!d.select(0, frame, 0, &previous));
        assert!(d.select(0, frame, 0, &current));
        assert_eq!(d.active, 0);
        let back = Turn::new(&d.sides.as_ref().unwrap()[1], false).unwrap();
        let (request, _) = begin(&mut d, 1);
        assert!(d.install_page(1, request, back, Ok(page(1, 0))));
        assert_eq!(d.selected, [0, LIMIT - 1]);
        assert_eq!(d.sides.as_ref().unwrap()[0].offset, LIMIT);
    }

    #[test]
    fn cancelling_one_column_preserves_both_pages_and_cannot_advance_on_a_double_click() {
        let mut d = dialog();
        d.install([page(0, LIMIT), page(1, 0)]);
        d.selected = [6, 20];
        d.scroll[1].scroll_to_item_strict(17, gpui::ScrollStrategy::Top);
        let other = d.pages[1].frame;
        let turn = Turn::new(&d.sides.as_ref().unwrap()[0], true).unwrap();
        let (request, token) = begin(&mut d, 0);
        assert!(d.pages[0].begin(request, 1).is_none());
        assert!(!d.cancel_page(1, request));
        assert!(!token.is_cancelled());
        assert!(d.cancel_page(0, request));
        assert!(token.is_cancelled());
        assert!(!d.cancel_page(0, request));
        assert!(!d.install_page(0, request, turn, Ok(page(0, LIMIT * 2))));
        assert_eq!(d.sides.as_ref().unwrap(), &[page(0, LIMIT), page(1, 0)]);
        assert_eq!(d.selected, [6, 20]);
        assert_eq!(
            d.scroll[1]
                .0
                .borrow()
                .deferred_scroll_to_item
                .unwrap()
                .item_index,
            17
        );
        assert!(d.pages[1].ready(other));
        let turn = Turn::new(&d.sides.as_ref().unwrap()[0], false).unwrap();
        let (retry, _) = begin(&mut d, 0);
        assert!(!d.cancel_page(0, request));
        assert!(d.install_page(0, retry, turn, Ok(page(0, 0))));
        // Finish a Next click before the second click on the same enabled
        // button. A new frame on page two must not skip to page three.
        let forward = Turn::new(&d.sides.as_ref().unwrap()[0], true).unwrap();
        let (first, _) = begin(&mut d, 0);
        assert!(d.install_page(0, first, forward, Ok(page(0, LIMIT))));
        assert!(Turn::new(&d.sides.as_ref().unwrap()[0], true).is_some());
        let fresh = d.pages[0].frame;
        assert!(d.pages[0].begin(fresh, 2).is_none());
        assert!(d.pages[0].begin(fresh, 3).is_none());
        assert!(d.pages[0].ready(fresh));
        // A real B request remains live even if A is cancelled again.
        let turn_b = Turn::new(&d.sides.as_ref().unwrap()[1], true).unwrap();
        let (request_b, token_b) = d.pages[1].begin(other, 1).unwrap();
        let (request_a, _) = d.pages[0].begin(fresh, 1).unwrap();
        assert!(d.cancel_page(0, request_a));
        assert!(!token_b.is_cancelled());
        assert!(d.install_page(1, request_b, turn_b, Ok(page(1, LIMIT))));
        assert_eq!(d.sides.as_ref().unwrap(), &[page(0, LIMIT), page(1, LIMIT)]);
    }

    #[test]
    fn cancellation_bad_seams_and_late_results_leave_the_last_verified_page() {
        let mut d = dialog();
        d.install([page(0, 0), page(1, 0)]);
        let old = Turn::new(&d.sides.as_ref().unwrap()[0], true).unwrap();
        let (request, token) = begin(&mut d, 0);
        assert!(d.pages[0].finish(request));
        assert!(token.is_cancelled());
        let (second, _) = begin(&mut d, 0);
        assert!(!d.install_page(0, request, old, Ok(page(0, LIMIT))));
        let mut wrong = page(0, LIMIT);
        wrong.commits.swap(0, 1);
        let turn = Turn::new(&d.sides.as_ref().unwrap()[0], true).unwrap();
        assert!(d.install_page(0, second, turn, Ok(wrong)));
        assert!(d.pages[0].failure.is_some());
        assert_eq!(d.sides.as_ref().unwrap()[0], page(0, 0));
        let (next, _) = begin(&mut d, 0);
        let turn = Turn::new(&d.sides.as_ref().unwrap()[0], true).unwrap();
        assert!(d.install_page(0, next, turn, Ok(page(0, LIMIT))));
        let back = Turn::new(&d.sides.as_ref().unwrap()[0], false).unwrap();
        let (request, _) = begin(&mut d, 0);
        let mut wrong = page(0, 0);
        wrong.next = Some("different".into());
        assert!(d.install_page(0, request, back, Ok(wrong)));
        assert_eq!(d.sides.as_ref().unwrap()[0], page(0, LIMIT));
        let (_, running) = begin(&mut d, 1);
        drop(d);
        assert!(running.is_cancelled());
    }

    #[test]
    fn leaving_before_an_arrow_repaints_keeps_the_viewport_and_reveals_the_selected_oid() {
        use gpui::{ScrollStrategy, point, px};
        let mut d = dialog();
        d.install([page(0, LIMIT), page(1, LIMIT)]);
        let offset = point(px(0.), px(-8. * super::pages::PITCH - 13.));
        d.scroll[0].0.borrow().base_handle.set_offset(offset);
        d.selected[0] = 12;
        d.step("down");
        let selected = d.item(0, 13).unwrap().id.clone();
        let mut again = dialog();
        again.restore = d.bookmark();
        let mut reordered = page(0, LIMIT);
        reordered.commits.swap(13, 27);
        again.install([reordered, page(1, LIMIT)]);
        assert_eq!(again.selected, [27, 0]);
        assert_eq!(again.item(0, 27).unwrap().id, selected);
        let state = again.scroll[0].0.borrow();
        assert_eq!(state.base_handle.offset(), offset);
        let pending = state.deferred_scroll_to_item.unwrap();
        assert_eq!(pending.item_index, 27);
        assert_eq!(pending.strategy, ScrollStrategy::Nearest);
        assert!(again.scroll[1].0.borrow().deferred_scroll_to_item.is_none());
    }

    #[test]
    fn bookmarks_keep_full_ids_and_scroll_rows_per_ordered_pair_and_checkout() {
        let mut d = dialog();
        d.install([page(0, LIMIT), page(1, LIMIT)]);
        d.scroll[0].0.borrow().base_handle.set_offset(gpui::point(
            gpui::px(0.),
            gpui::px(-8. * super::pages::PITCH - 13.),
        ));
        let wanted = d.item(0, 13).unwrap().id.clone();
        assert!(d.select(0, d.pages[0].frame, 13, &wanted));
        let mut positions = Positions::default();
        positions.save(d.bookmark().unwrap());
        let key = d.pair.clone();
        assert!(positions.get("different", &key).is_none());
        assert!(positions.get("sample", &["b".into(), "a".into()]).is_none());
        let mut again = dialog();
        again.restore = positions.get("sample", &key);
        assert_eq!(again.offsets(), [LIMIT, LIMIT]);
        let mut changed = page(0, LIMIT);
        changed.commits.swap(13, 15);
        changed.commits.swap(8, 7);
        again.install([changed, page(1, LIMIT)]);
        assert_eq!(again.selected, [15, 0]);
        assert_eq!(again.item(0, 15).unwrap().id, wanted);
        assert_eq!(
            again.scroll[0].0.borrow().base_handle.offset().y,
            gpui::px(-7. * super::pages::PITCH - 13.)
        );
        let mut gone = dialog();
        gone.restore = positions.get("sample", &key);
        let mut missing = page(0, LIMIT);
        missing.commits.remove(13);
        gone.install([missing, page(1, LIMIT)]);
        assert!(gone.sides.is_none() && gone.error.is_some());
        for i in 0..crate::history::navigation::MAX_VISITS {
            d.pair[0] = format!("left-{i}");
            positions.save(d.bookmark().unwrap());
        }
        assert!(positions.get("sample", &key).is_none());
        assert!(positions.get("sample", &d.pair).is_some());
        positions.forget("sample", &d.pair);
        assert!(positions.get("sample", &d.pair).is_none());
    }

    fn begin(d: &mut Dialog, side: usize) -> (usize, revgrove_git::CancelToken) {
        let frame = d.pages[side].frame;
        d.pages[side].begin(frame, 1).unwrap()
    }

    fn dialog() -> Dialog {
        let mut t = Tab::new(1, "sample".into(), false);
        t.target = Some(DiffTarget::Range("a".into(), "b".into()));
        let mut d = Dialog::new(&t, t.key(Scope::Detail)).unwrap();
        d.checkout = Some("sample".into());
        d
    }

    fn page(column: usize, offset: usize) -> ComparisonSide {
        let filtered = if column == 0 {
            LIMIT * 2 + 1
        } else {
            LIMIT + 1
        };
        let id = |i: usize| format!("{:040x}", column * 10000 + i + 1);
        let end = filtered.min(offset + LIMIT);
        ComparisonSide {
            total: filtered + 1,
            offset,
            truncated: end < filtered,
            next: (end < filtered).then(|| id(end)),
            commits: (offset..end)
                .map(|i| RelatedCommit {
                    id: id(i),
                    author: String::new(),
                    timestamp: 0,
                    subject: "same".into(),
                })
                .collect(),
        }
    }

    #[test]
    fn candidates_use_the_original_pair_and_reject_old_requests() {
        let mut t = Tab::new(8, "repo".into(), false);
        let (title, target, ancestor) =
            AncestryView::window_comparison("a".into(), "b".into(), Some("base".into()));
        t.custom_compare = Some(title);
        t.target = Some(target);
        t.panel.ancestor = ancestor;
        let owner = t.key(Scope::Detail);
        let d = Dialog::new(&t, owner).unwrap();
        assert_eq!(d.pair, ["a", "b"]);
        assert!(d.current(&t));
        t.panel.ancestor = None;
        assert!(!d.current(&t));
        t.target = Some(DiffTarget::Range("a".into(), "b".into()));
        assert!(d.current(&t));
        t.panel.filtering = true;
        assert!(!d.current(&t));
        t.panel.filtering = false;
        t.visited += 1;
        assert!(!d.current(&t));
        let d = Dialog::new(&t, owner).unwrap();
        t.requests[Scope::Detail as usize].next();
        assert!(!d.current(&t));
        assert!(Dialog::new(&t, owner).is_none());
    }

    #[test]
    fn candidates_remember_both_rows_and_skip_empty_sides() {
        let mut t = Tab::new(1, "repo".into(), false);
        t.target = Some(DiffTarget::Range("left".into(), "right".into()));
        let open = || Dialog::new(&t, t.key(Scope::Detail)).unwrap();
        let mut d = open();
        d.step("down");
        assert!(d.item(0, 0).is_none());
        d.install([side(&["a", "b"]), side(&["c", "d", "e"])]);
        for key in ["down", "down", "right", "end", "left"] {
            d.step(key);
        }
        assert_eq!(d.active, 0);
        assert_eq!(d.selected, [1, 2]);
        assert_eq!(d.item(0, 1).unwrap().id, "b");
        assert_eq!(d.item(1, 2).unwrap().id, "e");
        d.step("right");
        d.step("home");
        d.step("up");
        assert_eq!(d.selected, [1, 0]);
        let mut d = open();
        d.install([side(&[]), side(&["only"])]);
        d.step("left");
        assert_eq!(d.active, 1);
        assert!(d.item(0, 0).is_none());
        let mut d = open();
        d.install([side(&[]), side(&[])]);
        d.step("end");
        assert!(d.item(d.active, d.selected[d.active]).is_none());
    }
}
