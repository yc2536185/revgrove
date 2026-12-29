//! Reference selection lives in the history pane, not in the checkout UI.
//! The list is a snapshot for display. Git resolves the saved names for
//! each query so a refresh follows updated branches rather than stale tips.
use super::*;
use revgrove_git::RefKind;
use std::collections::BTreeSet;
#[path = "history_ref_compare.rs"]
mod compare;

pub(crate) struct Picker {
    stats: bool,
    compare: Option<compare::Source>,
    field: Entity<TextInput>,
    refs: Arc<Vec<Ref>>,
    chosen: BTreeSet<String>,
    exclude: bool,
    matches: Vec<usize>,
    list: UniformListScrollHandle,
    filter: Request,
    needle: String,
    pending: bool,
    cursor: usize,
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.filter.token.cancel();
    }
}

fn selected_names(scope: &HistoryScope, exclude: bool) -> BTreeSet<String> {
    match scope {
        HistoryScope::References {
            exclude: old,
            names,
        } if *old == exclude => names.iter().cloned().collect(),
        _ => BTreeSet::new(),
    }
}

fn extend_names(
    scope: &HistoryScope,
    exclude: bool,
    add: impl IntoIterator<Item = String>,
) -> BTreeSet<String> {
    let mut names = selected_names(scope, exclude);
    names.extend(add);
    names
}

fn filter_refs(
    refs: &[Ref],
    needle: &str,
    branches_only: bool,
    cancel: &CancelToken,
) -> Vec<usize> {
    let mut out = Vec::new();
    for (index, item) in refs.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        if (!branches_only || item.kind != RefKind::Tag)
            && (needle.is_empty() || item.full_name.to_lowercase().contains(needle))
        {
            out.push(index);
        }
    }
    out
}

impl Picker {
    fn row(&self, pos: usize, p: Colors, cx: &Context<Shell>) -> Option<Stateful<Div>> {
        let i = *self.matches.get(pos)?;
        let item = self.refs.get(i)?;
        let checked = self.chosen.contains(&item.full_name);
        let kind = match item.kind {
            RefKind::Local if item.current => "HEAD",
            RefKind::Local => "本地",
            RefKind::Remote => "远程",
            RefKind::Tag => "标签",
        };
        let name = item.full_name.clone();
        let stats = self.stats;
        let comparing = self.compare.is_some();
        let oid = item.id.clone();
        let owner = self.field.clone();
        Some(
            btn(
                (
                    if comparing {
                        "compare-ref-item"
                    } else if stats {
                        "stats-ref-item"
                    } else {
                        "history-ref"
                    },
                    i,
                ),
                p,
                self.cursor == pos,
            )
            .w_full()
            .h(px(30.))
            .gap_2()
            .when(!stats && !comparing, |d| {
                d.child(
                    div()
                        .w(px(18.))
                        .text_color(rgb(p.accent))
                        .child(if checked { "☑" } else { "☐" }),
                )
            })
            .child(badge(p, kind))
            .child(cut().flex_1().child(item.name.clone()))
            .child(
                div()
                    .font_family("Consolas")
                    .text_color(rgb(p.dim))
                    .child(short(&item.id).to_string()),
            )
            .tooltip(tip(format!("{}\n{}", item.full_name, item.id), p))
            .on_click(cx.listener(move |s, _, w, cx| {
                if let Some(picker) = s
                    .picker_mut()
                    .filter(|v| v.field == owner && !v.pending && v.matches.get(pos) == Some(&i))
                {
                    picker.cursor = pos;
                    if comparing {
                        s.choose_ref_comparison(i, w, cx);
                        return;
                    }
                    if stats {
                        s.select_stats_ref(name.clone(), oid.clone(), w, cx);
                        return;
                    }
                    picker.toggle(&name);
                    picker.field.focus_handle(cx).focus(w, cx);
                    cx.notify();
                }
            })),
        )
    }

    fn toggle(&mut self, name: &str) {
        if !self.chosen.remove(name) {
            self.chosen.insert(name.to_owned());
        }
    }

