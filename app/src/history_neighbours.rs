//! Alt+Up / Alt+Down inspect the repository. Add Shift to stay inside
//! the loaded results. Only an unambiguous, complete result may auto-jump.
use super::*;
#[path = "history_list_neighbours.rs"]
mod list;

pub(super) struct Choice {
    frame: HistoryFrame,
    listed: bool,
    children: bool,
    items: Vec<RelatedCommit>,
    selected: usize,
    scroll: UniformListScrollHandle,
    status: String,
}

impl Choice {
    pub(super) fn view(&self, source: &str, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let title = match (self.listed, self.children) {
            (true, true) => "当前列表中的直接子提交",
            (true, false) => "当前列表中的直接父提交",
            (false, true) => "选择直接子提交",
            (false, false) => "选择直接父提交",
        };
        let mut panel = col()
            .w(relative(0.86))
            .h(relative(0.68))
            .max_w(px(720.))
            .max_h(px(435.))
            .bg(rgb(p.bg))
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.line))
            .overflow_hidden()
            .shadow_lg()
            .child(
                bar(p)
                    .gap_2()
                    .child(title)
                    .child(badge(p, short(source).to_owned()))
                    .child(div().flex_1())
                    .child(
                        btn("neighbour-close", p, false)
                            .child("关闭")
                            .on_click(cx.listener(|s, _, w, cx| s.close_relations(w, cx))),
                    ),
            );
        if !self.status.is_empty() {
            panel = panel.child(
                div()
                    .p_3()
                    .text_color(rgb(p.dim))
                    .child(self.status.clone()),
            );
        }
        if !self.items.is_empty() {
            let list = uniform_list(
                "neighbour-list",
                self.items.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(panel) = s.relations.as_ref() else {
                        return Vec::new();
                    };
                    let Some(choice) = panel.neighbours.as_deref() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            let item = choice.items.get(i)?;
                            let id = item.id.clone();
                            let cancel = panel.cancel.clone();
                            let caption = format!("{}\n{}\n{}", item.subject, item.author, id);
                            Some(
                                btn(("neighbour-item", i), p, i == choice.selected)
                                    .w_full()
                                    .h(px(40.))
                                    .gap_2()
                                    .child(badge(p, format!("{}", i + 1)))
                                    .child(
                                        div()
                                            .font_family("Consolas")
                                            .text_color(rgb(p.accent))
                                            .child(short(&id).to_owned()),
                                    )
                                    .child(cut().flex_1().child(item.subject.clone()))
                                    .child(
                                        cut()
                                            .max_w(px(162.))
                                            .text_color(rgb(p.dim))
                                            .child(item.author.clone()),
                                    )
                                    .tooltip(tip(caption, p))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if !cancel.is_cancelled() {
                                            s.choose_neighbour(&id, w, cx)
                                        }
                                    })),
                            )
                        })
                        .collect()
                }),
            );
            panel = panel
                .child(scroll_list("rail-neighbours", list, &self.scroll, p, cx))
                .child(bar(p).child("↑ ↓ 选择，Enter 定位，Esc 取消"));
        }
        overlay(panel)
    }
}

impl Tab {
    fn listed_neighbours(&self, source: &str, children: bool) -> Option<list::Listed> {
        list::Listed::capture(
            &self.history.commits,
            &self.visible,
            |id| self.history.index(id),
            source,
            children,
            self.history.query.first_parent,
        )
    }

    fn neighbour_still_shown(&self, frame: HistoryFrame, source: &str) -> bool {
        self.accepts_history_frame(frame) && self.neighbour_source() == Some(source)
    }

    // Ordinary row selection preserves the input, scope, sparse query and
    // Back/Forward trail. The graph jump intentionally clears that input.
    fn visit_listed_neighbour(&mut self, oid: &str, jobs: &Jobs) {
        let Some(index) = self.history.index(oid) else {
            return;
        };
        let Ok(pos) = self.visible.binary_search(&index) else {
            return;
        };
        self.visit_commit(index, false, jobs);
        self.list_scroll
            .scroll_to_item_strict(pos, ScrollStrategy::Center);
        self.report_history("graph-list-jump");
    }
}

