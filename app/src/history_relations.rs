//! Read-only navigation is independent of the active history query. Pins are
//! scoped to a tab and retain full OIDs across refresh, paging and filtering.
use super::*;
use revgrove_git::{HistoryRelations, RelatedCommit};
use std::collections::VecDeque;

#[path = "history_bases.rs"]
mod bases;
#[path = "history_candidates.rs"]
mod candidates;
#[path = "history_relation_guard.rs"]
mod guard;
use guard::{Control, RelationFrame};
#[path = "history_neighbours.rs"]
mod neighbours;
#[path = "history_relation_view.rs"]
mod presentation;
pub(super) use bases::AncestryView;
pub(super) use candidates::Positions as CandidatePositions;
#[path = "group_replay.rs"]
mod replay;
#[path = "reference_review.rs"]
mod review;

#[derive(Default)]
pub(super) struct Pins([Option<RelatedCommit>; 2]);

impl Pins {
    pub(super) fn label(&self, id: &str) -> Option<&'static str> {
        match self
            .0
            .each_ref()
            .map(|item| item.as_ref().is_some_and(|entry| entry.id == id))
        {
            [true, true] => Some("A · B"),
            [true, false] => Some("A"),
            [false, true] => Some("B"),
            [false, false] => None,
        }
    }

    fn items<'a>(&'a self, data: &'a HistoryRelations) -> [Option<&'a RelatedCommit>; 2] {
        [
            self.0[0].as_ref().or_else(|| data.parents.first()),
            self.0[1].as_ref().or(Some(&data.commit)),
        ]
    }

    fn pair<'a>(
        &'a self,
        data: &'a HistoryRelations,
    ) -> Option<(&'a RelatedCommit, &'a RelatedCommit)> {
        let [Some(a), Some(b)] = self.items(data) else {
            return None;
        };
        (a.id != b.id).then_some((a, b))
    }

    fn swap(&mut self, data: &HistoryRelations) {
        if let Some((a, b)) = self.pair(data) {
            self.0 = [Some(b.clone()), Some(a.clone())];
        }
    }
}

pub(crate) struct Inspector {
    tab: u64,
    oid: String,
    graph: Option<RelationFrame>,
    previous: VecDeque<String>,
    cancel: CancelToken,
    data: Option<HistoryRelations>,
    error: String,
    parents: UniformListScrollHandle,
    children: UniformListScrollHandle,
    refs: UniformListScrollHandle,
    review: Option<Box<review::Dialog>>,
    replay: Option<Box<replay::Dialog>>,
    bases: Option<Box<bases::Dialog>>,
    candidates: Option<Box<candidates::Dialog>>,
    neighbours: Option<Box<neighbours::Choice>>,
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Inspector {
    fn for_graph(tab: &Tab, oid: String, previous: VecDeque<String>) -> (Self, RelationFrame) {
        let frame = RelationFrame::new(tab);
        let mut panel = Self::new(tab.id, oid, previous);
        panel.graph = Some(frame);
        (panel, frame)
    }

    fn new(tab: u64, oid: String, previous: VecDeque<String>) -> Self {
        Self {
            tab,
            oid,
            graph: None,
            previous,
            cancel: CancelToken::new(),
            data: None,
            error: String::new(),
            parents: UniformListScrollHandle::new(),
            children: UniformListScrollHandle::new(),
            refs: UniformListScrollHandle::new(),
            review: None,
            replay: None,
            bases: None,
            candidates: None,
            neighbours: None,
        }
    }

    fn observe(&self, kind: &str, t: &Tab) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_RELATIONS_TRACE") else {
            return;
        };
        let data = self.data.as_ref();
        let pins = &t.panel.pins;
        let pair = data.map(|r| pins.items(r).map(|item| item.map(|c| &c.id)));
        let report = serde_json::json!({
            "event": kind, "id": self.oid, "ready": data.is_some(), "failed": !self.error.is_empty(),
            "parents": data.map(|r| r.parents.iter().map(|c| &c.id).collect::<Vec<_>>()),
            "children": data.map(|r| r.children.iter().map(|c| &c.id).collect::<Vec<_>>()),
            "refs": data.map(|r| r.refs.len()),
            "pair": pair, "pinned": pins.0.each_ref().map(|c| c.is_some()),
            "back": self.previous.len(),
        });
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{report}");
        }
    }
}

impl Shell {
    pub fn open_relations(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        self.relate(id, true, w, cx);
    }