    pub(super) fn view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let mut header = bar(p).gap_2();
        for (exclude, id, title) in [
            (false, "history-ref-include", "仅包含"),
            (true, "history-ref-exclude", "排除"),
        ] {
            header = header.child(btn(id, p, self.exclude == exclude).child(title).on_click(
                cx.listener(move |s, _, _, cx| {
                    if let Some(d) = s.picker_mut() {
                        d.exclude = exclude;
                        cx.notify();
                    }
                }),
            ));
        }
        let id: ElementId = "history-ref-search".into();
        header = header
            .child(
                probe::instrument(div().id(id.clone()), &id)
                    .flex_1()
                    .min_w_0()
                    .child(input_field(&self.field, p)),
            )
            .child(btn("history-ref-matches", p, false).child("全选结果").when(
                !self.pending,
                |b| {
                    b.on_click(cx.listener(|s, _, _, cx| {
                        if let Some(d) = s.picker_mut().filter(|d| !d.pending) {
                            d.chosen
                                .extend(d.matches.iter().map(|&i| d.refs[i].full_name.clone()));
                            cx.notify();
                        }
                    }))
                },
            ))
            .child(
                btn("history-ref-clear", p, false)
                    .child("清空")
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(d) = s.picker_mut() {
                            d.chosen.clear();
                            cx.notify();
                        }
                    })),
            );
        let footer = bar(p)
            .gap_2()
            .child(
                btn("history-current-upstream", p, false)
                    .px_1()
                    .child("当前＋上游")
                    .tooltip(tip("立即查看当前分支和 Git 配置的上游，不抓取远程", p))
                    .on_click(cx.listener(|s, _, w, cx| {
                        if s.picker_mut()
                            .is_some_and(|v| !v.stats && !v.field.read(cx).is_composing())
                        {
                            s.select_history_scope(HistoryScope::CurrentWithUpstream, w, cx)
                        }
                    })),
            )
            .child(badge(p, format!("已选 {} 项", self.chosen.len())))
            .child(
                cut()
                    .flex_1()
                    .text_color(rgb(p.dim))
                    .child(if self.chosen.is_empty() {
                        "未选择引用，应用后恢复全部分支"
                    } else if self.exclude {
                        "仅移除历史起点，其他分支仍可达的祖先会保留"
                    } else {
                        "显示所选引用可达的提交，不切换分支"
                    }),
            )
            .child(
                btn("history-ref-cancel", p, false)
                    .child("取消")
                    .on_click(cx.listener(|s, _, w, cx| s.toggle_history_refs(w, cx))),
            )
            .child(
                primary("history-ref-apply", p)
                    .child("应用筛选")
                    .when(!self.pending, |d| {
                        d.on_click(cx.listener(|s, _, w, cx| {
                            if let Some(picker) = s.picker_mut().filter(|d| !d.pending) {
                                let names = std::mem::take(&mut picker.chosen);
                                let exclude = picker.exclude;
                                s.apply_history_refs(names, exclude, w, cx);
                            }
                        }))
                    })
                    .when(self.pending, |d| d.opacity(0.5)),
            );
        self.contents(header, footer, p, cx)
    }
    pub(crate) fn stats_view(&self, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let id: ElementId = "stats-ref-filter".into();
        let header = bar(p)
            .h(px(45.))
            .gap_2()
            .child("选择统计分支")
            .child(
                probe::instrument(div().id(id.clone()), &id)
                    .flex_1()
                    .min_w_0()
                    .child(input_field(&self.field, p)),
            )
            .child(
                btn("stats-ref-close", p, false)
                    .child("取消")
                    .on_click(cx.listener(|s, _, w, cx| s.close_stats_refs(w, cx))),
            );
        let footer = bar(p).child("按所列提交 ID 固定统计范围。↑ ↓ 选择，Enter 应用，Esc 返回。");
        overlay(
            col()
                .w(relative(0.82))
                .h(relative(0.74))
                .max_w(px(790.))
                .max_h(px(570.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .overflow_hidden()
                .child(self.contents(header, footer, p, cx)),
        )
    }
    fn contents(&self, header: Div, footer: Div, p: Colors, cx: &Context<Shell>) -> Div {
        let mut body = col().flex_1().min_h_0().child(header);
        if self.pending || self.matches.is_empty() {
            body = body.child(
                div()
                    .flex_1()
                    .p_3()
                    .text_color(rgb(p.dim))
                    .child(if self.pending {
                        "正在筛选…"
                    } else {
                        "没有匹配的引用"
                    }),
            );
        } else {
            let list = uniform_list(
                "history-ref-list",
                self.matches.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(d) = s.picker_mut() else {
                        return Vec::new();
                    };
                    range.filter_map(|i| d.row(i, p, cx)).collect()
                }),
            );
            body = body.child(scroll_list("rail-history-refs", list, &self.list, p, cx));
        }
        body.child(footer)
    }
}

