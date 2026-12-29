use super::*;

fn button(
    id: impl Into<ElementId>,
    label: &'static str,
    symbol: Glyph,
    p: Colors,
) -> Stateful<Div> {
    btn(id, p, false)
        .px_1()
        .w(px(27.))
        .justify_center()
        .child(glyph(symbol))
        .aria_label(label)
        .tooltip(tip(label, p))
}
fn heading(title: &'static str, p: Colors) -> Div {
    row()
        .h(px(32.))
        .px_2()
        .gap_1()
        .flex_shrink_0()
        .text_size(p.font(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(p.dim))
        .child(title)
        .child(div().flex_1())
}
fn search_entry(input: &Entity<TextInput>, p: Colors) -> Stateful<Div> {
    probe::instrument(row().id("catalog-search"), &"catalog-search".into())
        .flex_1()
        .min_w_0()
        .pl_2()
        .gap_1()
        .rounded(px(6.))
        .bg(rgb(p.bg))
        .border_1()
        .border_color(rgb(p.line))
        .in_focus(move |s| s.border_color(rgb(p.accent)))
        .child(glyph(Glyph::Search).text_color(rgb(p.dim)))
        .child(input.clone())
}
impl Shell {
    fn dashboard_sidebar(&self, p: Colors, cx: &Context<Self>) -> Div {
        let book = &self.settings.library;
        let space = book.active();
        let mut upper = col()
            .id("dashboard-side")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.dashboard.sidebar)
            .px_2()
            .pt_2()
            .gap_1()
            .child(
                heading("工作空间", p)
                    .child(
                        button(
                            "workspace-manage",
                            "管理工作空间   Ctrl+Alt+P",
                            Glyph::Settings,
                            p,
                        )
                        // Capture the real prior focus when opening the manager.
                        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                        .on_click(cx.listener(|s, _, w, cx| s.manage_workspaces(w, cx))),
                    )
                    .child(
                        button("workspace-add", "新建工作空间   Ctrl+N", Glyph::Add, p)
                            .on_click(cx.listener(|s, _, w, cx| s.new_space(w, cx))),
                    ),
            );
        for (i, ws) in book.spaces.iter().enumerate() {
            let current = i == book.current;
            upper = upper.child(
                btn(("workspace", i), p, current)
                    // Otherwise the focusable shell takes focus before on_click.
                    // Successful switches move focus in restore_space.
                    .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                    .h(px(34.))
                    .w_full()
                    .child(workspace_icon(i, ws.color))
                    .child(cut().flex_1().child(ws.name.clone()))
                    .child(
                        div()
                            .text_size(p.font(12.))
                            .text_color(rgb(p.dim))
                            .child(ws.repos.len().to_string()),
                    )
                    .when_some(
                        resume::target(ws, current || ws.start_empty),
                        |row, path| {
                            row.child(
                                btn(("workspace-resume", i), p, false)
                                    .px_1()
                                    .w(px(27.))
                                    .justify_center()
                                    .child(glyph(Glyph::Forward))
                                    .aria_label("继续上次选定的标签")
                                    .tooltip(tip(
                                        format!("继续上次选定的标签\n{}", path.display()),
                                        p,
                                    ))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        cx.stop_propagation();
                                        s.enter_space(i, Destination::LastTab, w, cx);
                                    })),
                            )
                        },
                    )
                    .on_click(cx.listener(move |s, _, w, cx| s.activate_space(i, w, cx))),
            );
        }
        upper = upper.child(
            heading("筛选", p)
                .mt_2()
                .border_t_1()
                .border_color(rgb(p.line)),
        );
        for (idx, (mode, title, sym)) in [
            (Filter::All, "所有仓库", Glyph::Layers),
            (Filter::Pinned, "已收藏", Glyph::Star),
            (Filter::Open, "打开的标签", Glyph::Repo),
            (Filter::Dirty, "本地修改", Glyph::Changes),
            (Filter::Remote, "需同步", Glyph::Refresh),
            (Filter::Conflict, "冲突", Glyph::Warning),
            (Filter::Unavailable, "不可用", Glyph::Clock),
        ]
        .into_iter()
        .enumerate()
        {
            upper = upper.child(
                btn(("view", idx), p, self.dashboard.filter == mode)
                    .h(px(31.))
                    .child(glyph(sym))
                    .child(title)
                    .when_some(self.dashboard.checks.total(&mode), |b, n| {
                        b.child(div().flex_1()).child(
                            div()
                                .text_color(rgb(p.dim))
                                .text_size(p.font(12.))
                                .child(n.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.dashboard.filter = mode.clone();
                        if matches!(
                            mode,
                            Filter::Dirty | Filter::Conflict | Filter::Remote | Filter::Unavailable
                        ) {
                            s.check_all();
                        }
                        s.dashboard.selected_group = None;
                        s.dashboard.scroll_to_start();
                        cx.notify();
                    })),
            );
        }
        upper = upper.child(
            heading("仓库分组", p)
                .mt_2()
                .border_t_1()
                .border_color(rgb(p.line))
                .child(button("group-add", "新建分组", Glyph::Add, p).on_click(
                    cx.listener(|s, _, w, cx| s.prompt(Form::Group(String::new()), w, cx)),
                )),
        );
        let groups = self.display_groups();
        if groups.len() > 10 {
            let list = uniform_list(
                "group-outline",
                groups.len(),
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let groups = s.display_groups();
                    range
                        .filter_map(|i| {
                            groups
                                .get(i)
                                .and_then(|item| s.dashboard_group(*item, p, cx))
                        })
                        .collect::<Vec<_>>()
                }),
            );
            upper = upper.child(div().flex().h(px(320.)).flex_shrink_0().child(scroll_list(
                "group-rail",
                list,
                &self.dashboard.group_scroll,
                p,
                cx,
            )));
        } else {
            for &group in groups {
                if let Some(node) = self.dashboard_group(group, p, cx) {
                    upper = upper.child(node);
                }
            }
        }
        if space.groups.is_empty() {
            upper = upper.child(
                cut()
                    .px_2()
                    .text_size(p.font(12.))
                    .text_color(rgb(p.dim))
                    .child("尚未创建分组"),
            );
        }
        col()
            .w(px(222.))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .border_r_1()
            .border_color(rgb(p.line))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(upper)
                    .child(crate::scroll::rail(
                        "space-scroll",
                        &self.dashboard.sidebar,
                        p,
                        cx,
                    )),
            )
            .child(
                row()
                    .gap_1()
                    .p_2()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .when(!self.transient, |d| {
                        d.child(
                            button("workspace-import", "导入工作空间", Glyph::Fetch, p)
                                .on_click(cx.listener(|s, _, w, cx| s.exchange(false, w, cx))),
                        )
                    })
                    .child(
                        button("workspace-export", "导出工作空间", Glyph::Push, p)
                            .on_click(cx.listener(|s, _, w, cx| s.exchange(true, w, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        btn("demo", p, false)
                            .child(glyph(Glyph::History))
                            .child("演示")
                            .on_click(cx.listener(|s, _, _, cx| {
                                let i = s.insert("demo".into(), true);
                                s.switch(i);
                                cx.notify()
                            })),
                    ),
            )
    }
    fn dashboard_row(
        &self,
        item: &Item,
        index: usize,
        visible: usize,
        p: Colors,
        wide: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let d = &self.dashboard;
        let path = item.path.clone();
        let result = d.result(&path);
        let summary = result.map(|row| &row.summary);
        let err = d.states.get(&path).and_then(|rs| rs.as_ref().err());
        let busy = d.checks.busy(&path);
        let branch = if let Some(sum) = summary {
            sum.branch.clone().unwrap_or_else(|| {
                sum.head
                    .as_deref()
                    .map(|head| format!("{} · 分离", short(head)))
                    .unwrap_or_else(|| "未提交".into())
            })
        } else {
            String::from("—")
        };
        let (state, color) = if busy {
            ("刷新中".to_owned(), p.dim)
        } else if err.is_some() {
            ("不可用".into(), p.red)
        } else if result.is_some_and(|r| r.repo.bare) {
            ("裸仓库".into(), p.dim)
        } else if let Some(summary) = summary {
            if summary.conflicts > 0 {
                (format!("{} 个冲突", summary.conflicts), p.red)
            } else if summary.dirty {
                (
                    "有修改".into(),
                    if self.settings.light {
                        0xa46103
                    } else {
                        0xf4ba62
                    },
                )
            } else {
                ("干净".into(), p.green)
            }
        } else {
            ("未检查".into(), p.dim)
        };
        let ahead = summary
            .filter(|r| r.upstream.is_some())
            .map_or_else(|| "—".into(), |s| format!("↑ {}  ↓ {}", s.ahead, s.behind));
        let open = self.workspace_index().tab(&path).is_some();
        let title = if item.group.is_empty() {
            item.title()
        } else {
            format!("{}   /   {}", item.group, item.title())
        };
        let drag = super::groups::DragRepo::new(path.clone(), item.title(), p);
        let site = super::registration::Target::new(self, &item.group, Some(&path));
        let primary = path.clone();
        let collect = path.clone();
        let refresh = path.clone();
        let picking = d.picks.enabled;
        let checked = d.picks.contains(&path);
        let edit = path.clone();
        let remove = path.clone();
        let pin = path.clone();
        let secondary = err
            .map(|s| s.lines().next().unwrap_or(s).to_owned())
            .unwrap_or_else(|| path.display().to_string());
        let mut line = probe::instrument(row().id(("library", index)), &("library", index).into())
            .h(px(62.))
            .w_full()
            .px_3()
            .gap_2()
            .cursor_pointer()
            .border_b_1()
            .border_color(rgb(p.line))
            .when(
                checked || (d.selected == visible && !d.query.is_empty() && !picking),
                |r| r.bg(rgb(p.sel)),
            )
            .hover(move |s| s.bg(rgb(p.hover)))
            .when(picking, |r| {
                r.child(
                    div()
                        .w(px(24.))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .items_center()
                        .child(
                            div()
                                .size(px(17.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .border_1()
                                .rounded(px(4.))
                                .border_color(rgb(if checked { p.primary } else { p.dim }))
                                .when(checked, |d| {
                                    d.bg(rgb(p.primary))
                                        .child(draw(Glyph::Check, 13.).text_color(rgb(0xffffff)))
                                }),
                        ),
                )
            })
            .when(!picking, |r| {
                r.child(
                    btn(("pin", index), p, false)
                        .px_1()
                        .child(glyph(Glyph::Star))
                        .text_color(rgb(if item.pinned {
                            catalog::groups::color(item.bookmark)
                        } else {
                            p.dim
                        }))
                        .tooltip(tip(
                            if item.pinned {
                                "取消收藏"
                            } else {
                                "收藏仓库"
                            },
                            p,
                        ))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            let item = s.settings.library.active_mut().ensure(&pin);
                            item.pinned = !item.pinned;
                            s.save();
                            cx.notify()
                        })),
                )
            })
            .child(
                col()
                    .flex_1()
                    .gap_1()
                    .child(
                        row()
                            .gap_2()
                            .child(cut().font_weight(FontWeight::SEMIBOLD).child(title))
                            .when(open, |d| d.child(badge(p, "已打开"))),
                    )
                    .child(
                        cut()
                            .text_color(rgb(if err.is_some() { p.red } else { p.dim }))
                            .text_size(p.font(12.))
                            .child(secondary),
                    ),
            )
            .child(
                row()
                    .w(px(if wide { 183. } else { 115. }))
                    .gap_1()
                    .text_color(rgb(p.dim))
                    .child(glyph(Glyph::Branch))
                    .child(cut().child(branch)),
            );
        if wide {
            let count = result.map_or_else(|| "—".to_string(), |r| r.trees.len().to_string());
            line = line
                .child(cut().w(px(89.)).text_color(rgb(p.dim)).child(ahead))
                .child(
                    btn(("collect-linked", index), p, false)
                        .w(px(65.))
                        .px_1()
                        .gap_1()
                        .text_color(rgb(if result.is_some_and(|r| r.trees.len() > 1) {
                            p.accent
                        } else {
                            p.dim
                        }))
                        .child(glyph(Glyph::Worktree))
                        .child(count)
                        .tooltip(tip("查找并选择此仓库的其他工作树", p))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.linked_prompt(vec![collect.clone()], w, cx)
                        })),
                );
        }
        line = line.child(self.catalog_tools(index, visible, p, cx));
        line.child(
            btn(("refresh-item", index), p, false)
                .w(px(93.))
                .px_1()
                .gap_1()
                .text_color(rgb(color))
                .child(div().rounded_full().size(px(7.)).bg(rgb(color)))
                .child(cut().flex_1().child(state))
                .child(draw(Glyph::Refresh, 13.))
                .aria_label("只刷新此仓库")
                .tooltip(tip("只刷新此仓库的状态", p))
                .on_click(cx.listener(move |s, _, _, cx| {
                    cx.stop_propagation();
                    s.refresh_selected(vec![refresh.clone()], cx)
                })),
        )
        .child(
            button(("edit-item", index), "设置名称和分组", Glyph::Edit, p).on_click(cx.listener(
                move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.organize(edit.clone(), w, cx)
                },
            )),
        )
        .child(
            button(("forget", index), "从工作空间移除", Glyph::Close, p).on_click(cx.listener(
                move |s, _, w, cx| {
                    cx.stop_propagation();
                    s.prompt(Form::Forget(remove.clone()), w, cx)
                },
            )),
        )
        .tooltip(tip(
            err.cloned().unwrap_or_else(|| path.display().to_string()),
            p,
        ))
        .drag_over::<ExternalPaths>(move |d, _, _, _| {
            d.bg(rgb(p.sel)).border_1().border_color(rgb(p.accent))
        })
        .on_drop(cx.listener(move |s, items: &ExternalPaths, w, cx| {
            cx.stop_propagation();
            s.register_drop(&site, items.paths(), w, cx);
        }))
        .on_drag(drag, |v: &super::groups::DragRepo, _, _, cx| {
            cx.new(|_| v.clone())
        })
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |s, _, w, cx| s.linked_prompt(vec![path.clone()], w, cx)),
        )
        .on_click(cx.listener(move |s, _, w, cx| {
            let m = w.modifiers();
            if s.dashboard.picks.enabled || m.control || m.shift {
                s.pick_repo(&primary, m.shift, w, cx)
            } else {
                s.open(primary.clone());
                s.focus.focus(w, cx);
                cx.notify()
            }
        }))
    }
    pub(crate) fn home(&self, p: Colors, wide: bool, cx: &Context<Self>) -> AnyElement {
        let space = self.settings.library.active();
        let d = &self.dashboard;
        let items = self.visible_items();
        let count = items.len();
        let heading = if let Some(g) = &d.selected_group {
            g.clone()
        } else {
            space.name.clone()
        };
        let mut top = row()
            .px_4()
            .py_3()
            .gap_2()
            .flex_shrink_0()
            .child(
                cut()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(heading),
            )
            .child(badge(p, format!("{count} 个仓库")))
            .when(!self.demo_only, |d| {
                d.child(self.catalog_home_terminal(p, cx))
            });
        if let Some(g) = &d.selected_group {
            let old = g.clone();
            let remove = g.clone();
            top = top
                .child(
                    button("group-child", "新建子组", Glyph::Add, p)
                        .on_click(cx.listener(|s, _, w, cx| s.subgroup(w, cx))),
                )
                .child(
                    button("rename-group", "重命名分组", Glyph::Edit, p).on_click(
                        cx.listener(move |s, _, w, cx| s.prompt(Form::Group(old.clone()), w, cx)),
                    ),
                )
                .child(
                    button("dissolve", "解散分组", Glyph::Trash, p).on_click(cx.listener(
                        move |s, _, w, cx| s.prompt(Form::RemoveGroup(remove.clone()), w, cx),
                    )),
                );
        } else {
            top = top
                .child(
                    button("rename-workspace", "重命名工作空间", Glyph::Edit, p)
                        .on_click(cx.listener(|s, _, w, cx| s.prompt(Form::Rename, w, cx))),
                )
                .child(
                    button("duplicate-workspace", "复制当前工作空间", Glyph::Copy, p)
                        .on_click(cx.listener(|s, _, w, cx| s.prompt(Form::Create(true), w, cx))),
                )
                .when(self.settings.library.spaces.len() > 1, |d| {
                    d.child(
                        button("delete-workspace", "移除当前工作空间", Glyph::Trash, p).on_click(
                            cx.listener(|s, _, w, cx| s.prompt(Form::RemoveSpace, w, cx)),
                        ),
                    )
                });
        }
        if !space.repos.is_empty() {
            top = top
                .child(div().flex_1())
                .child(
                    btn("catalog-select", p, d.picks.enabled)
                        .child(glyph(Glyph::Check))
                        .child("多选")
                        .tooltip(tip("Ctrl+单击切换 · Shift+单击选择范围 · Ctrl+A 全选", p))
                        .on_click(cx.listener(|s, _, w, cx| {
                            let picks = &mut s.dashboard.picks;
                            if picks.enabled {
                                picks.clear()
                            } else {
                                picks.enabled = true
                            }
                            s.focus.focus(w, cx);
                            cx.notify()
                        })),
                )
                .child(
                    btn("scan", p, false)
                        .child(glyph(Glyph::Search))
                        .child("扫描目录")
                        .on_click(cx.listener(|s, _, w, cx| s.scan_dialog(w, cx))),
                )
                .child(
                    primary("open-home", p)
                        .child(glyph(Glyph::Add))
                        .child("打开仓库")
                        .on_click(cx.listener(|s, _, _, cx| s.pick(cx))),
                );
        }
        let mut content = col().flex_1().overflow_hidden().child(top);
        if !space.repos.is_empty() {
            let done = d.states.len().min(space.repos.len());
            let missing = space.repos.len() - done;
            let waiting = d.checks.paused;
            let running = d.checks.active();
            let count_id = if d.checks.targeting() {
                "summary-targeted"
            } else if waiting {
                "summary-halted"
            } else if missing == 0 {
                "summary-complete"
            } else {
                "summary-incomplete"
            };
            let state_label = if d.checks.targeting() {
                if waiting {
                    "定向刷新 · 其余暂停"
                } else {
                    "定向刷新"
                }
            } else if waiting {
                "暂停"
            } else if running {
                "检查中"
            } else if missing == 0 {
                "已检查"
            } else {
                "按需"
            };
            content = content.child(
                row()
                    .px_4()
                    .gap_3()
                    .pb_3()
                    .flex_shrink_0()
                    .child(search_entry(&d.input, p))
                    .child(
                        probe::instrument(div().id(count_id),&count_id.into())
                            .text_size(p.font(12.))
                            .text_color(rgb(p.dim))
                            .child(format!("{state_label} {done} / {}", space.repos.len()))
                            .tooltip(tip(format!("当前工作空间 · 包括 {} 个不可用仓库，还有 {missing} 个未检查。分支搜索与状态筛选只统计已完成的检查。",d.checks.failed),p)),
                    )
                    .when(missing>0,|r|r.child(btn(if running{"pause-checks"}else{"resume-checks"},p,waiting)
                       .px_1()
                       .child(if waiting{"继续"}else if running{"暂停"}else{"检查其余"})
                       .tooltip(tip(if running{"取消未完成的查询，保留已检查结果"}else{"从未检查的仓库继续，优先可见项"},p))
                       .on_click(cx.listener(|s,_,_,cx|s.pause_checks(cx)))))
                    .when(d.checks.failed>0,|r|r.child(button("retry-checks","仅重新检查不可用的仓库",Glyph::Restore,p)
                       .on_click(cx.listener(|s,_,_,cx|s.retry_checks(cx)))))
                    .child(
                        button("reload-catalog", "刷新仓库摘要   F5", Glyph::Refresh, p).on_click(
                            cx.listener(|s, _, _, cx| {
                                s.dashboard_refresh();
                                cx.notify()
                            }),
                        ),
                    )
                    .child(
                        btn("sort", p, false)
                            .child(glyph(Glyph::Filter))
                            .child(d.sort.label())
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.dashboard.sort = s.dashboard.sort.next();
                                s.dashboard.scroll_to_start();
                                cx.notify()
                            })),
                    ),
            );
        }
        if d.picks.enabled && !space.repos.is_empty() {
            content = content.child(self.selection_bar(&items, &space.repos, p, cx))
        }
        if count == 0 {
            let mut vacant = col()
                .id("no-repos")
                .overflow_y_scroll()
                .flex_1()
                .items_center()
                .pt_8()
                .px_5()
                .gap_4();
            if space.repos.is_empty() {
                vacant = vacant.child(self.welcome(p, cx));
            } else {
                let incomplete = d.states.len() < space.repos.len()
                    && (!d.query.is_empty()
                        || matches!(
                            d.filter,
                            Filter::Dirty | Filter::Conflict | Filter::Remote | Filter::Unavailable
                        ));
                let label = if !incomplete {
                    "没有匹配的仓库"
                } else if d.checks.paused {
                    "检查已暂停，按 F5 检查全部仓库"
                } else if d.checks.active() {
                    "正在检查，暂时没有匹配的仓库"
                } else {
                    "尚未检查全部仓库，可点击“检查其余”继续查找分支"
                };
                vacant = vacant.child(label).child(
                    btn("clear-catalog", p, true)
                        .child("清除筛选")
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.dashboard.filter = Filter::All;
                            s.dashboard.selected_group = None;
                            s.dashboard.scroll_to_start();
                            s.dashboard.input.update(cx, |e, cx| e.reset(w, cx));
                            cx.notify();
                        })),
                );
            }
            content = content.child(vacant);
        } else {
            let header = bar(p)
                .pl(px(49.))
                .pr(px(22.))
                .gap_2()
                .text_size(p.font(12.))
                .text_color(rgb(p.dim))
                .child(cut().flex_1().child("仓库 / 位置"))
                .child(div().w(px(if wide { 183. } else { 115. })).child("分支"))
                .when(wide, |d| {
                    d.child(div().w(px(89.)).child("领先 / 落后"))
                        .child(div().w(px(65.)).child("工作树"))
                })
                .child(div().w(px(93.)).child("工作区"))
                .child(div().w(px(128.)));
            let list = uniform_list(
                "workspace-list",
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    if let Some(window) = items.get(range.clone()) {
                        s.dashboard.checks.prioritize(window);
                        s.pump_dashboard();
                    }
                    range
                        .filter_map(|i| {
                            let idx = *items.get(i)?;
                            let item = s.settings.library.active().repos.get(idx)?.clone();
                            Some(s.dashboard_row(&item, idx, i, p, wide, cx))
                        })
                        .collect()
                }),
            );
            content =
                content
                    .child(header)
                    .child(scroll_list("library-rail", list, &d.scroll, p, cx));
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.dashboard_sidebar(p, cx))
            .child(content)
            .into_any_element()
    }
    pub(crate) fn workspace_prompt(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let prompt = self.dashboard.prompt.as_ref()?;
        let form = &prompt.form;
        let ticket = prompt.request.generation;
        let register = matches!(form, Form::Register(_));
        let relocate = matches!(form, Form::Relocate(_));
        let approval = prompt.approval.clone();
        let mut body = col()
            .id(("catalog-prompt", ticket))
            .w(px(if relocate {
                700.
            } else if register || matches!(form, Form::Scan | Form::Related) {
                650.
            } else {
                480.
            }))
            .when(relocate, |d| d.max_w(relative(0.94)))
            .max_h(relative(0.93))
            .overflow_y_scroll()
            .p_5()
            .gap_3()
            .bg(rgb(p.panel))
            .rounded_lg()
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::Layers).text_color(rgb(p.accent)))
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(form.caption()),
                    ),
            );
        let description = match form {
            Form::Create(false) => "新空间使用独立的仓库列表、收藏分组和标签顺序。".to_owned(),
            Form::Create(true) => {
                "复制名称、路径、分组和标签设置。磁盘上的工作目录保持原样。".to_owned()
            }
            Form::RemoveSpace => format!(
                "移除「{}」中的分组、收藏和会话。磁盘上所有仓库保持原样。",
                self.settings.library.active().name
            ),
            Form::Group(_) => "子组按「父组 / 子组」填写。重命名会同时更新子组。".into(),
            Form::RemoveGroup(g) => format!(
                "将「{g}」内的仓库和子组提升一级，根组下的仓库变成未分组。磁盘文件保持原样。"
            ),
            Form::Organize(path) => path.display().to_string(),
            Form::Relocate(old) => format!(
                "原位置  {}\n只更新本机目录清单。不会移动文件、修改引用或修复 Git 登记。",
                old.display()
            ),
            Form::GroupSelection(paths) => format!(
                "将所选的 {} 个仓库移入指定分组。留空可取消分组。目录和别名保持原样。",
                paths.len()
            ),
            Form::Related => {
                "只列出此空间尚未收录的有效工作树。勾选后加入当前空间，保留磁盘内容及原有标签。"
                    .into()
            }
            Form::Forget(path) => format!(
                "关闭此标签并移除它在当前空间中的收藏记录。磁盘上的仓库保持原样。\n{}",
                path.display()
            ),
            Form::Register(group) => {
                let group = if group.is_empty() {
                    "未分组"
                } else {
                    group.as_str()
                };
                format!(
                    "目标 · {} / {group}\n逐行核对所属仓库，不扫描子目录。跳过已登记项，不打开标签。",
                    self.settings.library.active().name
                )
            }
            Form::Scan => {
                "只在选定目录下查找 Git 仓库。最多 8 层，跳过链接、联接点和常见构建目录。".into()
            }
            _ => String::new(),
        };
        if !description.is_empty() {
            body = body.child(div().text_color(rgb(p.dim)).child(description));
        }
        if !form.title().is_empty() && !prompt.finished && prompt.progress.is_none() {
            if relocate {
                body = body.child(self.relink_scope(prompt, p, cx));
            }
            body = body.child(
                row()
                    .gap_2()
                    .child(if register {
                        let field = crate::probe::instrument(
                            input_field(&prompt.primary, p).id("register-paths"),
                            &"register-paths".into(),
                        );
                        crate::probe::register_lines(
                            field,
                            prompt.primary.read(cx).content.as_ref(),
                        )
                        .into_any_element()
                    } else if relocate {
                        probe::instrument(
                            input_field(&prompt.primary, p).id("relink-path"),
                            &"relink-path".into(),
                        )
                        .into_any_element()
                    } else {
                        input_field(&prompt.primary, p).into_any_element()
                    })
                    .when(matches!(form, Form::Scan | Form::Relocate(_)), |d| {
                        d.child(
                            btn("pick-scan", p, true)
                                .child("浏览…")
                                .on_click(cx.listener(|s, _, w, cx| s.choose_folder(w, cx))),
                        )
                    }),
            );
        }
        if let Form::Organize(path) = form {
            let old = path.clone();
            body = body.child(self.bookmark_controls(prompt, p, cx)).child(
                btn("relink-entry", p, false)
                    .child(glyph(Glyph::Folder))
                    .child("更改已保存的仓库路径…")
                    .tooltip(tip("进入路径预览，未保存的名称和分组不会写入", p))
                    .on_click(cx.listener(move |s, _, w, cx| s.begin_relink(old.clone(), w, cx))),
            );
        }
        if relocate {
            if prompt.progress.is_some() {
                body = body.child("正在核对仓库与目录身份…")
            } else if let Some(summary) = self.relink_summary(prompt, p, cx) {
                body = body.child(summary);
            }
        }
        if matches!(
            form,
            Form::Organize(_) | Form::Scan | Form::Related | Form::GroupSelection(_)
        ) {
            body = body.child(
                probe::instrument(
                    row().id("catalog-group-field").w_full(),
                    &"catalog-group-field".into(),
                )
                .child(input_field(&prompt.secondary, p)),
            );
            let groups = self.settings.library.active().groups.clone();
            if !groups.is_empty() {
                body = body.child(
                    row()
                        .id("known-groups")
                        .overflow_x_scroll()
                        .gap_1()
                        .flex_shrink_0()
                        .children(groups.into_iter().enumerate().map(|(i, g)| {
                            let target = prompt.secondary.clone();
                            btn(("use-group", i), p, false)
                                .child(g.clone())
                                .on_click(cx.listener(move |_, _, w, cx| {
                                    target.update(cx, |e, cx| e.set_value(g.clone(), w, cx));
                                    target.focus_handle(cx).focus(w, cx)
                                }))
                        })),
                );
            }
        }
        if register || matches!(form, Form::Scan | Form::Related) {
            if let Some((visited, count)) = prompt.progress {
                body = body.child(if register {
                    "正在核对本地目录和 Git 管理目录…".into()
                } else if matches!(form, Form::Related) {
                    format!("正在核对工作树 · 已发现 {count} 项")
                } else {
                    format!("正在扫描 · {visited} 个目录 · 已发现 {count} 项")
                });
            } else if register && !prompt.finished {
                body =
                    body.child(div().text_color(rgb(p.dim)).child(
                        "最多 128 个位置，可粘贴带引号的路径。Enter 换行，Ctrl+Enter 核对。",
                    ));
            } else if !prompt.finished {
                body = body.child(
                    row()
                        .gap_2()
                        .child(
                            btn("nested", p, prompt.nested)
                                .child(if prompt.nested {
                                    "✓ 包含嵌套仓库"
                                } else {
                                    "包含嵌套仓库"
                                })
                                .on_click(cx.listener(|s, _, _, cx| {
                                    if let Some(p) = s.dashboard.prompt.as_mut() {
                                        p.nested = !p.nested;
                                        cx.notify()
                                    }
                                })),
                        )
                        .child(
                            btn("register-by-path", p, false)
                                .child("按路径登记…")
                                .tooltip(tip("只登记指定文件和目录所属的仓库，沿用此处分组", p))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.register_instead_of_scan(ticket, w, cx)
                                })),
                        ),
                );
            } else {
                body = body.child(
                    row()
                        .gap_2()
                        .child(cut().flex_1().child(prompt.note.clone()))
                        .child(
                            btn("scan-all", p, true)
                                .child(format!("全选 / 取消 ({})", prompt.selected.len()))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(p) = s.dashboard.prompt.as_mut().filter(|p| {
                                        p.request.generation == ticket
                                            && p.finished
                                            && p.progress.is_none()
                                    }) {
                                        p.approval = Default::default();
                                        if p.selected.len() == p.roots.len() {
                                            p.selected.clear()
                                        } else {
                                            p.selected = p.roots.iter().cloned().collect()
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                );
                if !prompt.roots.is_empty() {
                    let list = uniform_list(
                        "scan-results",
                        prompt.roots.len(),
                        cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                            let Some(q) = s.dashboard.prompt.as_ref() else {
                                return vec![];
                            };
                            range
                                .filter_map(|i| {
                                    q.roots.get(i).map(|path| {
                                        let selected = q.selected.contains(path);
                                        btn(("check-path", i), p, selected)
                                            .h(px(28.))
                                            .w_full()
                                            .child(if selected { "✓" } else { "○" })
                                            .child(cut().flex_1().child(path.display().to_string()))
                                            .when_some(q.linked.get(i), |d, tree| {
                                                let name =
                                                    tree.branch.clone().unwrap_or_else(|| {
                                                        format!(
                                                            "分离 · {}",
                                                            short(
                                                                tree.head
                                                                    .as_deref()
                                                                    .unwrap_or_default()
                                                            )
                                                        )
                                                    });
                                                d.when(tree.locked.is_some(), |d| {
                                                    d.child(glyph(Glyph::Lock))
                                                })
                                                .child(
                                                    badge(p, name)
                                                        .max_w(px(190.))
                                                        .overflow_hidden(),
                                                )
                                            })
                                            .tooltip(tip(path.display().to_string(), p))
                                            .on_click(cx.listener(move |s, _, _, cx| {
                                                if let Some(q) = s.dashboard.prompt.as_mut()
                                                    && q.request.generation == ticket
                                                    && q.finished
                                                    && q.progress.is_none()
                                                    && let Some(path) = q.roots.get(i)
                                                {
                                                    q.approval = Default::default();
                                                    if !q.selected.remove(path) {
                                                        q.selected.insert(path.clone());
                                                    }
                                                    cx.notify();
                                                }
                                            }))
                                    })
                                })
                                .collect()
                        }),
                    );
                    body = body.child(col().h(px(225.)).flex_shrink_0().child(scroll_list(
                        "scan-rail",
                        list,
                        &prompt.scroll,
                        p,
                        cx,
                    )));
                }
            }
        }
        if !prompt.error.is_empty() {
            body = body.child(div().text_color(rgb(p.red)).child(prompt.error.clone()));
        }
        let label = match form {
            Form::RemoveSpace | Form::Forget(_) => "确认移除",
            Form::RemoveGroup(_) => "解散分组",
            Form::Relocate(_) if prompt.finished => "确认更改位置",
            Form::Relocate(_) => "核对新目录",
            Form::Register(_) if !prompt.finished => "核对路径",
            Form::Register(_) if approval.retry => "重试登记",
            Form::Register(_) => "确认登记",
            Form::Scan if !prompt.finished => "开始扫描",
            Form::Scan | Form::Related => "加入工作空间",
            _ => "保存",
        };
        body = body.child(
            row()
                .justify_end()
                .gap_2()
                .flex_shrink_0()
                .child(
                    btn("library-cancel", p, false)
                        .child("取消")
                        .on_click(cx.listener(|s, _, w, cx| s.dismiss_prompt(w, cx))),
                )
                .when(
                    prompt.progress.is_none()
                        && (!relocate || !prompt.relink.blocked())
                        && (!register || !prompt.finished || !prompt.selected.is_empty())
                        && (!matches!(form, Form::Related)
                            || (prompt.finished && !prompt.selected.is_empty())),
                    |d| {
                        d.child(
                            primary(
                                if register {
                                    if prompt.finished {
                                        "register-confirm"
                                    } else {
                                        "register-preview"
                                    }
                                } else {
                                    "library-save"
                                },
                                p,
                            )
                            .child(label)
                            .when(register && prompt.finished, |btn| approval.observe(btn))
                            .when(relocate, |btn| {
                                let mark = if prompt.finished {
                                    "relink-confirm"
                                } else {
                                    "relink-check"
                                };
                                probe::instrument(btn, &mark.into())
                            })
                            .on_click(cx.listener(
                                move |s, event: &ClickEvent, w, cx| {
                                    if (!relocate || event.click_count() == 1)
                                        && s.dashboard.prompt.as_ref().is_some_and(|p| {
                                            p.request.generation == ticket
                                                && (!register || p.approval.same(&approval))
                                        })
                                    {
                                        s.confirm_prompt(w, cx);
                                    }
                                },
                            )),
                        )
                    },
                ),
        );
        Some(overlay(body))
    }
}
pub fn workspace_icon(i: usize, color: Option<u32>) -> Div {
    let color = catalog::profile::workspace_color(color, i);
    row()
        .size(px(18.))
        .justify_center()
        .rounded(px(5.))
        .bg(rgb(color))
        .child(draw(Glyph::Layers, 14.).text_color(rgb(0xffffff)))
}
