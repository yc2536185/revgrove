//! Two-stage review of a frozen group. Never pass a commit message or a
//! user-entered command to Git. Enter alone does not approve a write.
use super::*;
use revgrove_operations::{
    Operations,
    interactive::{MAX_REPLAY, ReplayKind, ReplayPlan},
};

pub(super) struct Dialog {
    sources: Vec<Arc<Commit>>,
    kind: ReplayKind,
    approval: Entity<TextInput>,
    plan: Option<Arc<ReplayPlan>>,
    error: String,
    pending: bool,
    paths: bool,
    list: UniformListScrollHandle,
}

impl Dialog {
    pub(super) fn composing(&self, cx: &App) -> bool {
        self.approval.read(cx).is_composing()
    }
    fn approved(&self, cx: &App) -> bool {
        !self.pending
            && !self.composing(cx)
            && self
                .plan
                .as_ref()
                .is_some_and(|p| p.confirmation() == self.approval.read(cx).content.as_ref())
    }
    fn trace(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_REPLAY_TRACE") else {
            return;
        };
        let plan = self.plan.as_ref();
        let data = serde_json::json!({
            "event":event,"picking":self.kind==ReplayKind::Pick,"count":self.sources.len(),
            "sources":plan.map(|p|p.commits().iter().map(|c|&c.source).collect::<Vec<_>>()),
            "results":plan.map(|p|p.commits().iter().map(|c|&c.result).collect::<Vec<_>>()),
            "tip":plan.map(|p|p.target()),"recovery":plan.map(|p|p.recovery_branch()),
            "files":plan.map(|p|p.affected().len())
        });
        if let Ok(mut log) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(log, "{data}");
        }
    }

    fn row(&self, i: usize, p: Colors) -> Option<Div> {
        let mut card = col()
            .w_full()
            .px_2()
            .gap_1()
            .justify_center()
            .border_b_1()
            .border_color(rgb(p.line));
        if let Some(plan) = &self.plan {
            if self.paths {
                let path = plan.affected().get(i)?.display().to_string();
                return Some(
                    card.h(px(32.)).child(
                        cut()
                            .id(("group-file", i))
                            .child(path.clone())
                            .tooltip(tip(path, p)),
                    ),
                );
            }
            let item = plan.commits().get(i)?;
            let name = item.message.lines().next().unwrap_or_default();
            card = card
                .h(px(112.))
                .child(
                    row()
                        .gap_2()
                        .child(badge(p, format!("第 {} 步", i + 1)))
                        .child(cut().flex_1().child(name.to_string())),
                )
                .child(
                    cut()
                        .font_family("Consolas")
                        .child(format!("来源  {}", item.source)),
                )
                .child(
                    cut()
                        .font_family("Consolas")
                        .text_color(rgb(p.accent))
                        .child(format!("结果  {}", item.result)),
                )
                .child(cut().text_color(rgb(p.dim)).child(item.author.clone()));
        } else {
            let item = self.sources.get(i)?;
            card = card
                .h(px(60.))
                .child(cut().font_family("Consolas").child(item.id.clone()))
                .child(cut().child(item.subject.clone()));
        }
        Some(card)
    }

    pub(crate) fn view(&self, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let mut header = bar(p)
            .h(px(46.))
            .gap_2()
            .child("批量提交操作")
            .child(badge(p, format!("已选 {} 项", self.sources.len())));
        if self.plan.is_none() && !self.pending {
            for (key, kind) in [
                ("group-pick", ReplayKind::Pick),
                ("group-revert", ReplayKind::Revert),
            ] {
                header = header.child(btn(key, p, self.kind == kind).child(kind.label()).on_click(
                    cx.listener(move |s, _, _, cx| {
                        if let Some(d) = s.replay_mut().filter(|d| !d.pending && d.plan.is_none()) {
                            d.kind = kind;
                            d.error.clear();
                            cx.notify();
                        }
                    }),
                ));
            }
        } else {
            header = header.child(badge(p, self.kind.label()));
        }
        let mut body = col().flex_1().min_h_0().gap_2().p_3();
        let mut footer = bar(p).h(px(54.)).gap_2();
        let mut count = self.sources.len();
        if let Some(plan) = &self.plan {
            body = body
                .child(cut().child(format!(
                    "目标分支  {}    ·    {} 个变化路径    ·    去重 {} 项",
                    plan.branch(),
                    plan.affected().len(),
                    plan.duplicates()
                )))
                .child(
                    cut()
                        .font_family("Consolas")
                        .child(format!("原 HEAD  {}", plan.original_head())),
                )
                .child(
                    cut()
                        .font_family("Consolas")
                        .text_color(rgb(p.accent))
                        .child(format!("新 HEAD  {}", plan.target())),
                )
                .child(cut().child(format!("本地恢复分支  {}", plan.recovery_branch())))
                .child(
                    row()
                        .gap_2()
                        .child("以下为实际执行顺序，确认后一次发布全部结果。")
                        .child(
                            btn("group-paths", p, self.paths)
                                .child(if self.paths {
                                    "返回顺序"
                                } else {
                                    "变化路径"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(d) = s.replay_mut() {
                                        d.paths = !d.paths;
                                        d.list = UniformListScrollHandle::new();
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            count = if self.paths {
                plan.affected().len()
            } else {
                plan.commits().len()
            };
        } else {
            let hint = if self.kind == ReplayKind::Pick {
                "按父链从旧到新，保留原作者并在说明中附上来源 ID。已包含的提交会阻止整组操作。"
            } else {
                "按父链从新到旧，创建逐条反向提交。仅可还原当前分支历史中的提交。"
            };
            body=body.child(div().child(hint)).child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(
                "以下是列表选择顺序。仅接受干净工作树中的 2–64 个连续单父提交。预演冲突时不发布任何步骤。"));
        }
        let list = uniform_list(
            (
                "group-list",
                if self.paths {
                    2
                } else {
                    usize::from(self.plan.is_some())
                },
            ),
            count,
            cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                let Some(d) = s.relations.as_ref().and_then(|r| r.replay.as_deref()) else {
                    return Vec::new();
                };
                range.filter_map(|i| d.row(i, p)).collect()
            }),
        );
        body = body.child(scroll_list("rail-group", list, &self.list, p, cx));
        if !self.error.is_empty() {
            body = body.child(
                div()
                    .id("group-error")
                    .max_h(px(115.))
                    .overflow_y_scroll()
                    .text_color(rgb(p.red))
                    .child(self.error.clone()),
            );
        }
        if self.plan.is_none() || !self.pending {
            footer = footer.child(btn("group-close", p, false).child("取消").on_click(
                cx.listener(|s, _, w, cx| {
                    if !s.actions.busy {
                        s.close_relations(w, cx)
                    }
                }),
            ));
        }
        if self.pending {
            footer = footer.child(if self.plan.is_some() {
                "正在发布已核对的结果，请等待完成…"
            } else {
                "在临时对象库中预演…"
            });
        } else if let Some(plan) = &self.plan {
            let id: ElementId = "group-approval".into();
            let ready = self.approved(cx);
            footer = footer
                .child(
                    btn("group-again", p, false)
                        .child("返回修改")
                        .on_click(cx.listener(|s, _, w, cx| {
                            if let Some(d) = s.replay_mut().filter(|d| !d.pending) {
                                d.plan = None;
                                d.paths = false;
                                d.list = UniformListScrollHandle::new();
                                d.approval.update(cx, |f, c| f.reset(w, c));
                                cx.notify();
                            }
                        })),
                )
                .child(
                    div()
                        .font_family("Consolas")
                        .child(plan.confirmation().to_owned()),
                )
                .child(
                    probe::instrument(div().id(id.clone()), &id)
                        .flex_1()
                        .min_w_0()
                        .child(input_field(&self.approval, p)),
                )
                .child(
                    primary(
                        if ready {
                            "group-apply"
                        } else {
                            "group-disabled"
                        },
                        p,
                    )
                    .child("确认发布")
                    .when(!ready, |b| b.opacity(0.45))
                    .when(ready, |b| {
                        b.on_click(cx.listener(|s, _, w, cx| s.run_group_replay(true, w, cx)))
                    }),
                );
        } else {
            footer = footer.child(div().flex_1()).child(
                primary("group-preview", p)
                    .child("隔离预演")
                    .on_click(cx.listener(|s, _, w, cx| s.run_group_replay(false, w, cx))),
            );
        }
        overlay(
            col()
                .w(relative(0.93))
                .h(relative(0.87))
                .max_w(px(930.))
                .max_h(px(750.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .overflow_hidden()
                .child(header)
                .child(body)
                .child(footer),
        )
    }
}

impl Shell {
    fn replay_mut(&mut self) -> Option<&mut Dialog> {
        self.relations.as_mut()?.replay.as_deref_mut()
    }

    pub(crate) fn open_group_replay(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || !self.can_open() {
            return;
        }
        let Some(t) = self
            .tabs
            .get(self.active)
            .filter(|t| !t.demo && !t.show_local && !t.loading)
        else {
            return;
        };
        let Some(sel) = &t.panel.selection else {
            return;
        };
        if !(2..=MAX_REPLAY).contains(&sel.rows.len()) {
            return;
        }
        let Some(sources) = sel
            .rows
            .iter()
            .map(|&i| {
                t.visible.binary_search(&i).ok()?;
                t.history.commits.get(i).cloned()
            })
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let mut inspector = Inspector::new(t.id, sources[0].id.clone(), VecDeque::new());
        let approval = TextInput::create("输入左侧完整确认文本", cx);
        cx.observe(&approval, |s, f, cx| {
            if s.replay_mut().is_some_and(|d| d.approval == f) {
                cx.notify();
            }
        })
        .detach();
        let dialog = Dialog {
            sources,
            kind: ReplayKind::Pick,
            approval,
            plan: None,
            error: String::new(),
            pending: false,
            paths: false,
            list: UniformListScrollHandle::new(),
        };
        dialog.trace("opened");
        inspector.replay = Some(Box::new(dialog));
        self.relations = Some(inspector);
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn run_group_replay(&mut self, writing: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy || self.actions.readonly {
            return;
        }
        let Some(panel) = &mut self.relations else {
            return;
        };
        let Some(d) = panel.replay.as_deref_mut().filter(|d| !d.pending) else {
            return;
        };
        let Some(t) = self
            .tabs
            .get(self.active)
            .filter(|t| t.id == panel.tab && !t.demo)
        else {
            return;
        };
        let Some(repo) = t.repo.clone() else {
            return;
        };
        if writing != d.plan.is_some() || (writing && !d.approved(cx)) {
            return;
        }
        let plan = d.plan.clone();
        let approval = d.approval.read(cx).content.to_string();
        let sources = d.sources.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        let kind = d.kind;
        let common = repo.common_dir.clone();
        let tab = panel.tab;
        let cancel = panel.cancel.clone();
        d.pending = true;
        d.error.clear();
        self.actions.busy = writing;
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let group =
                revgrove_git::journal::Request::new(tab, revgrove_git::journal::Task::Replay);
            let worker = cancel.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    group.run(|| {
                        let ops = Operations::new(&repo, &worker);
                        if let Some(plan) = plan {
                            ops.confirm_replay(&plan, &approval)
                                .map(|note| (Some(note), plan))
                        } else {
                            ops.preview_replay(kind, &sources)
                                .map(|plan| (None, Arc::new(plan)))
                        }
                    })
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                if writing {
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        kind.label(),
                        activity::Outcome::from_result(&outcome),
                    );
                    for t in &mut s.tabs {
                        if t.repo.as_ref().is_some_and(|r| r.common_dir == common) {
                            if t.id == tab {
                                t.refresh(&s.jobs);
                            } else {
                                t.stale = true;
                            }
                        }
                    }
                    cx.notify();
                }
                if cancel.is_cancelled() {
                    return;
                }
                let Some(d) = s.replay_mut() else {
                    return;
                };
                d.pending = false;
                d.paths = false;
                d.list = UniformListScrollHandle::new();
                d.approval.update(cx, |f, c| f.reset(w, c));
                match outcome {
                    Ok((Some(note), _)) => {
                        d.trace("published");
                        s.notice = note;
                        s.close_relations(w, cx);
                    }
                    Ok((None, plan)) => {
                        d.plan = Some(plan);
                        d.trace("ready");
                        d.approval.focus_handle(cx).focus(w, cx);
                    }
                    Err(error) => {
                        d.error = error.to_string();
                        d.plan = None;
                        d.trace(if writing { "rejected" } else { "stopped" });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
