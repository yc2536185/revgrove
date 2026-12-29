use super::*;
#[path = "revision_chart.rs"]
mod chart;

fn local_time(timestamp: i64) -> String {
    chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "时间未知".into())
}

fn utc_day(timestamp: Option<i64>) -> String {
    timestamp
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "—".into())
}

pub(super) fn size_label(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KiB", size as f64 / 1024.)
    } else {
        format!("{:.1} MiB", size as f64 / 1048576.)
    }
}

fn copy_value(s: &mut Shell, value: String, cx: &mut Context<Shell>) {
    cx.write_to_clipboard(ClipboardItem::new_string(value));
    if let Some(b) = &mut s.revisions {
        b.notice = "已复制".into();
    }
    cx.notify();
}

fn copy(
    browser: &Browser,
    id: &'static str,
    label: &'static str,
    value: String,
    p: Colors,
    cx: &Context<Shell>,
) -> Stateful<Div> {
    btn(id, p, false).child(label).on_click(
        browser
            .painted()
            .click(cx, move |s, _, _, cx| copy_value(s, value.clone(), cx)),
    )
}

fn hint(text: impl Into<SharedString>, p: Colors) -> Div {
    div()
        .flex_1()
        .p_4()
        .text_color(rgb(p.dim))
        .child(text.into())
}

fn tree_symbol(kind: TreeKind) -> &'static str {
    match kind {
        TreeKind::Directory => "\u{e8b7}",
        TreeKind::File => "\u{e8a5}",
        TreeKind::Symlink => "\u{e71b}",
        TreeKind::Submodule => "\u{e8f1}",
    }
}

