//! Direction-sensitive B-side comparison. Keep the actual A/B separate from
//! the left snapshot handed to the two-tree diff engine.
use super::*;
use revgrove_git::ComparisonBases;

#[derive(Clone)]
struct Pair {
    a: String,
    b: String,
    linked: Option<[RelatedCommit; 2]>,
}
impl Pair {
    fn new(t: &Tab, a: &str, b: &str) -> Self {
        let linked = match &t.panel.pins.0 {
            [Some(left), Some(right)] if left.id == a && right.id == b => {
                Some([left.clone(), right.clone()])
            }
            _ => None,
        };
        Self {
            a: a.to_owned(),
            b: b.to_owned(),
            linked,
        }
    }
    fn swap(&mut self) {
        std::mem::swap(&mut self.a, &mut self.b);
        if let Some(linked) = &mut self.linked {
            linked.swap(0, 1);
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::history) struct AncestryView {
    a: String,
    b: String,
    base: String,
}

impl AncestryView {
    pub(in crate::history) fn window_comparison(
        a: String,
        b: String,
        base: Option<String>,
    ) -> (String, DiffTarget, Option<Self>) {
        let Some(base) = base else {
            let title = format!("A {} → B {}", short(&a), short(&b));
            return (title, DiffTarget::Range(a, b), None);
        };
        let target = DiffTarget::Range(base.clone(), b.clone());
        let view = Self { a, b, base };
        (view.title(), target, Some(view))
    }

    fn title(&self) -> String {
        format!(
            "A {}  ·  基点 {} → B {}",
            short(&self.a),
            short(&self.base),
            short(&self.b)
        )
    }
}

impl Tab {
    pub(in crate::history) fn active_base(&self) -> Option<&AncestryView> {
        self.custom_compare.as_ref()?;
        let view = self.panel.ancestor.as_ref()?;
        matches!(&self.target,Some(DiffTarget::Range(left,right)) if left==&view.base && right==&view.b).then_some(view)
    }

    pub(crate) fn ancestor_comparison(&self) -> bool {
        self.active_base().is_some()
    }

    pub(crate) fn snapshot_pair(&self) -> Option<crate::snapshot::Target> {
        let DiffTarget::Range(left, right) = self.target.as_ref()? else {
            return None;
        };
        let active = self.active_base();
        Some(crate::snapshot::Target::Compare {
            a: active.map_or(left, |v| &v.a).clone(),
            b: right.clone(),
            base: active.map(|v| v.base.clone()),
        })
    }

    fn displayed_pair(&self) -> Option<Pair> {
        if let Some(view) = self.active_base() {
            return Some(Pair::new(self, &view.a, &view.b));
        }
        if let Some(DiffTarget::Range(a, b)) = &self.target {
            return Some(Pair::new(self, a, b));
        }
        None
    }
}

pub(super) struct Dialog {
    pair: Pair,
    from_relations: bool,
    result: Option<ComparisonBases>,
    error: Option<String>,
    chosen: Option<usize>,
    cancel: CancelToken,
    list: UniformListScrollHandle,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Dialog {
    fn selected(&self) -> Option<&String> {
        self.result.as_ref()?.bases.get(self.chosen?)
    }

    fn trace(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_BASE_TRACE") else {
            return;
        };
        let row = serde_json::json!({
            "event":event,"a":self.pair.a,"b":self.pair.b,"chosen":self.selected(),
            "bases":self.result.as_ref().map(|r|&r.bases),
            "left":self.result.as_ref().map(|r|r.left_only),
            "right":self.result.as_ref().map(|r|r.right_only),"failed":self.error.is_some(),
        });
        if let Ok(mut out) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
        {
            let _ = writeln!(out, "{row}");
        }
    }

    fn swap(&mut self) {
        self.pair.swap();
        if let Some(result) = &mut self.result {
            std::mem::swap(&mut result.left_only, &mut result.right_only);
        }
        self.trace("swap");
    }

    pub(crate) fn view(&self, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let mut body = col().p_3().gap_2().min_h_0().flex_1();
        for (title, oid, count) in [
            ("A", &self.pair.a, self.result.as_ref().map(|v| v.left_only)),
            (
                "B",
                &self.pair.b,
                self.result.as_ref().map(|v| v.right_only),
            ),
        ] {
            body = body.child(
                row()
                    .gap_2()
                    .child(badge(p, title))
                    .child(cut().font_family("Consolas").flex_1().child(oid.clone()))
                    .when_some(count, |d, n| d.child(badge(p, format!("独有 {n} 条")))),
            );
        }
        if let Some(result) = &self.result {
            let message = match result.bases.len() {
                0 => "两段历史没有共同祖先。可以直接比较 A 与 B 的快照。",
                1 if result.bases[0] == self.pair.b => {
                    "B 本身是共同祖先，此方向的差异为空。可交换 A/B 查看另一端。"
                }
                1 if result.bases[0] == self.pair.a => {
                    "A 是 B 的祖先，此方向与直接比较的结果相同。"
                }
                1 => "找到唯一共同祖先。比较从该提交到 B 的改动，排除只在 A 上的改动。",
                _ => "有多个最优共同祖先。请选择一个具体提交作为比较基点，程序不会自动择一。",
            };
            body = body.child(div().child(message));
            if !result.bases.is_empty() {
                let list = uniform_list(
                    "base-list",
                    result.bases.len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        let Some(state) = s.relations.as_ref().and_then(|r| r.bases.as_deref())
                        else {
                            return Vec::new();
                        };
                        let Some(r) = &state.result else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|i| {
                                let id = r.bases.get(i)?.clone();
                                let active = state.chosen == Some(i);
                                Some(
                                    btn(("base-choice", i), p, active)
                                        .h(px(36.))
                                        .w_full()
                                        .gap_2()
                                        .child(badge(p, if active { "基点" } else { "选择" }))
                                        .child(cut().font_family("Consolas").child(id.clone()))
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            if let Some(d) = s.base_dialog_mut()
                                                && d.result.as_ref().and_then(|r| r.bases.get(i))
                                                    == Some(&id)
                                            {
                                                d.chosen = Some(i);
                                                d.trace("choose");
                                                cx.notify();
                                            }
                                        })),
                                )
                            })
                            .collect()
                    }),
                );
                body = body.child(scroll_list("rail-bases", list, &self.list, p, cx));
            }
        } else if let Some(error) = &self.error {
            body = body.child(div().text_color(rgb(p.red)).child(error.clone()));
        } else {
            body = body.child("正在核对两个提交的共同祖先…");
        }
        let mut footer = bar(p)
            .h(px(50.))
            .gap_2()
            .child(
                btn("base-close", p, false)
                    .child("取消")
                    .on_click(cx.listener(|s, _, w, cx| s.close_bases(w, cx))),
            )
            .child(
                btn("base-swap", p, false)
                    .child("交换 A/B")
                    .when(self.result.is_some(), |b| {
                        b.on_click(cx.listener(|s, _, _, cx| {
                            if let Some(d) = s.base_dialog_mut() {
                                d.swap();
                                cx.notify();
                            }
                        }))
                    })
                    .when(self.result.is_none(), |b| b.opacity(0.45)),
            )
            .child(div().flex_1())
            .child(
                btn("base-direct", p, false)
                    .child("直接比较 A → B")
                    .on_click(cx.listener(|s, _, w, cx| s.use_comparison(false, w, cx))),
            );
        if self.selected().is_some() {
            footer = footer.child(
                primary("base-apply", p)
                    .child("比较基点 → B")
                    .on_click(cx.listener(|s, _, w, cx| s.use_comparison(true, w, cx))),
            );
        }
        overlay(
            col()
                .w(relative(0.92))
                .h(relative(0.72))
                .max_w(px(820.))
                .max_h(px(420.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .overflow_hidden()
                .child(bar(p).h(px(42.)).child("共同祖先比较"))
                .child(body)
                .child(footer),
        )
    }
}