impl Shell {
    pub(in crate::history) fn step_neighbour(
        &mut self,
        children: bool,
        listed: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open() || self.overview || self.search.read(cx).is_composing() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some((oid, repo)) = tab.neighbour_source().zip(tab.repo.clone()) else {
            return;
        };
        let snapshot = if listed {
            let Some(rows) = tab.listed_neighbours(oid, children) else {
                self.notice = "当前提交不在已加载的列表中，请先选择列表中的提交。".into();
                cx.notify();
                return;
            };
            Some(rows)
        } else {
            None
        };
        let oid = oid.to_owned();
        let id = tab.id;
        let mut owner = Inspector::new(id, oid.clone(), VecDeque::new());
        let cancel = owner.cancel.clone();
        owner.neighbours = Some(Box::new(Choice {
            frame: tab.history_frame(),
            listed,
            children,
            items: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            status: "正在读取直接关系…".into(),
        }));
        self.relations = Some(owner);
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = cancel.clone();
            let source = oid.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match snapshot {
                        Some(rows) => Ok(rows.resolve(&worker)),
                        None => repo.history_neighbours(&source, children, &worker),
                    }
                })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                if cancel.is_cancelled() {
                    return;
                }
                let Some(panel) = s.relations.as_mut().filter(|p| p.tab == id && p.oid == oid)
                else {
                    return;
                };
                let Some(state) = panel.neighbours.as_deref_mut() else {
                    return;
                };
                if s.tabs
                    .get(s.active)
                    .is_none_or(|t| t.id != id || !t.neighbour_still_shown(state.frame, &oid))
                {
                    s.close_relations(w, cx);
                    return;
                }
                match result {
                    Ok((items, partial)) => {
                        state.items = items;
                        if state.items.len() == 1 && !partial {
                            let target = state.items[0].id.clone();
                            s.choose_neighbour(&target, w, cx);
                            return;
                        }
                        state.status = if partial {
                            "已达到查询上限，仅列出部分候选。"
                        } else if !state.items.is_empty() {
                            ""
                        } else if listed && children {
                            "当前列表没有直接子提交。按 Esc 返回，可用 Alt+↑ 查询本地引用。"
                        } else if listed {
                            "当前列表没有直接父提交。按 Esc 返回，可用 Alt+↓ 查询本地历史。"
                        } else if children {
                            "当前引用中未找到直接子提交。"
                        } else {
                            "本地历史中没有父提交。"
                        }
                        .into();
                        if listed && !partial && state.items.is_empty() {
                            s.tabs[s.active].report_history("graph-list-empty");
                        }
                    }
                    Err(e) => state.status = e.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn choose_neighbour(&mut self, oid: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.relations.as_ref() else {
            return;
        };
        let Some(choice) = panel.neighbours.as_deref() else {
            return;
        };
        if !self.overview
            && let Some(t) = self.tabs.get_mut(self.active)
            && t.id == panel.tab
            && t.neighbour_still_shown(choice.frame, &panel.oid)
            && choice.items.iter().any(|c| c.id == oid)
        {
            if !choice.listed {
                self.relation_jump(oid.to_owned(), w, cx);
                return;
            }
            t.visit_listed_neighbour(oid, &self.jobs);
        }
        self.close_relations(w, cx);
    }

    pub(super) fn neighbour_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self
            .relations
            .as_mut()
            .and_then(|p| p.neighbours.as_deref_mut())
        else {
            return;
        };
        let k = &ev.keystroke;
        if k.modifiers.alt || k.modifiers.control || k.modifiers.platform || k.modifiers.shift {
            return;
        }
        if k.key == "escape" {
            self.close_relations(w, cx);
            return;
        }
        let Some(last) = choice.items.len().checked_sub(1) else {
            return;
        };
        choice.selected = match k.key.as_str() {
            "up" => choice.selected.saturating_sub(1),
            "down" => (choice.selected + 1).min(last),
            "home" => 0,
            "end" => last,
            "enter" if !ev.is_held => {
                let id = choice.items[choice.selected].id.clone();
                self.choose_neighbour(&id, w, cx);
                return;
            }
            _ => return,
        };
        choice
            .scroll
            .scroll_to_item(choice.selected, ScrollStrategy::Nearest);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, CancelToken, DiffTarget, HistoryScope, Jobs, ScrollStrategy, Tab};
    use crate::history::tests::history;

    #[test]
    fn listed_step_keeps_the_filter_and_centers_the_displayed_position() {
        let (jobs, _events) = Jobs::new();
        let mut tab = Tab::new(2, "repo".into(), false);
        tab.panel.scope = HistoryScope::Current;
        tab.panel.first_parent = true;
        tab.panel.quick = "fix".into();
        tab.query = "fix".into();
        let mut page = history(&[
            ("fix-tip", &["fix-base"]),
            ("unrelated", &[]),
            ("fix-base", &[]),
        ]);
        page.query = tab.panel.query(&tab.query, false);
        tab.history = Arc::new(page);
        tab.visible = vec![0, 2];
        tab.selected = Some(0);
        let frame = tab.history_frame();
        let step = tab.listed_neighbours("fix-tip", false).unwrap();
        // Do not retain the graph. A subsequent page must be appendable.
        assert!(Arc::get_mut(&mut tab.history).is_some());
        let (items, partial) = step.resolve(&CancelToken::new());
        assert!(!partial);
        assert_eq!(items.len(), 1);
        assert!(tab.neighbour_still_shown(frame, "fix-tip"));
        tab.visit_listed_neighbour(&items[0].id, &jobs);
        assert_eq!(tab.selected, Some(2));
        assert_eq!(tab.panel.trail.counts(), [1, 0]);
        assert_eq!(tab.visible, [0, 2]);
        assert_eq!(tab.panel.quick, "fix");
        assert_eq!(tab.query, "fix");
        assert!(tab.panel.first_parent);
        assert_eq!(tab.panel.scope, HistoryScope::Current);
        assert!(tab.history_frame().same_list(frame));
        let scroll = tab.list_scroll.0.borrow().deferred_scroll_to_item.unwrap();
        assert_eq!(scroll.item_index, 1);
        assert!(scroll.scroll_strict);
        assert_eq!(scroll.strategy, ScrollStrategy::Center);
        assert!(!tab.neighbour_still_shown(frame, "fix-tip"));
        tab.visit_listed_neighbour("unrelated", &jobs);
        tab.visit_listed_neighbour("not-loaded", &jobs);
        assert_eq!(tab.selected, Some(2));
        assert_eq!(tab.panel.trail.counts(), [1, 0]);
    }

    #[test]
    fn stale_visits_and_hidden_comparison_endpoints_cannot_redirect_the_step() {
        let mut tab = Tab::new(4, "repo".into(), false);
        tab.history = Arc::new(history(&[("visible", &["base"]), ("base", &[])]));
        tab.visible = vec![0, 1];
        tab.selected = Some(0);
        let old = tab.history_frame();
        assert!(tab.neighbour_still_shown(old, "visible"));
        tab.panel.filter.next();
        assert!(!tab.neighbour_still_shown(old, "visible"));
        let reopened = tab.history_frame();
        tab.visited += 1;
        assert!(!tab.neighbour_still_shown(reopened, "visible"));
        tab.custom_compare = Some("A → B".into());
        tab.target = Some(DiffTarget::Range("visible".into(), "hidden-b".into()));
        let source = tab.neighbour_source().unwrap();
        assert_eq!(source, "hidden-b");
        assert!(tab.listed_neighbours(source, false).is_none());
        assert_eq!(tab.panel.trail.counts(), [0, 0]);
    }
}