fn metric(title: &'static str, n: usize, p: Colors) -> Div {
    col()
        .flex_1()
        .p_3()
        .gap_1()
        .bg(rgb(p.top))
        .rounded_md()
        .child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(title))
        .child(
            div()
                .text_size(px(21.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(n.to_string()),
        )
}

fn selected_log_oid(log: &Reflog, visible: &[usize], selected: Option<usize>) -> Option<String> {
    let index = selected?;
    visible.binary_search(&index).ok()?;
    Some(log.entries.get(index)?.id.clone())
}

impl RevisionControl {
    // These commands act on the current selection within the same log. A
    // selector such as HEAD@{2} can be renumbered, so only use the full OID.
    fn log_click(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, String, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        self.click(cx, move |s, _, w, cx| {
            if let Some(b) = &s.revisions
                && b.page == Page::Reflog
                && !b.loading
                && !b.saving
                && let Some(oid) = selected_log_oid(&b.log, &b.visible, b.selected)
            {
                action(s, oid, w, cx);
            }
        })
    }
}

impl Browser {
    fn row(&self, position: usize, index: usize, p: Colors, cx: &Context<Shell>) -> Stateful<Div> {
        let active = if self.page == Page::Stats {
            self.report.chart.author == Some(index)
        } else {
            self.selected == Some(index)
        };
        let mut line = btn(("revision-entry", index), p, active)
            .h(px(46.))
            .w_full()
            .px_3()
            .gap_2()
            .overflow_hidden();
        let mut open = false;
        match self.page {
            Page::Tree => {
                let entry = &self.entries[index];
                open = entry.kind == TreeKind::Directory;
                let name = if self.recursive {
                    entry.path.to_string_lossy().into_owned()
                } else {
                    entry
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                };
                let extra = match entry.kind {
                    TreeKind::File => entry.size.map(size_label).unwrap_or_default(),
                    TreeKind::Directory => "目录".into(),
                    TreeKind::Symlink => "链接".into(),
                    TreeKind::Submodule => "子模块".into(),
                };
                line = line
                    .child(icon(tree_symbol(entry.kind)).text_color(rgb(if open {
                        p.accent
                    } else {
                        p.dim
                    })))
                    .tooltip(tip(entry.path.display().to_string(), p))
                    .child(cut().flex_1().child(name))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(p.dim))
                            .child(extra),
                    );
            }
            Page::Reflog => {
                let item = &self.log.entries[index];
                line = line.child(
                    col()
                        .flex_1()
                        .gap_1()
                        .child(cut().child(item.message.clone()))
                        .child(
                            cut()
                                .text_size(px(11.))
                                .text_color(rgb(p.dim))
                                .child(format!(
                                    "{}    {}",
                                    item.selector,
                                    local_time(item.timestamp)
                                )),
                        ),
                );
            }
            Page::Stats => {
                let author = &self.stats.authors[index];
                line = line
                    .child(
                        col()
                            .flex_1()
                            .child(cut().child(author.name.clone()))
                            .child(
                                cut()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.dim))
                                    .child(author.email.clone()),
                            ),
                    )
                    .child(badge(p, self.report.chart.author_counts[index].to_string()));
            }
        }
        line.on_click(self.painted().click(cx, move |s, _, w, cx| {
            if s.revisions
                .as_ref()
                .is_some_and(|b| b.visible.get(position) == Some(&index))
            {
                s.focus.focus(w, cx);
                s.select_revision_row(index, open, w, cx);
            }
        }))
    }

    fn list_view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let side = col()
            .w(relative(0.34))
            .max_w(px(410.))
            .min_w(px(220.))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .border_r_1()
            .border_color(rgb(p.line))
            .child(
                row()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px_2()
                    .gap_1()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .h(px(29.))
                            .gap_2()
                            .px_2()
                            .bg(rgb(p.bg))
                            .rounded_md()
                            .border_1()
                            .border_color(rgb(p.line))
                            .child(icon("\u{e721}").text_color(rgb(p.dim)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(self.filter.clone()),
                            ),
                    )
                    .when(!self.term.is_empty(), |d| {
                        d.child(
                            btn("revision-clear", p, false)
                                .child(icon("\u{e711}"))
                                .on_click(self.panel().click(cx, |s, _, w, cx| {
                                    if let Some(b) = &s.revisions {
                                        b.filter.update(cx, |input, cx| input.reset(w, cx));
                                    }
                                })),
                        )
                    }),
            );
        if self.loading {
            return side.child(hint("正在读取本地记录…", p));
        }
        if self.visible.is_empty() {
            return side.child(hint(
                if self.term.is_empty() {
                    "没有记录"
                } else {
                    "没有匹配项"
                },
                p,
            ));
        }
        let list = uniform_list(
            "revision-list",
            self.visible.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(browser) = &s.revisions else {
                    return Vec::new();
                };
                range
                    .filter_map(|i| {
                        browser
                            .visible
                            .get(i)
                            .map(|&index| browser.row(i, index, p, cx))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.list)
        .min_h_0()
        .flex_1()
        .w_full();
        side.child(list)
    }

    fn file_view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let Some(entry) = self.selected.and_then(|i| self.entries.get(i)) else {
            return hint("选择一个文件查看提交中的内容。", p);
        };
        let path = entry.path.display().to_string();
        let mut main = col().flex_1().overflow_hidden().child(
            bar(p).child(cut().flex_1().child(path.clone())).child(copy(
                self,
                "revision-copy-path",
                "复制路径",
                path,
                p,
                cx,
            )),
        );
        if entry.kind != TreeKind::File {
            let message = match entry.kind {
                TreeKind::Directory => "单击目录或按 Enter 展开。",
                TreeKind::Symlink => "符号链接只显示对象信息，不跟随链接。",
                _ => "子模块仅显示固定的提交 ID，不下载内容。",
            };
            return main.child(
                col()
                    .p_4()
                    .gap_3()
                    .child(div().text_color(rgb(p.dim)).child(message))
                    .child(div().font_family("Consolas").child(entry.oid.clone()))
                    .child(row().child(copy(
                        self,
                        "revision-copy-entry",
                        "复制对象 ID",
                        entry.oid.clone(),
                        p,
                        cx,
                    ))),
            );
        }
        if self.previewing {
            return main.child(hint("正在读取文件对象…", p));
        }
        let Some(file) = &self.file else {
            return main.child(hint("本地文件内容不可用", p));
        };
        let format = if file.lfs {
            "LFS 指针"
        } else if file.hex {
            "十六进制"
        } else {
            "UTF-8"
        };
        let mut tools = bar(p)
            .text_size(px(12.))
            .gap_2()
            .child(badge(p, format))
            .child(cut().flex_1().child(format!(
                "{}   {}   {}",
                short(&file.raw.oid),
                size_label(file.raw.size),
                entry.mode
            )));
        if !file.hex && !file.raw.truncated() {
            tools = tools.child(btn("revision-copy", p, false).child("复制内容").on_click(
                self.painted().click(cx, |s, _, _, cx| {
                    if let Some(b) = &mut s.revisions
                        && let Some(text) = b.file.as_ref().and_then(|f| f.raw.complete_text())
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                        b.notice = "已复制完整文本".into();
                        cx.notify();
                    }
                }),
            ));
        }
        if file.raw.size <= revgrove_git::REVISION_EXPORT_LIMIT {
            tools = tools.child(
                btn("revision-save", p, false)
                    .child(if self.saving {
                        "正在另存…"
                    } else {
                        "另存为…"
                    })
                    .on_click(self.painted().click(cx, |s, _, _, cx| s.save_revision(cx))),
            );
        } else {
            tools = tools.child(badge(p, "超过 64 MiB 另存上限"));
        }
        main = main.child(tools);
        if file.lfs || file.limited {
            let label = if file.lfs {
                "只读取 Git 中的指针文件，另存也只包含指针。"
            } else if file.hex {
                "仅预览前 4 KiB 字节。"
            } else {
                "预览最多 1 MiB、25,000 行。另存将重新读取完整文件。"
            };
            main = main.child(
                row()
                    .px_3()
                    .py_1()
                    .text_size(px(12.))
                    .text_color(rgb(p.accent))
                    .child(label),
            );
        }
        if file.lines.is_empty() {
            return main.child(hint("空文件", p));
        }
        let list = uniform_list(
            "revision-content",
            file.lines.len(),
            cx.processor(move |s, range: std::ops::Range<usize>, _, _| {
                let Some(file) = s.revisions.as_ref().and_then(|b| b.file.as_ref()) else {
                    return Vec::new();
                };
                range
                    .filter_map(|i| file.lines.get(i))
                    .map(|(number, text)| {
                        row()
                            .w_full()
                            .h(px(22.))
                            .font_family("Consolas")
                            .text_size(px(13.))
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .w(px(62.))
                                    .flex_shrink_0()
                                    .pr_3()
                                    .text_right()
                                    .text_color(rgb(p.dim))
                                    .child(number.clone()),
                            )
                            .child(div().flex_shrink_0().child(text.clone()))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.content)
        .h_full()
        .w_full()
        .min_w(px(file.width));
        main.child(
            div()
                .id("revision-code")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_x_scroll()
                .child(list),
        )
    }

    fn log_view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let Some(item) = self.selected.and_then(|i| self.log.entries.get(i)) else {
            return hint("当前工作树没有可显示的 HEAD 记录。", p);
        };
        let controls = self.panel();
        let details = col()
            .id("revision-event")
            .flex_1()
            .p_5()
            .gap_3()
            .overflow_y_scroll()
            .child(row().gap_2().child(badge(p, item.selector.clone())).child(
                div().text_color(rgb(p.dim)).child(format!(
                    "{} 本地时间 · 记录时区 {}",
                    local_time(item.timestamp),
                    item.timezone
                )),
            ))
            .child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(item.message.clone()),
            )
            .child(
                div()
                    .text_color(rgb(p.dim))
                    .child(format!("{}  <{}>", item.name, item.email)),
            )
            .child(div().font_family("Consolas").child(item.id.clone()))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(btn("revision-jump", p, true).child("定位提交").on_click(
                        controls.log_click(cx, |s, oid, w, cx| {
                            s.close_revision(w, cx);
                            s.jump(&oid, w, cx);
                        }),
                    ))
                    .child(
                        btn("revision-open-event", p, false)
                            .child("浏览文件")
                            .on_click(
                                controls.log_click(cx, |s, oid, w, cx| s.open_revision(oid, w, cx)),
                            ),
                    )
                    .child(
                        btn("revision-copy-id", p, false)
                            .child("复制提交 ID")
                            .on_click(
                                controls.log_click(cx, |s, oid, _, cx| copy_value(s, oid, cx)),
                            ),
                    ),
            )
            .child(
                div().text_color(rgb(p.dim)).child(
                    "只读显示当前工作树的本地 HEAD 移动记录。记录可能已过期或缺少对应对象。",
                ),
            );
        col().flex_1().child(details)
    }
}