impl Shell {
    fn picker_mut(&mut self) -> Option<&mut Picker> {
        if self.hub.is_some() {
            return self.comparison_ref_slot()?.as_mut();
        }
        if self.revisions.is_some() {
            return self.stats_ref_slot()?.as_mut();
        }
        self.tabs.get_mut(self.active)?.panel.picker.as_mut()
    }

    pub(crate) fn open_stats_refs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let id = t.id;
        let refs = t.refs.clone();
        let Some(slot) = self.stats_ref_slot() else {
            return;
        };
        let field = TextInput::create("搜索本地或远程跟踪分支", cx);
        *slot = Some(Picker {
            stats: true,
            compare: None,
            field: field.clone(),
            matches: filter_refs(&refs, "", true, &CancelToken::new()),
            refs,
            exclude: false,
            chosen: Default::default(),
            list: UniformListScrollHandle::new(),
            filter: Default::default(),
            needle: String::new(),
            pending: false,
            cursor: 0,
        });
        self.observe_picker(field, id, w, cx);
    }

    pub(super) fn toggle_history_refs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active).filter(|t| !t.demo) else {
            return;
        };
        if tab.panel.picker.take().is_some() {
            self.focus.focus(w, cx);
            cx.notify();
            return;
        }
        tab.panel.menu = None;
        tab.panel.selection = None;
        tab.highlight_selection();
        let id = tab.id;
        let field = TextInput::create("搜索分支、标签或完整引用名", cx);
        let exclude = matches!(
            tab.panel.scope,
            HistoryScope::References { exclude: true, .. }
        );
        tab.panel.picker = Some(Picker {
            stats: false,
            compare: None,
            field: field.clone(),
            refs: tab.refs.clone(),
            exclude,
            chosen: selected_names(&tab.panel.scope, exclude),
            matches: (0..tab.refs.len()).collect(),
            list: UniformListScrollHandle::new(),
            filter: Request::default(),
            needle: String::new(),
            pending: false,
            cursor: 0,
        });
        self.observe_picker(field, id, w, cx);
    }

    fn observe_picker(
        &mut self,
        field: Entity<TextInput>,
        id: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.observe(&field, move |s, field, cx| {
            let Some(d) = s.picker_mut().filter(|d| d.field == field) else {
                return;
            };
            if field.read(cx).is_composing() {
                return;
            }
            let needle = field.read(cx).content.trim().to_lowercase();
            if needle == d.needle {
                return;
            }
            d.needle = needle.clone();
            d.filter.next();
            d.pending = true;
            let refs = d.refs.clone();
            let stats = d.stats;
            let skip = d
                .compare
                .as_ref()
                .map(|source| source.item.full_name.clone());
            let comparing = skip.is_some();
            if let Some(source) = &mut d.compare {
                source.error = None;
            }
            let token = d.filter.token.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                if token.is_cancelled() {
                    return;
                }
                let worker = token.clone();
                let rows = cx
                    .background_executor()
                    .spawn(async move {
                        let mut rows = filter_refs(&refs, &needle, stats, &worker);
                        if let Some(name) = skip {
                            rows.retain(|&i| refs[i].full_name != name);
                        }
                        rows
                    })
                    .await;
                if token.is_cancelled() {
                    return;
                }
                let _ = this.update(cx, |s, cx| {
                    let picker = if comparing {
                        s.comparison_ref_slot().and_then(Option::as_mut)
                    } else if stats {
                        s.stats_ref_slot().and_then(Option::as_mut)
                    } else {
                        s.tabs
                            .iter_mut()
                            .find(|t| t.id == id)
                            .and_then(|t| t.panel.picker.as_mut())
                    };
                    if let Some(d) = picker.filter(|d| d.field == field) {
                        d.matches = rows;
                        d.cursor = 0;
                        d.pending = false;
                        d.list.scroll_to_item(0, ScrollStrategy::Top);
                        cx.notify();
                    }
                });
            })
            .detach();
            cx.notify();
        })
        .detach();
        field.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    pub(crate) fn history_ref_key(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.overview || (self.revisions.is_none() && self.hub.is_none() && !self.can_open()) {
            return false;
        }
        let Some(d) = self
            .picker_mut()
            .filter(|d| d.stats || d.compare.is_some() || d.field.focus_handle(cx).is_focused(w))
        else {
            return false;
        };
        if d.field.read(cx).is_composing() {
            return true;
        }
        match ev.keystroke.key.as_str() {
            "escape" if d.compare.is_some() => self.close_ref_comparison(w, cx),
            "escape" if d.stats => self.close_stats_refs(w, cx),
            "escape" => self.toggle_history_refs(w, cx),
            "up" | "down" if !d.pending && !d.matches.is_empty() => {
                d.cursor = if ev.keystroke.key == "up" {
                    d.cursor.saturating_sub(1)
                } else {
                    (d.cursor + 1).min(d.matches.len() - 1)
                };
                d.list.scroll_to_item(d.cursor, ScrollStrategy::Nearest);
                cx.notify();
            }
            "enter" if !d.pending && !ev.is_held => {
                if let Some(&i) = d.matches.get(d.cursor) {
                    if d.compare.is_some() {
                        self.choose_ref_comparison(i, w, cx);
                        return true;
                    }
                    if d.stats {
                        let choice = d.refs[i].clone();
                        self.select_stats_ref(choice.full_name, choice.id, w, cx);
                        return true;
                    }
                    d.toggle(&d.refs[i].full_name.clone());
                    cx.notify();
                }
            }
            _ => {}
        }
        true
    }

    pub(crate) fn filter_history_ref(
        &mut self,
        full_name: String,
        exclude: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.filter_history_names([full_name], exclude, w, cx)
    }

    // Apply both names in one navigation step, even when they share a tip.
    pub(crate) fn filter_history_names(
        &mut self,
        add: impl IntoIterator<Item = String>,
        exclude: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let names = extend_names(&t.panel.scope, exclude, add);
        self.apply_history_refs(names, exclude, w, cx);
    }

    fn apply_history_refs(
        &mut self,
        names: BTreeSet<String>,
        exclude: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = if names.is_empty() {
            HistoryScope::All
        } else {
            HistoryScope::References {
                exclude,
                names: names.into_iter().collect::<Vec<_>>().into(),
            }
        };
        self.select_history_scope(scope, w, cx);
    }

    fn select_history_scope(
        &mut self,
        scope: HistoryScope,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overview = false;
        self.enter_history();
        let Some(t) = self.tabs.get_mut(self.active).filter(|t| !t.demo) else {
            return;
        };
        t.remember_position();
        t.panel.picker = None;
        t.panel.jump = None;
        t.panel.menu = None;
        t.panel.tip_label = None;
        t.panel.scope = scope;
        if t.panel.search == Search::Id && !t.query.is_empty() {
            t.query.clear();
            self.search.update(cx, |s, c| s.reset(w, c));
        }
        t.history_input(&t.query.clone(), self.settings.topo, &self.jobs, false);
        self.focus.focus(w, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{BTreeSet, HistoryScope, extend_names};

    #[test]
    fn upstream_filters_preserve_full_names_and_only_extend_the_same_mode() {
        let local = "refs/heads/topic".to_owned();
        let remote = "refs/remotes/demo/follow".to_owned();
        let tag = "refs/tags/topic".to_owned();
        for exclude in [false, true] {
            let existing = HistoryScope::References {
                exclude,
                names: vec![tag.clone(), local.clone()].into(),
            };
            let pair = [local.clone(), remote.clone()];
            assert_eq!(
                extend_names(&existing, exclude, pair.clone()),
                BTreeSet::from([local.clone(), remote.clone(), tag.clone()])
            );
            assert_eq!(
                extend_names(&existing, !exclude, pair.clone()),
                BTreeSet::from(pair)
            );
            assert_eq!(
                extend_names(&HistoryScope::CurrentWithUpstream, exclude, [local.clone()]),
                BTreeSet::from([local.clone()])
            );
        }
    }
}
