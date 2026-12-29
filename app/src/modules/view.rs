use super::*;
use crate::glyph::{Glyph, glyph};
use revgrove_git::{LfsFileState, LfsLocal, SubmoduleState, SyncStage};
use ui::*;

fn hint(p: Colors, text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(p.dim))
        .child(text.into())
}

fn detail(p: Colors, label: &'static str, value: impl Into<SharedString>) -> Div {
    row()
        .gap_2()
        .child(hint(p, label).w(px(95.)).flex_shrink_0())
        .child(div().flex_1().min_w_0().child(value.into()))
}

fn module_state(state: SubmoduleState) -> &'static str {
    match state {
        SubmoduleState::Normal => "版本一致",
        SubmoduleState::Uninitialized => "未检出",
        SubmoduleState::RevisionChanged => "检出版本不同",
        SubmoduleState::Modified => "有本地改动",
        SubmoduleState::Conflict => "引用冲突",
        SubmoduleState::NotIndexed => "未在索引中",
        SubmoduleState::Occupied => "目录已占用",
        SubmoduleState::Unavailable => "不可用",
        SubmoduleState::Unsafe => "路径需核对",
    }
}

fn file_state(state: LfsFileState) -> &'static str {
    match state {
        LfsFileState::Pointer => "工作区为指针",
        LfsFileState::MaterializedSizeMatch => "实体大小相符",
        LfsFileState::SizeMismatch => "实体大小不同",
        LfsFileState::Missing => "工作区缺失",
        LfsFileState::NeedsPointer => "未存为指针",
        LfsFileState::LargeFile => "普通大文件",
        LfsFileState::Unavailable => "不可访问",
    }
}

fn object_state(state: LfsLocal) -> &'static str {
    match state {
        LfsLocal::SizeMatch => "本地对象大小相符",
        LfsLocal::SizeMismatch => "对象大小不符",
        LfsLocal::Missing => "本地未找到",
        LfsLocal::CustomStorage => "自定义存储未扫描",
        LfsLocal::Unavailable => "存储不可用",
        LfsLocal::NotApplicable => "无指针对象",
    }
}

fn size(bytes: Option<u64>) -> String {
    match bytes {
        Some(n) if n >= 1024 * 1024 => format!("{:.1} MiB", n as f64 / (1024. * 1024.)),
        Some(n) if n >= 1024 => format!("{:.1} KiB", n as f64 / 1024.),
        Some(n) => format!("{n} B"),
        None => "—".into(),
    }
}