impl Shell {
    pub fn revision_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let b = self.revisions.as_ref()?;
        if self.tabs.get(self.active)?.id != b.tab {
            return None;
        }
        if let Some(dialog) = &b.archive {
            return Some(dialog.view(b, p, cx));
        }
        if let Some(picker) = &b.report.picker {
            return Some(picker.stats_view(p, cx));
        }
        let mut header = bar(p).h(px(48.)).gap_2();
        if let Some(id) = b.commit.clone() {
            header = header.child(
                btn("revision-tab-tree", p, b.page == Page::Tree)
                    .child("提交文件")
                    .on_click(
                        b.panel()
                            .click(cx, move |s, _, w, cx| s.open_revision(id.clone(), w, cx)),
                    ),
            );
        }
        header = header
            .child(
                btn("revision-tab-log", p, b.page == Page::Reflog)
                    .child("HEAD 引用日志")
                    .on_click(b.panel().click(cx, |s, _, w, cx| s.open_reflog(w, cx))),
            )
            .child(
                btn("revision-tab-stats", p, b.page == Page::Stats)
                    .child("历史统计")
                    .on_click(b.panel().click(cx, |s, _, w, cx| s.open_stats(w, cx))),
            )
            .child(div().flex_1())
            .child(
                btn("revision-reload", p, false)
                    .child("刷新")
                    .on_click(b.panel().click(cx, |s, _, _, cx| s.reload_revision(cx))),
            )
            .child(
                btn("revision-close", p, false)
                    .child(icon("\u{e711}"))
                    .on_click(b.panel().click(cx, |s, _, w, cx| s.close_revision(w, cx))),
            );
        let mut nav = bar(p).gap_2();
        nav = match b.page {
            Page::Tree => {
                let id = b.commit.clone().unwrap_or_default();
                nav.child(badge(p, short(&id).to_owned()))
                    .child(
                        btn("revision-root", p, false).child("根目录").on_click(
                            b.panel()
                                .click(cx, |s, _, w, cx| s.revision_folder(PathBuf::new(), w, cx)),
                        ),
                    )
                    .child(
                        btn("revision-tree-search", p, b.recursive)
                            .child(if b.recursive {
                                "返回目录"
                            } else {
                                "全树搜索"
                            })
                            .tooltip(tip("在本次提交的全树与当前目录间切换，保留筛选文字", p))
                            .on_click(
                                b.panel()
                                    .click(cx, |s, _, w, cx| s.toggle_tree_search(w, cx)),
                            ),
                    )
                    .when_some(
                        b.folder
                            .parent()
                            .filter(|_| !b.recursive)
                            .map(Path::to_owned),
                        |d, dir| {
                            d.child(btn("revision-up", p, false).child("上一级").on_click(
                                b.painted().click(cx, move |s, _, w, cx| {
                                    s.revision_folder(dir.clone(), w, cx)
                                }),
                            ))
                        },
                    )
                    .child(cut().flex_1().child(if b.recursive {
                        if b.catalog.as_ref().is_some_and(|tree| tree.truncated) {
                            "全树 · 已达到上限，仅显示部分结果".to_owned()
                        } else {
                            "整个提交".to_owned()
                        }
                    } else {
                        b.folder.display().to_string()
                    }))
                    .when(
                        !b.recursive && !b.folder.as_os_str().is_empty() && !b.loading && !b.saving,
                        |nav| {
                            let oid = id.clone();
                            let folder = b.folder.clone();
                            let owner = b.tab;
                            nav.child(
                                btn("revision-directory-history", p, false)
                                    .child("目录历史")
                                    .tooltip(tip(
                                        "从本次提交查看此目录的历史，可后退到原来的提交图",
                                        p,
                                    ))
                                    .on_click(b.painted().click(cx, move |s, _, w, cx| {
                                        if s.revisions.as_ref().is_some_and(|r| {
                                            r.tab == owner
                                                && r.commit.as_ref() == Some(&oid)
                                                && r.folder == folder
                                                && r.archive.is_none()
                                                && !r.saving
                                        }) {
                                            s.close_revision(w, cx);
                                            s.directory_history(oid.clone(), folder.clone(), w, cx);
                                        }
                                    })),
                            )
                        },
                    )
                    .when(
                        !b.recursive && !b.loading && !b.saving && !id.is_empty(),
                        |nav| {
                            nav.child(
                                btn("revision-archive", p, false)
                                    .child("导出 ZIP")
                                    .tooltip(tip("归档固定提交或当前目录", p))
                                    .on_click(
                                        b.painted().click(cx, |s, _, w, cx| s.open_archive(w, cx)),
                                    ),
                            )
                        },
                    )
                    .child(copy(b, "revision-copy-commit", "复制提交 ID", id, p, cx))
            }
            Page::Reflog => nav
                .child(cut().flex_1().child(b.repo.root.display().to_string()))
                .child(badge(
                    p,
                    if b.log.truncated {
                        "仅最近 5,000 条"
                    } else {
                        "只读"
                    },
                )),
            Page::Stats => b.statistics_nav(nav, p, cx),
        };
        let right = if b.loading {
            hint("正在读取…", p)
        } else {
            match b.page {
                Page::Tree => b.file_view(p, cx),
                Page::Reflog => b.log_view(p, cx),
                Page::Stats => b.stats_view(p, cx),
            }
        };
        let status = if !b.error.is_empty() {
            b.error.clone()
        } else if b.saving {
            "正在另存完整对象…".into()
        } else if !b.notice.is_empty() {
            b.notice.clone()
        } else {
            if b.page == Page::Stats {
                "左侧按当前周期的提交数排序 · 点击作者筛选图表 · 点击柱形查看提交 · 作者日期 UTC"
                    .into()
            } else {
                "↑ ↓ 选择 · Enter 打开 · Ctrl+F 筛选 · Esc 关闭".into()
            }
        };
        let panel = col()
            .id(("revision-panel", b.filter.entity_id()))
            .w(relative(0.94))
            .h(relative(0.88))
            .max_w(px(1180.))
            .max_h(px(785.))
            .rounded_lg()
            .bg(rgb(p.bg))
            .shadow_lg()
            .border_1()
            .border_color(rgb(p.line))
            .overflow_hidden()
            .child(header)
            // Do not carry a pressed button into a newly loaded tree/log.
            .child(nav.id(("revision-navigation", b.request.generation)))
            .child(
                div()
                    .id(("revision-data", b.request.generation))
                    .flex()
                    .min_h_0()
                    .flex_1()
                    .child(b.list_view(p, cx))
                    .child(right),
            )
            .child(
                bar(p)
                    .gap_2()
                    .child(badge(p, format!("{} 项", b.visible.len())))
                    .child(
                        cut()
                            .flex_1()
                            .text_color(rgb(if b.error.is_empty() { p.dim } else { p.red }))
                            .child(status),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .bg(rgba(0x0307109c))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .child(panel)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Page, PaintedTarget, Reflog, RevisionControl, selected_log_oid};
    use revgrove_git::ReflogEntry;

    fn shown() -> RevisionControl {
        RevisionControl {
            tab: 12,
            page: Page::Reflog,
            panel: 41u64.into(),
            target: Some(PaintedTarget {
                generation: 7,
                selected: Some(0),
                bucket: None,
            }),
        }
    }

    #[test]
    fn log_commands_resolve_the_current_visible_entry_by_full_id() {
        let first = format!("12345678{}", "a".repeat(32));
        let second = format!("12345678{}", "b".repeat(32));
        let entry = ReflogEntry {
            id: first.clone(),
            selector: "HEAD@{0}".into(),
            timestamp: 0,
            timezone: "+0000".into(),
            name: "fixture".into(),
            email: String::new(),
            message: String::new(),
        };
        let log = Reflog {
            entries: vec![
                entry.clone(),
                ReflogEntry {
                    id: second.clone(),
                    selector: "HEAD@{1}".into(),
                    ..entry
                },
            ],
            truncated: false,
        };
        let command = RevisionControl {
            target: None,
            ..shown()
        };
        let mut now = shown();
        let target = now.target.as_mut().unwrap();
        target.selected = Some(1);
        target.generation += 1;
        assert!(command.accepts(12, now));
        assert!(!shown().accepts(12, now));
        assert_eq!(selected_log_oid(&log, &[0, 1], Some(0)), Some(first));
        assert_eq!(
            selected_log_oid(&log, &[1], now.target.unwrap().selected),
            Some(second)
        );
        assert!(selected_log_oid(&log, &[0], Some(1)).is_none());
        assert!(selected_log_oid(&log, &[2], Some(2)).is_none());
        assert!(selected_log_oid(&log, &[0], None).is_none());
    }

    #[test]
    fn same_tab_and_row_do_not_authorize_another_inspector_or_page() {
        let now = shown();
        for old in [
            now,
            RevisionControl {
                target: None,
                ..now
            },
        ] {
            assert!(old.accepts(12, now));
            assert!(!old.accepts(13, now));
            assert!(!old.accepts(13, RevisionControl { tab: 13, ..now }));
            assert!(!old.accepts(
                12,
                RevisionControl {
                    panel: 42u64.into(),
                    ..now
                }
            ));
            for page in [Page::Tree, Page::Stats] {
                assert!(!old.accepts(12, RevisionControl { page, ..now }));
            }
        }
    }

    #[test]
    fn explicit_targets_expire_after_a_new_request_selection_or_stats_bucket() {
        for page in [Page::Tree, Page::Stats, Page::Reflog] {
            let old = RevisionControl { page, ..shown() };
            let target = old.target.unwrap();
            for replacement in [
                PaintedTarget {
                    generation: 8,
                    ..target
                },
                PaintedTarget {
                    selected: Some(1),
                    ..target
                },
                PaintedTarget {
                    selected: None,
                    ..target
                },
                PaintedTarget {
                    bucket: Some(0),
                    ..target
                },
            ] {
                assert!(!old.accepts(
                    12,
                    RevisionControl {
                        target: Some(replacement),
                        ..old
                    }
                ));
            }
        }
    }
}