    fn relate(&mut self, oid: String, record: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy || self.actions.page.is_some() {
            return;
        }
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| !t.demo) else {
            return;
        };
        let Some(repo) = tab.repo.clone() else { return };
        let tab_id = tab.id;
        let mut previous = VecDeque::new();
        if let Some(mut old) = self.relations.take().filter(|b| b.tab == tab_id) {
            previous = std::mem::take(&mut old.previous);
            if record && old.oid != oid {
                if previous.len() == 64 {
                    previous.pop_front();
                }
                previous.push_back(old.oid.clone());
            }
        }
        self.menu = None;
        tab.panel.menu = None;
        let (inspector, frame) = Inspector::for_graph(tab, oid.clone(), previous);
        let cancel = inspector.cancel.clone();
        self.relations = Some(inspector);
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let worker = cancel.clone();
            let requested = oid.clone();
            let answer = cx
                .background_executor()
                .spawn(async move { repo.history_relations(&oid, &worker) })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                let Some(tab) = s.tabs.get(s.active).filter(|t| t.id == tab_id) else {
                    return;
                };
                let Some(panel) = s.relations.as_mut().filter(|panel| panel.tab == tab_id) else {
                    return;
                };
                if cancel.is_cancelled()
                    || !panel.install_graph(
                        tab,
                        frame,
                        &requested,
                        answer.map_err(|e| e.to_string()),
                    )
                {
                    return;
                }
                panel.observe("ready", tab);
                cx.notify();
            });
        })
        .detach();
    }

    fn relation_back(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .relations
            .as_mut()
            .and_then(|panel| panel.previous.pop_back())
        {
            self.relate(id, false, w, cx);
        }
    }

    fn pin_relation(&mut self, slot: usize, item: Option<RelatedCommit>, cx: &mut Context<Self>) {
        let Some(panel) = self.relations.as_mut() else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.id == panel.tab) else {
            return;
        };
        tab.panel.pins.0[slot] = item;
        panel.graph = Some(RelationFrame::new(tab));
        panel.observe("pin", tab);
        cx.notify();
    }

    fn swap_relation(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.relations.as_mut() else {
            return;
        };
        let Some(data) = &panel.data else { return };
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| t.id == panel.tab) else {
            return;
        };
        tab.panel.pins.swap(data);
        panel.graph = Some(RelationFrame::new(tab));
        panel.observe("swap", tab);
        cx.notify();
    }

    fn relation_jump(&mut self, oid: String, w: &mut Window, cx: &mut Context<Self>) {
        self.relations = None;
        self.jump(&oid, w, cx);
        self.tabs[self.active].report_history("graph-jump");
    }

    fn relation_branch(
        &mut self,
        oid: String,
        name: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.relations = None;
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.remember_position();
        }
        self.search.update(cx, |s, cx| s.reset(w, cx));
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        t.query.clear();
        t.show_local = false;
        t.panel.first_parent = false;
        t.panel.scope = HistoryScope::Tip(oid.clone());
        t.panel.tip_label = Some(name);
        t.panel.jump = Some(oid);
        t.history_input("", self.settings.topo, &self.jobs, false);
        if !t.loading {
            t.start_load(&self.jobs, false);
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn close_relations(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.relations = None;
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub fn relation_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.relations.as_ref() else {
            return false;
        };
        if panel.neighbours.is_some() {
            self.neighbour_key(ev, w, cx);
            return true;
        }
        if panel.candidates.is_some() {
            self.candidate_key(ev, w, cx);
            return true;
        }
        if panel.bases.is_some() {
            if ev.keystroke.key == "escape" {
                self.close_bases(w, cx);
            }
            return true;
        }
        if panel.replay.as_ref().is_some_and(|r| r.composing(cx)) {
            return true;
        }
        if panel.review.is_some() || panel.replay.is_some() {
            if ev.keystroke.key == "escape" && !self.actions.busy {
                self.close_relations(w, cx);
            }
            return true;
        }
        let action = match ev.keystroke.key.as_str() {
            "escape" => Control::Close,
            "backspace" => Control::Back,
            "enter" => Control::Compare,
            "f5" => Control::Refresh,
            "c" if ev.keystroke.modifiers.control => Control::Copy,
            _ => return true,
        };
        if let Some(shown) = self.tabs.get(self.active).and_then(|t| panel.shown(t)) {
            self.relation_control(shown, action, w, cx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{HistoryRelations, Pins, RelatedCommit};
    fn item(id: &str) -> RelatedCommit {
        RelatedCommit {
            id: id.into(),
            author: String::new(),
            timestamp: 0,
            subject: String::new(),
        }
    }

    #[test]
    fn pinned_second_parent_and_reversed_pair_survive_navigation() {
        let mut data = HistoryRelations {
            commit: item("merge"),
            parents: vec![item("first"), item("second")],
            children: Vec::new(),
            refs: Vec::new(),
            parents_truncated: false,
            children_truncated: false,
            refs_truncated: false,
        };
        let mut pins = Pins::default();
        assert_eq!(pins.pair(&data).unwrap().0.id, "first");
        pins.0[0] = Some(data.parents[1].clone());
        assert_eq!(pins.pair(&data).unwrap().0.id, "second");
        pins.swap(&data);
        data.commit = item("unrelated");
        data.parents.clear();
        let (a, b) = pins.pair(&data).unwrap();
        assert_eq!((&a.id, &b.id), (&"merge".to_owned(), &"second".to_owned()));
        assert_eq!(pins.label("merge"), Some("A"));
        assert_eq!(pins.label("second"), Some("B"));
        pins.0[1] = Some(item("merge"));
        assert!(pins.pair(&data).is_none());
        assert_eq!(pins.label("merge"), Some("A · B"));
        assert!(Pins::default().pair(&data).is_none());
    }
}