impl Shell {
    fn relation_pair(&self) -> Option<Pair> {
        let tab = self.tabs.get(self.active)?;
        let panel = self.relations.as_ref().filter(|p| p.tab == tab.id)?;
        let (a, b) = tab.panel.pins.pair(panel.data.as_ref()?)?;
        Some(Pair::new(tab, &a.id, &b.id))
    }

    pub(super) fn compare_relations(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(pair) = self.relation_pair() else {
            return;
        };
        if let Some(panel) = self.relations.take() {
            panel.observe("compare", &self.tabs[self.active]);
        }
        self.apply_pair(pair, None, w, cx);
        self.tabs[self.active].report_history("graph-compare");
    }

    fn base_dialog_mut(&mut self) -> Option<&mut Dialog> {
        self.relations.as_mut()?.bases.as_deref_mut()
    }

    pub(super) fn close_bases(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.base_dialog_mut().is_some_and(|d| d.from_relations) {
            if let Some(panel) = &mut self.relations {
                panel.bases = None;
            }
            self.focus.focus(w, cx);
            cx.notify();
        } else {
            self.close_relations(w, cx);
        }
    }

    pub(crate) fn open_comparison_bases(
        &mut self,
        from_relations: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.busy || (!from_relations && !self.can_open()) {
            return;
        }
        let Some(t) = self.tabs.get(self.active).filter(|t| !t.demo) else {
            return;
        };
        let Some(repo) = t.repo.clone() else { return };
        let pair = if from_relations {
            let Some(pair) = self.relation_pair() else {
                return;
            };
            pair
        } else {
            let Some(pair) = t.displayed_pair() else {
                return;
            };
            self.relations = Some(Inspector::new(t.id, pair.b.clone(), VecDeque::new()));
            pair
        };
        let Some(owner) = &mut self.relations else {
            return;
        };
        let tab = t.id;
        let (a, b) = (pair.a.clone(), pair.b.clone());
        let cancel = CancelToken::new();
        owner.bases = Some(Box::new(Dialog {
            pair,
            from_relations,
            result: None,
            error: None,
            chosen: None,
            list: UniformListScrollHandle::new(),
            cancel: cancel.clone(),
        }));
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let worker = cancel.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { repo.comparison_bases(&a, &b, &worker) })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if cancel.is_cancelled() || s.tabs.get(s.active).is_none_or(|t| t.id != tab) {
                    return;
                }
                let Some(d) = s.base_dialog_mut() else {
                    return;
                };
                match outcome {
                    Ok(result) => {
                        d.chosen = (result.bases.len() == 1).then_some(0);
                        d.result = Some(result);
                    }
                    Err(error) => d.error = Some(error.to_string()),
                }
                d.trace("ready");
                cx.notify();
            });
        })
        .detach();
    }

    fn use_comparison(&mut self, from_base: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.base_dialog_mut() else {
            return;
        };
        let base = if from_base {
            let Some(selected) = d.selected() else { return };
            Some(selected.clone())
        } else {
            None
        };
        let pair = d.pair.clone();
        d.trace(if from_base { "base" } else { "direct" });
        self.relations = None;
        self.apply_pair(pair, base, w, cx);
    }

    fn apply_pair(
        &mut self,
        pair: Pair,
        base: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if let Some(ends) = pair.linked {
            t.panel.pins.0 = ends.map(Some);
        }
        let left = base.as_ref().unwrap_or(&pair.a).clone();
        let view = base.map(|base| AncestryView {
            a: pair.a.clone(),
            b: pair.b.clone(),
            base,
        });
        let title = view.as_ref().map_or_else(
            || format!("A {} → B {}", short(&pair.a), short(&pair.b)),
            AncestryView::title,
        );
        self.compare_oid(left, pair.b, title, w, cx);
        let t = &mut self.tabs[self.active];
        t.panel.ancestor = view;
        t.report_history(if t.ancestor_comparison() {
            "base-compare"
        } else {
            "direct-compare"
        });
    }

    pub(crate) fn leave_snapshot(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(DiffTarget::Range(_, b)) = &t.target else {
            return;
        };
        if let Some(i) = t
            .history
            .index(b)
            .filter(|i| t.visible.binary_search(i).is_ok())
        {
            t.remember_position();
            t.choose(i, false, &self.jobs);
            self.focus.focus(w, cx);
            cx.notify();
        } else {
            // Never substitute the first visible commit for an off-page B.
            let oid = b.clone();
            self.jump(&oid, w, cx);
        }
    }

    fn change_pair(&mut self, swap: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(mut pair) = t.displayed_pair() else {
            return;
        };
        let base = if swap {
            pair.swap();
            t.active_base().map(|v| v.base.clone())
        } else {
            None
        };
        self.apply_pair(pair, base, w, cx);
    }

    pub(crate) fn snapshot_caption(
        &self,
        t: &Tab,
        title: &str,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let Some(DiffTarget::Range(left, right)) = &t.target else {
            return cut().flex_1().child(title.to_owned());
        };
        let current = t.active_base();
        let a = current.map_or(left.as_str(), |view| view.a.as_str());
        let owner = t.key(Scope::Detail);
        let caption = match title.strip_prefix("当前 HEAD → ") {
            Some(short_id) if short_id == short(right) => "从当前 HEAD",
            _ => title,
        };
        let narrow = self.nav.panels.history < 790.;
        let link = |key: &'static str, role: &'static str, oid: &str| {
            let value = oid.to_owned();
            let shown = if narrow {
                oid.get(..7).unwrap_or(oid)
            } else {
                short(oid)
            };
            btn(key, p, false)
                .px_1()
                .gap_1()
                .font_family("Consolas")
                .text_color(rgb(p.accent))
                .child(format!("{role} {shown}"))
                .tooltip(tip(format!("定位到 {role} · {oid}\n{title}"), p))
                .on_click(
                    cx.listener(move |s, _, w, cx| s.locate_local_id(owner, value.clone(), w, cx)),
                )
        };
        row()
            .gap_1()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(link("compare-endpoint-a", "A", a))
            .when(current.is_some(), |d| {
                d.child(link("compare-endpoint-base", "基点", left))
            })
            .child("→")
            .child(link("compare-endpoint-b", "B", right))
            .when(!caption.starts_with("A "), |d| {
                d.child(cut().flex_1().child(caption.to_owned()))
            })
    }

    pub(crate) fn base_controls(&self, t: &Tab, p: Colors, cx: &Context<Self>) -> Div {
        let from_base = t.ancestor_comparison();
        let narrow = self.nav.panels.history < 780.;
        let owner = t.key(Scope::Detail);
        let ready = t.still_showing(owner);
        row()
            .flex_shrink_0()
            .gap_1()
            .child(
                btn("viewer-candidates", p, false)
                    .px_1()
                    .aria_label("查看 A 与 B 的分叉提交")
                    .tooltip(tip(
                        "按原始 A/B 查看独有提交，排除合并和对侧已有的等价补丁",
                        p,
                    ))
                    .child(if narrow {
                        "分叉…"
                    } else {
                        "分叉提交…"
                    })
                    .when(!ready, |d| d.opacity(0.45))
                    .when(ready, |d| {
                        d.on_click(cx.listener(move |s, _, w, cx| s.open_candidates(owner, w, cx)))
                    }),
            )
            .child(
                btn("viewer-bases", p, false)
                    .px_1()
                    .aria_label("查看共同祖先")
                    .tooltip(tip("显示 A 与 B 的共同祖先，比较基点与 B 的差异", p))
                    .child(if narrow {
                        "祖先…"
                    } else {
                        "共同祖先…"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.open_comparison_bases(false, w, cx))),
            )
            .when(from_base, |d| {
                d.child(
                    btn("viewer-direct", p, false)
                        .px_1()
                        .aria_label("直接比较 A 与 B 两个快照")
                        .tooltip(tip("回到 A → B 两个快照的直接比较", p))
                        .child(if narrow { "直接" } else { "直接比较" })
                        .on_click(cx.listener(|s, _, w, cx| s.change_pair(false, w, cx))),
                )
            })
            .child(
                btn("swap", p, false)
                    .px_1()
                    .tooltip(tip(
                        if from_base {
                            "交换 A 和 B，保留基点并查看另一端"
                        } else {
                            "交换左右快照"
                        },
                        p,
                    ))
                    .child(if narrow {
                        "交换"
                    } else if from_base {
                        "交换 A/B"
                    } else {
                        "交换左右"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.change_pair(true, w, cx))),
            )
    }
}
