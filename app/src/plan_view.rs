use super::*;
impl Shell {
    fn stash_choice(&self, flow: &Flow, p: Colors, cx: &Context<Self>) -> Div {
        let mut modes = row().gap_2().flex_wrap();
        let Intent::CreateStash { scope, keep_index } = flow.intent else {
            return modes;
        };
        use StashScope::*;
        for (id, label, selected, keep) in [
            ("stash-scope-tracked", "已跟踪", Tracked, false),
            ("stash-scope-untracked", "含未跟踪", IncludeUntracked, false),
            ("stash-scope-staged", "仅暂存", StagedOnly, false),
            ("stash-keep-index", "保留暂存", Tracked, true),
        ] {
            modes = modes.child(
                btn(id, p, (scope, keep_index) == (selected, keep))
                    .child(label)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let Some(f) = &mut s.plan else { return };
                        if matches!(f.intent, Intent::CreateStash { .. })
                            && !f.pending
                            && f.preview.is_none()
                        {
                            f.intent = Intent::CreateStash {
                                scope: selected,
                                keep_index: keep,
                            };
                            f.error.clear();
                            f.fields[0].focus_handle(cx).focus(w, cx);
                            cx.notify()
                        }
                    })),
            );
        }
        modes
    }

    fn source_choice(&self, flow: &Flow, p: Colors, cx: &Context<Self>) -> Div {
        let mut row = row().gap_2().flex_wrap();
        let Intent::Add { source, .. } = flow.intent else {
            return row;
        };
        for mode in [
            Start::New,
            Start::Local,
            Start::Track,
            Start::Remote,
            Start::Tag,
            Start::Detached,
        ] {
            row = row.child(
                btn(mode.id(), p, source == mode)
                    .child(mode.label())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let Some(flow) = s.plan.as_mut() else { return };
                        if let Intent::Add { source, .. } = &mut flow.intent {
                            if *source == mode {
                                return;
                            }
                            let keep_remote = matches!(*source, Start::Track | Start::Remote)
                                && matches!(mode, Start::Track | Start::Remote);
                            *source = mode;
                            let names = flow.intent.prompts();
                            if !keep_remote {
                                flow.fields[1] =
                                    TextInput::create(names.get(1).copied().unwrap_or(""), cx);
                                flow.fields[2] =
                                    TextInput::create(names.get(2).copied().unwrap_or(""), cx);
                                flow.watch_branch_field(cx);
                            }
                            flow.choices = !keep_remote
                                && matches!(
                                    mode,
                                    Start::Local | Start::Track | Start::Remote | Start::Tag
                                );
                            flow.branch_list = UniformListScrollHandle::new();
                            flow.error.clear();
                            flow.fields[0].focus_handle(cx).focus(w, cx);
                            cx.notify()
                        }
                    })),
            );
        }
        row
    }
    fn branch_options(&self, flow: &Flow, p: Colors, cx: &Context<Self>) -> Div {
        let mut container = col().gap_1();
        let Intent::Add { source, .. } = flow.intent else {
            return container;
        };
        let refs = self.tabs[self.active].refs.clone();
        let trees = self.tabs[self.active].trees.clone();
        let want = match source {
            Start::Local => RefKind::Local,
            Start::Tag => RefKind::Tag,
            _ => RefKind::Remote,
        };
        let field = flow.fields[1].clone();
        let input = field.read(cx).content.to_string();
        let term = input.trim().to_lowercase();
        let indexes = refs
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.kind == want && (term.is_empty() || r.name.to_lowercase().contains(&term))
            })
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let count = indexes.len();
        if count == 0 {
            return container.child(div().text_color(rgb(p.dim)).child(if term.is_empty() {
                "没有可选引用"
            } else {
                "没有匹配的引用，请清空或更改名称"
            }));
        }
        let local = flow.fields[2].clone();
        let list = uniform_list(
            "tree-branch-list",
            count,
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|k| {
                        let idx = indexes[k];
                        let name = refs[idx].name.clone();
                        let tree = (source == Start::Local)
                            .then(|| revgrove_operations::worktree_for_branch(&trees, &name))
                            .flatten();
                        let field = field.clone();
                        let local = local.clone();
                        btn(("tree-pick", idx), p, input == name)
                            .w_full()
                            .h(px(29.))
                            .child(glyph(if tree.is_some() {
                                Glyph::Worktree
                            } else if source == Start::Tag {
                                Glyph::Tag
                            } else {
                                Glyph::Branch
                            }))
                            .child(cut().flex_1().child(name.clone()))
                            .when_some(tree, |d, t| {
                                d.child(badge(p, format!("已占用 · {}", label(&t.path))))
                                    .cursor_default()
                            })
                            .when(tree.is_none(), |d| {
                                d.on_click(cx.listener(move |s, _, w, cx| {
                                    field.update(cx, |e, cx| e.set_value(name.clone(), w, cx));
                                    if source == Start::Track && local.read(cx).content.is_empty() {
                                        let suffix = name
                                            .split_once('/')
                                            .map_or(name.as_str(), |(_, n)| n)
                                            .to_owned();
                                        local.update(cx, |e, cx| e.set_value(suffix, w, cx));
                                    }
                                    if let Some(f) = s.plan.as_mut() {
                                        f.choices = false;
                                    }
                                    field.focus_handle(cx).focus(w, cx);
                                    cx.notify();
                                }))
                            })
                    })
                    .collect()
            }),
        );
        container = container
            .flex_shrink_0()
            .child(
                div()
                    .text_color(rgb(p.dim))
                    .text_size(px(12.))
                    .child(format!("{count} 个引用 · 在上方输入名称筛选")),
            )
            .child(col().h(px((count.min(5) * 29) as f32)).child(scroll_list(
                "rail-tree-branches",
                list,
                &flow.branch_list,
                p,
                cx,
            )));
        container
    }
    pub fn plan_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let flow = self.plan.as_ref()?;
        if let Some(progress) = &flow.checkout {
            return Some(progress.view(p, cx));
        }
        let shown = flow.generation;
        let dialog = flow.dialog;
        let busy = self.actions.busy;
        let report = match flow.preview.as_deref() {
            Some(Plan::DeleteBranches(_, feedback)) if !busy && !flow.error.is_empty() => {
                feedback.get()
            }
            _ => None,
        };
        let destructive = flow.intent.destructive();
        let local = match flow.preview.as_deref() {
            Some(Plan::Checkout(p)) if matches!(p.action(), CheckoutAction::Local(_)) => Some(p),
            _ => None,
        };
        let keep_changes = local.is_some_and(|p| p.has_local_changes());
        let mut body = col()
            .id("preview")
            .w(px(650.))
            .max_h(relative(0.94))
            .px_5()
            .py_4()
            .gap_3()
            .overflow_y_scroll()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .rounded_lg()
            .shadow_lg()
            .child(
                row()
                    .gap_2()
                    .child(
                        glyph(if destructive {
                            Glyph::Warning
                        } else {
                            Glyph::Branch
                        })
                        .text_color(rgb(if destructive {
                            p.red
                        } else {
                            p.accent
                        })),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(flow.title()),
                    )
                    .child(div().flex_1())
                    .child(badge(
                        p,
                        if busy {
                            "执行中"
                        } else if report.is_some() {
                            "逐项核对"
                        } else if flow.preview.is_some() {
                            "核对操作"
                        } else {
                            "预览"
                        },
                    )),
            )
            .child(
                div()
                    .text_color(rgb(p.dim))
                    .text_size(px(12.))
                    .child(format!(
                        "{}  ·  {}  ·  {}",
                        flow.repo.branch.as_deref().unwrap_or("分离 HEAD"),
                        short(flow.repo.head.as_deref().unwrap_or("未提交")),
                        flow.repo.root.display()
                    )),
            );
        if let Some(options) = self.reset_options(flow, p, cx) {
            body = body.child(options);
        }
        if local.is_some() && flow.error.is_empty() {
            if flow.repo.branch.is_none() {
                body = body.child(
                    div()
                        .text_color(rgb(p.dim))
                        .child("当前处于分离 HEAD 状态。请确认要离开当前提交。"),
                );
            }
            if keep_changes {
                body = body.child(
                    probe::instrument(div().id("checkout-keep-local"), &"checkout-keep-local".into())
                        .p_2()
                        .rounded_md()
                        .bg(rgb(p.sel))
                        .child("工作区还有其他改动。切换时会保留这些改动，不自动储藏。若要先处理改动，请取消。"),
                );
            }
        }
        if let Some(plan) = &flow.preview {
            body = body.child(
                col()
                    .id("preview-summary")
                    .max_h(px(182.))
                    .overflow_y_scroll()
                    .flex_shrink_0()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(if destructive { p.del } else { p.bg }))
                    .children(
                        plan.summary()
                            .lines()
                            .map(|l| div().flex_shrink_0().child(l.to_owned())),
                    ),
            );
            if matches!(plan.as_ref(), Plan::Amend(_)) {
                body = body.child(
                    div()
                        .text_color(rgb(p.dim))
                        .child("编辑提交说明 · 作者和父提交保持不变"),
                );
                body = body.child(row().child(input_field(&flow.fields[0], p)));
            }
            if let Plan::Reset(proposal) = plan.as_ref()
                && let Some(warning) = reset::warning(proposal, &flow.fields[0], p)
            {
                body = body.child(warning);
            }
            if let Plan::DeleteBranches(batch, _) = plan.as_ref() {
                let count = batch.targets().len();
                let plan = plan.clone();
                let show_results = report.is_some();
                let list = uniform_list("delete-branches-list", count, move |range, _, _| {
                    let Plan::DeleteBranches(batch, feedback) = plan.as_ref() else {
                        return vec![];
                    };
                    range
                        .filter_map(|i| {
                            batch.targets().get(i).map(|(name, id)| {
                                if show_results
                                    && let Some(state) =
                                        feedback.get().and_then(|r| r.states.get(i))
                                {
                                    return branch_report::row_view(i, name, id, state, p);
                                }
                                let key = ("delete-target", i);
                                probe::instrument(row().id(key), &key.into())
                                    .h(px(27.))
                                    .gap_2()
                                    .child(glyph(Glyph::Branch).text_color(rgb(p.red)))
                                    .child(cut().flex_1().child(name.clone()))
                                    .child(badge(p, short(id).to_owned()))
                                    .tooltip(tip(format!("{name}\n{id}"), p))
                            })
                        })
                        .collect()
                });
                body = body.child(
                    col()
                        .flex_shrink_0()
                        .h(px(if show_results {
                            (count.min(4) * branch_report::HEIGHT) as f32
                        } else {
                            (count.min(6) * 27) as f32
                        }))
                        .child(scroll_list(
                            "delete-branches-rail",
                            list,
                            &flow.files,
                            p,
                            cx,
                        )),
                );
            }
            if !plan.affected().is_empty() {
                let count = plan.affected().len();
                body = body.child(
                    div()
                        .text_color(rgb(p.dim))
                        .child(format!("受影响的路径  ·  {count}")),
                );
                let plan = plan.clone();
                let list = uniform_list("paths", count, move |range, _, _| {
                    range
                        .filter_map(|i| {
                            plan.affected().get(i).map(|file| {
                                let text = file.display().to_string();
                                cut()
                                    .id(("affected", i))
                                    .h(px(26.))
                                    .child(text.clone())
                                    .tooltip(tip(text, p))
                            })
                        })
                        .collect()
                });
                body = body.child(
                    col()
                        .flex_shrink_0()
                        .h(px((count.min(6) * 26) as f32))
                        .child(scroll_list("affected-rail", list, &flow.files, p, cx)),
                );
            }
            if !plan.empty() {
                body =
                    body.child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(
                        "确认前会重新检查目标及工作区。Git 可能运行项目配置的钩子或过滤器。",
                    ));
            }
        } else if flow.pending {
            body = body.child(
                div()
                    .p_4()
                    .text_color(rgb(p.accent))
                    .child("正在核对工作区、引用和操作范围…"),
            );
        } else {
            if matches!(flow.intent, Intent::Add { .. }) {
                body = body.child(self.source_choice(flow, p, cx));
            }
            if matches!(flow.intent, Intent::CreateStash { .. }) {
                body = body.child(self.stash_choice(flow, p, cx));
            }
            if let Intent::Checkout(CheckoutAction::Track { switch, .. }) = flow.intent {
                let mut options = row().gap_2();
                for (id, label, next) in [
                    ("checkout-create", "仅创建", false),
                    ("checkout-switch", "创建并切换", true),
                ] {
                    options = options.child(btn(id, p, switch == next).child(label).on_click(
                        cx.listener(move |s, _, w, cx| {
                            if let Some(f) = s.plan.as_mut()
                                && !f.pending
                                && f.preview.is_none()
                                && let Intent::Checkout(CheckoutAction::Track { switch, .. }) =
                                    &mut f.intent
                            {
                                *switch = next;
                                f.error.clear();
                                f.fields[0].focus_handle(cx).focus(w, cx);
                                cx.notify()
                            }
                        }),
                    ));
                }
                body = body.child(options);
            }
            if let Some(message) = flow.intent.description() {
                body = body.child(div().text_color(rgb(p.dim)).child(message));
            }
            if let Intent::Description {
                before: Some(_), ..
            } = flow.intent
            {
                body = body.child(
                    row().child(
                        btn("description-clear", p, false)
                            .child(glyph(Glyph::Close))
                            .child("清空说明")
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(f) = s.plan.as_mut()
                                    && !f.pending
                                    && f.preview.is_none()
                                    && !f.fields[0].read(cx).is_composing()
                                {
                                    f.fields[0].update(cx, |e, cx| e.reset(w, cx));
                                    f.fields[0].focus_handle(cx).focus(w, cx);
                                    f.error.clear();
                                    cx.notify()
                                }
                            })),
                    ),
                );
            }
            for (i, name) in flow.intent.prompts().into_iter().enumerate() {
                let path = i == 0
                    && matches!(
                        flow.intent,
                        Intent::Add { .. } | Intent::Move(_) | Intent::Repair
                    );
                let branch = i == 1
                    && matches!(
                        flow.intent,
                        Intent::Add {
                            source: Start::Local | Start::Track | Start::Remote | Start::Tag,
                            ..
                        }
                    );
                body = body.child(
                    col()
                        .flex_shrink_0()
                        .gap_1()
                        .child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(name))
                        .child(
                            row()
                                .gap_2()
                                .child(crate::probe::instrument(
                                    input_field(&flow.fields[i], p).id(("plan-field", i)),
                                    &("plan-field", i).into(),
                                ))
                                .when(i == 0 && matches!(flow.intent, Intent::Add { .. }), |d| {
                                    d.child(
                                        btn("suggest-tree-path", p, false)
                                            .child("建议路径")
                                            .on_click(cx.listener(|s, _, w, cx| {
                                                s.suggest_tree_path(w, cx)
                                            })),
                                    )
                                })
                                .when(path, |d| {
                                    d.child(
                                        btn("pick-path", p, true)
                                            .child(glyph(Glyph::Folder))
                                            .child("浏览…")
                                            .on_click(
                                                cx.listener(|s, _, w, cx| s.select_path(w, cx)),
                                            ),
                                    )
                                })
                                .when(flow.intent.new_tree_branch_field() == Some(i), |d| {
                                    d.child(
                                        btn("tree-branch-from-folder", p, false)
                                            .child("取目录名")
                                            .tooltip(tip("用目标文件夹名称填写新分支，预览时核对分支是否可用", p))
                                            .on_click(cx.listener(|s, _, w, cx| {
                                                s.branch_from_folder(w, cx)
                                            })),
                                    )
                                })
                                .when(branch, |d| {
                                    d.child(
                                        btn("show-branches", p, true)
                                            .child(
                                                if matches!(
                                                    flow.intent,
                                                    Intent::Add {
                                                        source: Start::Tag,
                                                        ..
                                                    }
                                                ) {
                                                    "选择标签"
                                                } else {
                                                    "选择分支"
                                                },
                                            )
                                            .on_click(cx.listener(|s, _, _, cx| {
                                                if let Some(f) = s.plan.as_mut() {
                                                    f.choices = !f.choices;
                                                    cx.notify()
                                                }
                                            })),
                                    )
                                }),
                        ),
                );
                if i == 0 && matches!(flow.intent, Intent::Add { .. }) {
                    body = body.child(flow.destination_hint(p, cx));
                }
                if branch && flow.choices {
                    body = body.child(self.branch_options(flow, p, cx));
                }
            }
        }
        if !flow.error.is_empty() {
            body = body.child(
                div()
                    .id("plan-error")
                    .max_h(px(134.))
                    .overflow_y_scroll()
                    .text_color(rgb(p.red))
                    .p_2()
                    .bg(rgb(p.del))
                    .rounded_md()
                    .child(flow.error.clone()),
            );
        }
        let mut commands = row().gap_2().justify_end().flex_shrink_0();
        if !busy
            && !flow.error.is_empty()
            && matches!(flow.intent, Intent::Sequence(_) | Intent::Stash(_))
        {
            commands = commands.child(
                btn("inspect-operation", p, true)
                    .child("检查当前操作与冲突")
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.plan = None;
                        s.open_hub(hub::Page::State, w, cx)
                    })),
            );
        }
        if busy {
            commands = commands.child("Git 正在执行，请等待操作完成…");
        } else {
            let review = matches!(flow.intent, Intent::ReviewStashDrop(_));
            let cancel = if review {
                "保留储藏   Esc"
            } else {
                "取消   Esc"
            };
            commands = commands.child(
                btn("plan-cancel", p, false)
                    .id(("plan-cancel", dialog))
                    .child(cancel)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.actions.busy || s.plan.as_ref().is_none_or(|f| f.dialog != dialog) {
                            return;
                        }
                        s.plan = None;
                        s.focus.focus(w, cx);
                        cx.notify()
                    })),
            );
            if !flow.pending {
                if let Intent::CheckoutAdvance(name) = &flow.intent
                    && (flow.preview.is_none() || flow.error.is_empty())
                {
                    let branch = name.clone();
                    commands = commands.child(
                        btn("checkout-ordinary", p, false)
                            .child("改用普通切换")
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.offer_switch(&branch, w, cx)),
                            ),
                    );
                }
                if let Some(plan) = &flow.preview {
                    if let Plan::Checkout(checkout) = plan.as_ref()
                        && let CheckoutAction::Local(name) = checkout.action()
                        && let Some(upstream) = checkout.tracked()
                        && flow.repo.branch.is_some()
                        && flow.error.is_empty()
                        && self.tabs.get(self.active).is_some_and(|tab| {
                            tab.refs.iter().any(|r| {
                                r.kind == RefKind::Remote
                                    && r.full_name == upstream
                                    && r.id != checkout.target()
                            })
                        })
                    {
                        let name = name.clone();
                        commands = commands.child(
                            btn("checkout-advance", p, true)
                                .child(glyph(Glyph::Forward))
                                .child("预览切换并快进")
                                .tooltip(tip(
                                    format!("使用本机已有的 {upstream}，不抓取或自动储藏"),
                                    p,
                                ))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.start_plan(Intent::CheckoutAdvance(name.clone()), w, cx)
                                })),
                        );
                    }
                    if !flow.intent.prompts().is_empty() {
                        commands =
                            commands.child(btn("plan-back", p, false).child("返回编辑").on_click(
                                cx.listener(move |s, _, w, cx| {
                                    if !s.actions.busy
                                        && let Some(f) = &mut s.plan
                                        && !f.pending
                                        && f.generation == shown
                                    {
                                        f.preview = None;
                                        f.error.clear();
                                        f.fields[0].focus_handle(cx).focus(w, cx);
                                        cx.notify()
                                    }
                                }),
                            ));
                    }
                    if report.is_some() {
                        commands = commands.child(
                            btn("delete-results-reselect", p, false)
                                .child("重新选择分支")
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.plan = None;
                                    s.open_hub(hub::Page::Branches, w, cx);
                                })),
                        );
                    }
                    if !flow.error.is_empty() && report.is_none_or(|r| r.can_preview_again()) {
                        commands =
                            commands.child(primary("plan-retry", p).child("重新预览").on_click(
                                cx.listener(move |s, _, w, cx| s.preview_plan(shown, w, cx)),
                            ));
                    } else if flow.error.is_empty() && !plan.empty() && reset::ready(flow, plan, cx)
                    {
                        commands = commands.child(
                            primary("plan-confirm", p)
                                .id(("plan-confirm", shown))
                                .when(destructive, |d| {
                                    d.bg(rgb(0xc43e4d)).hover(|d| d.bg(rgb(0xab3340)))
                                })
                                .child(if keep_changes {
                                    "保留改动并切换".to_owned()
                                } else {
                                    format!("确认{}", flow.title())
                                })
                                .on_click(
                                    cx.listener(move |s, _, _, cx| s.execute_plan(shown, cx)),
                                ),
                        );
                    }
                } else {
                    commands = commands.child(
                        primary("plan-preview", p)
                            .child(if review {
                                "预览删除"
                            } else {
                                "预览操作"
                            })
                            .child(glyph(Glyph::Forward))
                            .on_click(cx.listener(move |s, _, w, cx| s.preview_plan(shown, w, cx))),
                    );
                }
            }
        }
        Some(overlay(body.child(commands)))
    }
}