impl Shell {
    pub(crate) fn modules_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let d = self.modules.as_ref().expect("module dialog");
        let (title, symbol) = match d.page {
            Page::Submodules => ("子模块", Glyph::Repo),
            Page::Lfs => ("Git LFS 与大文件", Glyph::Layers),
        };
        let mut head = row()
            .gap_2()
            .child(glyph(symbol))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.))
                    .child(title),
            )
            .child(
                cut()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(d.repo.root.display().to_string()),
            );
        if d.pending.is_none()
            && d.plan.is_none()
            && d.diff.is_none()
            && d.form.is_none()
            && d.source.is_none()
        {
            if d.page == Page::Submodules && !self.actions.readonly {
                head = head.child(
                    btn("module-add", p, true)
                        .child(glyph(Glyph::Add))
                        .child("添加子模块")
                        .on_click(cx.listener(|s, _, w, cx| s.edit_module(None, w, cx))),
                );
            }
            let page = d.page;
            head = head.child(
                btn("modules-refresh", p, false)
                    .child(glyph(Glyph::Refresh))
                    .child("刷新")
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.modules_job(Job::Load(page), w, cx)),
                    ),
            );
        }
        let mut panel = col()
            .id("modules-panel")
            .w(px(838.))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .overflow_y_scroll()
            .p_5()
            .gap_3()
            .bg(rgb(p.panel))
            .text_color(rgb(p.text))
            .border_1()
            .border_color(rgb(p.line))
            .rounded_lg()
            .shadow_lg()
            .child(head);
        let mut back = Some(("modules-close", "关闭"));
        let mut confirm = None;
        if let Some(run) = &d.pending {
            let status = if run.token.is_cancelled() {
                "正在取消，请稍候"
            } else {
                match d.progress.map(|progress| progress.stage) {
                    Some(SyncStage::Connecting) => "连接已确认的来源",
                    Some(SyncStage::Receiving) => "正在接收对象",
                    Some(SyncStage::Resolving) => "正在解析增量",
                    Some(SyncStage::Checking) => "核对来源、提交和文件状态",
                    Some(SyncStage::Complete) => "更新完成",
                    Some(SyncStage::Updating) if d.page == Page::Lfs => "正在复制并核对本机对象",
                    _ if run.writing => "正在更新，请稍候",
                    _ => "正在读取本地状态",
                }
            };
            let mut line = row().gap_2().child(glyph(Glyph::Clock)).child(status);
            if let Some(percent) = d.progress.and_then(|p| p.percent) {
                line = line.child(div().flex_1()).child(format!("{percent}%"));
            }
            panel = panel.child(line);
            if run.writing {
                back = (run.can_cancel && !run.token.is_cancelled()).then_some((
                    "modules-stop",
                    if d.page == Page::Lfs {
                        "取消复制"
                    } else {
                        "取消检出"
                    },
                ));
            }
        } else if let Some(plan) = &d.plan {
            panel = panel.child(
                col().p_3().gap_2().bg(rgb(p.bg)).rounded_md().children(
                    plan.summary()
                        .lines()
                        .map(|line| div().child(line.to_owned())),
                ),
            );
            if plan.network() {
                panel = panel.child(
                    row()
                        .gap_2()
                        .child(glyph(Glyph::Warning))
                        .child("请确认来源可信。检出可能连接远程，取消后保留已有文件。"),
                );
            }
            back = Some(("modules-back", "返回"));
            confirm = Some(plan);
        } else if let Some(diff) = &d.diff {
            panel = panel.child(self.module_diff_view(diff, d.staged, p, cx));
            back = Some(("modules-back", "返回"));
        } else if let Some(editor) = &d.form {
            panel = panel.child(editor.view(p, cx));
            back = Some(("modules-back", "返回列表"));
        } else if let Some(input) = &d.source {
            panel = panel.child(self.object_source_view(input, p, cx));
            back = Some(("modules-back", "返回列表"));
        } else if let Some(report) = &d.report {
            panel = panel.child(self.lfs_view(d, report, p, cx));
        } else if d.page == Page::Submodules {
            panel = panel.child(self.module_list(d, p, cx));
        }
        if !d.error.is_empty() {
            panel = panel.child(
                div()
                    .bg(rgb(p.del))
                    .text_color(rgb(p.red))
                    .rounded_md()
                    .p_2()
                    .child(d.error.clone()),
            );
        } else if !d.message.is_empty() {
            panel = panel.child(div().text_color(rgb(p.green)).child(d.message.clone()));
        }
        let mut actions = row().gap_2().justify_end();
        if let Some((id, label)) = back {
            actions = actions.child(
                btn(id, p, false)
                    .child(label)
                    .on_click(cx.listener(|s, _, w, cx| s.leave_modules(w, cx))),
            );
        }
        if let Some(plan) = confirm {
            let shown = Some(plan.id());
            actions = actions.child(
                primary("modules-confirm", p)
                    .id(ReviewId::button("modules-confirm", shown))
                    .child(if plan.network() {
                        "确认来源并检出"
                    } else {
                        "确认执行"
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(plan) = s
                            .modules
                            .as_ref()
                            .and_then(|d| d.plan.as_ref())
                            .and_then(|review| review.confirm(shown))
                        {
                            s.modules_job(Job::Apply(plan), w, cx)
                        }
                    })),
            );
        }
        overlay(panel.child(actions))
    }

    fn module_list(&self, d: &Dialog, p: Colors, cx: &Context<Self>) -> Div {
        let entries = d.modules.clone();
        let selected = d.selected;
        let Some(item) = d.modules.get(selected) else {
            return col().py_4().child(hint(p, "当前仓库没有已登记的子模块。"));
        };
        let mut body = col()
            .gap_2()
            .flex_shrink_0()
            .child(hint(
                p,
                format!(
                    "本地共 {} 项 · 按父子关系排列，列表查询不抓取远程",
                    entries.len()
                ),
            ))
            .child(
                uniform_list(
                    "module-list",
                    entries.len(),
                    cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|i| {
                                let row = &entries[i];
                                let name = row.path.display().to_string();
                                btn(("module-row", i), p, selected == i)
                                    .h(px(32.))
                                    .w_full()
                                    .pl(px(8. + row.depth as f32 * 15.))
                                    .child(glyph(Glyph::Repo))
                                    .child(cut().flex_1().child(name.clone()))
                                    .tooltip(tip(name, p))
                                    .when(row.index != row.committed, |v| {
                                        v.child(badge(p, "暂存版本变化"))
                                    })
                                    .when(row.untracked, |v| v.child(badge(p, "未跟踪")))
                                    .child(badge(p, module_state(row.state)))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(d) = &mut s.modules {
                                            d.selected = i;
                                            d.error.clear();
                                            d.message.clear();
                                            cx.notify();
                                        }
                                    }))
                            })
                            .collect()
                    }),
                )
                .w_full()
                .h(px(d.modules.len().min(6) as f32 * 32.))
                .flex_shrink_0(),
            );
        let revision = |id: &Option<String>| id.as_deref().unwrap_or("—").to_owned();
        let mut facts = col()
            .gap_1()
            .p_3()
            .rounded_md()
            .bg(rgb(p.bg))
            .child(detail(
                p,
                "子模块",
                format!("{} · {}", item.name, item.path.display()),
            ))
            .child(detail(p, "声明来源", item.source.clone()))
            .child(detail(
                p,
                "声明分支",
                item.branch.clone().unwrap_or_else(|| "默认".into()),
            ))
            .child(detail(p, "父提交记录", revision(&item.committed)))
            .child(detail(p, "父索引记录", revision(&item.index)))
            .child(detail(p, "实际检出", revision(&item.checkout)));
        if let Some(branch) = &item.checkout_branch {
            facts = facts.child(detail(p, "检出分支", branch.clone()));
        }
        body = body.child(facts);
        if item.source_differs {
            body = body.child(hint(p, "本地配置与 .gitmodules 的来源不同，请先核对 URL。"));
        } else if item.dirty {
            body = body.child(hint(p, "检出目录或其下级子模块中有本地修改。"));
        }
        let mut actions = row().gap_1().flex_wrap();
        if item.can_open() {
            let target = item.clone();
            actions = actions.child(
                btn("module-open-child", p, true)
                    .child(glyph(Glyph::Open))
                    .child("打开子仓")
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.modules_job(Job::Open(target.clone()), w, cx)
                    })),
            );
        }
        let safe = matches!(
            item.state,
            SubmoduleState::Normal
                | SubmoduleState::RevisionChanged
                | SubmoduleState::Modified
                | SubmoduleState::Uninitialized
        );
        if safe {
            let target = item.clone();
            actions = actions.child(
                btn("module-diff", p, false)
                    .child(glyph(Glyph::Changes))
                    .child("差异")
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.modules_job(Job::Diff(target.clone()), w, cx)
                    })),
            );
        }
        if safe && !self.actions.readonly {
            if item.depth == 0 {
                let target = item.clone();
                actions = actions.child(
                    btn("module-edit", p, false)
                        .child(glyph(Glyph::Edit))
                        .child("编辑声明")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.edit_module(Some(target.clone()), w, cx)
                        })),
                );
            }
            for (shown, id, title, action) in [
                (
                    !item.configured,
                    "module-init",
                    "只初始化配置",
                    SubmoduleAction::Initialize,
                ),
                (
                    item.can_open(),
                    "module-local",
                    "本地更新",
                    SubmoduleAction::UpdateLocal,
                ),
                (
                    item.can_open(),
                    "module-tracking",
                    "本地跟踪更新",
                    SubmoduleAction::UpdateTrackingLocal,
                ),
                (
                    true,
                    "module-checkout",
                    "核对来源并检出",
                    SubmoduleAction::Checkout,
                ),
                (
                    item.configured,
                    "module-sync",
                    "同步 URL",
                    SubmoduleAction::SyncUrl,
                ),
            ] {
                if !shown {
                    continue;
                }
                let target = item.clone();
                actions = actions.child(btn(id, p, false).child(title).on_click(cx.listener(
                    move |s, _, w, cx| s.modules_job(Job::Submodule(target.clone(), action), w, cx),
                )));
            }
        }
        body.child(actions)
    }

    fn module_diff_view(
        &self,
        diff: &Arc<Patch>,
        staged: bool,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let buttons = row().gap_1().children(
            [
                ("module-diff-work", "工作区", false),
                ("module-diff-index", "暂存区", true),
            ]
            .into_iter()
            .map(|(id, label, side)| {
                btn(id, p, side == staged)
                    .child(label)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = &mut s.modules {
                            d.staged = side;
                            cx.notify();
                        }
                    }))
            }),
        );
        let mut body = col().gap_2().flex_shrink_0().child(buttons);
        if diff.limited {
            body = body.child(hint(p, "差异较大，每侧仅预览前 2 MiB。"));
        }
        let len = if staged {
            diff.staged.len()
        } else {
            diff.working.len()
        };
        // The modal is centered. Resizing its body on every side change
        // moves both the tabs and the Back button out from under the pointer.
        let rows = diff.staged.len().max(diff.working.len()).clamp(3, 18);
        let region: ElementId = match (staged, len == 0) {
            (true, true) => "module-index-empty",
            (true, false) => "module-index-content",
            (false, true) => "module-working-empty",
            (false, false) => "module-working-content",
        }
        .into();
        let area = probe::instrument(
            col()
                .id(region.clone())
                .h(px(rows as f32 * 22.))
                .w_full()
                .flex_shrink_0()
                .bg(rgb(p.bg)),
            &region,
        );
        if len == 0 {
            return body.child(area.items_center().justify_center().child(hint(
                p,
                if staged {
                    "暂存区没有已跟踪文件的差异"
                } else {
                    "工作区没有已跟踪文件的差异"
                },
            )));
        }
        let source = diff.clone();
        body.child(
            area.child(
                uniform_list(
                    if staged {
                        "module-index-patch"
                    } else {
                        "module-working-patch"
                    },
                    len,
                    move |range, _, _| {
                        let doc = if staged {
                            &source.staged
                        } else {
                            &source.working
                        };
                        range
                            .map(|i| {
                                let raw = doc.raw_line(i).unwrap_or_default();
                                let bg = match raw.first() {
                                    Some(b'+') => p.add,
                                    Some(b'-') => p.del,
                                    _ => p.bg,
                                };
                                cut()
                                    .w_full()
                                    .h(px(22.))
                                    .px_2()
                                    .font_family("Consolas")
                                    .text_size(px(12.))
                                    .bg(rgb(bg))
                                    .child(
                                        String::from_utf8_lossy(raw)
                                            .trim_end_matches(['\r', '\n'])
                                            .to_owned(),
                                    )
                            })
                            .collect()
                    },
                )
                .h_full()
                .w_full(),
            ),
        )
    }

    fn lfs_view(&self, d: &Dialog, report: &Arc<LfsReport>, p: Colors, cx: &Context<Self>) -> Div {
        let enabled = report.version.is_some() && !self.actions.readonly;
        let mut info = col().gap_2().flex_shrink_0();
        let version = report
            .version
            .as_ref()
            .map(|v| format!("git-lfs {v}"))
            .unwrap_or_else(|| "git-lfs 不可用".into());
        info = info.child(row().gap_2().child(badge(p, version)).child(hint(
            p,
            format!(
                "已检查 {} 个路径 · 普通大文件阈值 10 MiB · 未启动下载",
                report.scanned
            ),
        )));
        if let Some(reason) = &report.diagnostic {
            info = info.child(hint(p, reason.clone()));
        }
        if report.limited {
            info = info.child(hint(p, "结果受限，可能存在未读取的对象或超过扫描上限。"));
        }
        info = info.child(
            row().gap_1().children(
                [
                    ("lfs-files", format!("文件  {}", report.files.len()), false),
                    (
                        "lfs-rules",
                        format!("跟踪规则  {}", report.rules.len()),
                        true,
                    ),
                ]
                .into_iter()
                .map(|(id, title, rules)| {
                    btn(id, p, d.rules == rules)
                        .child(title)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(d) = &mut s.modules {
                                d.rules = rules;
                                d.selected = 0;
                                d.integrity = None;
                                d.error.clear();
                                cx.notify();
                            }
                        }))
                }),
            ),
        );
        let count = if d.rules {
            report.rules.len()
        } else {
            report.files.len()
        };
        let records = report.clone();
        let selected = d.selected;
        let rules = d.rules;
        if count == 0 {
            info = info.child(hint(
                p,
                if rules {
                    "没有发现 LFS 规则。"
                } else {
                    "没有指针、匹配 LFS 规则的文件或普通大文件。"
                },
            ));
        } else {
            info = info.child(
                uniform_list(
                    if rules {
                        "lfs-rule-list"
                    } else {
                        "lfs-file-list"
                    },
                    count,
                    cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|i| {
                                let mut row =
                                    btn(("lfs-row", i), p, selected == i).w_full().h(px(32.));
                                if rules {
                                    let r = &records.rules[i];
                                    row = row
                                        .child(glyph(Glyph::Filter))
                                        .child(cut().flex_1().child(r.pattern.clone()))
                                        .child(cut().child(r.file.display().to_string()))
                                        .child(badge(
                                            p,
                                            if r.editable {
                                                "标准规则"
                                            } else {
                                                "手动维护"
                                            },
                                        ));
                                } else {
                                    let f = &records.files[i];
                                    let path = f.path.display().to_string();
                                    row = row
                                        .child(glyph(Glyph::File))
                                        .child(cut().flex_1().child(path.clone()))
                                        .tooltip(tip(path, p))
                                        .child(hint(
                                            p,
                                            size(
                                                f.declared_size
                                                    .or(f.worktree_size)
                                                    .or(f.index_size),
                                            ),
                                        ))
                                        .child(badge(p, file_state(f.state)));
                                }
                                row.on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(d) = &mut s.modules {
                                        d.selected = i;
                                        d.integrity = None;
                                        d.error.clear();
                                        cx.notify();
                                    }
                                }))
                            })
                            .collect()
                    }),
                )
                .w_full()
                .h(px(count.min(6) as f32 * 32.))
                .flex_shrink_0(),
            );
        }
        if d.rules {
            if let Some(item) = report.rules.get(selected) {
                info = info
                    .child(detail(p, "规则", item.pattern.clone()))
                    .child(detail(p, "属性文件", item.file.display().to_string()));
                if item.editable && enabled {
                    let pattern = item.pattern.clone();
                    info = info.child(
                        btn("lfs-untrack", p, false)
                            .child(glyph(Glyph::Trash))
                            .child("预览移除规则")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.modules_job(
                                    Job::Lfs(LfsAction::Untrack {
                                        pattern: pattern.clone(),
                                    }),
                                    w,
                                    cx,
                                )
                            })),
                    );
                }
            }
        } else if let Some(file) = report.files.get(selected) {
            let mut facts = col()
                .p_3()
                .gap_1()
                .rounded_md()
                .bg(rgb(p.bg))
                .child(detail(p, "路径", file.path.display().to_string()))
                .child(detail(
                    p,
                    "Git 属性",
                    if file.matched {
                        "filter=lfs"
                    } else {
                        "未匹配 LFS"
                    },
                ))
                .child(detail(
                    p,
                    "工作区",
                    format!("{} · {}", file_state(file.state), size(file.worktree_size)),
                ))
                .child(detail(
                    p,
                    "索引",
                    if file.indexed {
                        size(file.index_size)
                    } else {
                        "未跟踪".into()
                    },
                ));
            if let Some(oid) = &file.oid {
                let value = oid.clone();
                facts = facts.child(detail(p, "OID", value.clone())).child(
                    row()
                        .gap_2()
                        .child(hint(p, object_state(file.local)))
                        .child(hint(p, "大小相符不代表已校验 SHA-256。"))
                        .child(div().flex_1())
                        .child(
                            btn("lfs-copy-oid", p, false)
                                .child(glyph(Glyph::Copy))
                                .child("复制 OID")
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                                    if let Some(d) = &mut s.modules {
                                        d.message = "已复制对象 ID".into();
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
            info = info.child(facts);
            if cfg!(windows) && file.oid.is_some() {
                info = info.child(self.object_actions(d, file, p, cx));
            }
            if enabled && !file.matched && file.worktree_size.is_some() {
                let path = file.path.clone();
                info = info.child(
                    btn("lfs-track-file", p, false)
                        .child(glyph(Glyph::Add))
                        .child("仅跟踪此文件")
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.modules_job(
                                Job::Lfs(LfsAction::TrackFile { path: path.clone() }),
                                w,
                                cx,
                            )
                        })),
                );
            }
        }
        if enabled {
            info = info.child(
                row()
                    .gap_2()
                    .child(
                        crate::probe::instrument(div().id("lfs-pattern"), &"lfs-pattern".into())
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(input_field(&d.pattern, p)),
                    )
                    .child(
                        btn("lfs-track", p, true)
                            .child("预览添加规则")
                            .on_click(cx.listener(|s, _, w, cx| {
                                let Some(d) = &s.modules else { return };
                                if d.pattern.read(cx).is_composing() {
                                    return;
                                }
                                let pattern = d.pattern.read(cx).content.trim().to_owned();
                                s.modules_job(Job::Lfs(LfsAction::Track { pattern }), w, cx);
                            })),
                    ),
            );
        }
        info
    }
}
