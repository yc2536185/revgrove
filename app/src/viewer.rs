use super::*;
use crate::{
    glyph::{Glyph, draw},
    navigation::Command,
};
use revgrove_diff::DiffEncoding;
#[path = "empty_preview.rs"]
mod empty;
pub(crate) use empty::DetailReads;
use ui::*;
pub(super) fn scroll_trace(view: &str, range: &std::ops::Range<usize>) {
    use std::io::Write;
    if let Some(p) = std::env::var_os("REVGROVE_SCROLL_TRACE")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(p)
    {
        let _ = writeln!(f, "{view}\t{}\t{}", range.start, range.end);
    }
}
impl Shell {
    pub fn detail(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let slim = self.nav.panels.history < 910.;
        let narrow = self.nav.panels.reader < 680.;
        let mut header = bar(p).gap_1().when(slim, |d| d.text_size(px(12.))).child(
            btn("toggle-files", p, self.settings.collapse_files)
                .px_1()
                .child(draw(Glyph::Sidebar, 15.))
                .aria_label("显示或隐藏变更文件")
                .tooltip(tip("显示或隐藏变更文件   Ctrl+Alt+F", p))
                .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Files, w, cx))),
        );

        let comparing = t.comparing_file_revisions();
        if comparing {
            header = header.child(self.file_revision_toolbar(p, cx));
        } else if t.show_local {
            for (staged, name) in [(false, "未暂存"), (true, "已暂存")] {
                header = header.child(
                    btn(name, p, t.staged == staged)
                        .px(px(if slim { 4. } else { 8. }))
                        .child(name)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.tabs[s.active].local(staged, &s.jobs);
                            cx.notify()
                        })),
                );
            }
            if !self.actions.readonly && !t.preview_locked() {
                if !t.staged {
                    header = header.child(
                        btn("recovery", p, false)
                            .child(crate::glyph::glyph(crate::glyph::Glyph::Clock))
                            .aria_label("丢弃与恢复")
                            .when(!slim, |d| d.child("丢弃与恢复"))
                            .tooltip(tip("预览丢弃工作目录修改，或恢复此前保存的内容", p))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.recovery_open = true;
                                s.focus.focus(w, cx);
                                cx.notify()
                            })),
                    );
                }
                let mut choices = Vec::new();
                let selected = t.change_list.selected_count();
                if selected > 1 || t.files.len() > 1 {
                    let (title, n) = match (t.staged, selected > 1) {
                        (true, true) => ("取消暂存所选", selected),
                        (false, true) => ("暂存所选", selected),
                        (true, false) => ("全部取消暂存", t.files.len()),
                        (false, false) => ("全部暂存", t.files.len()),
                    };
                    header = header.child(
                        btn("batch-files", p, false)
                            .px(px(if slim { 4. } else { 8. }))
                            .child(format!("{title} ({n})"))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                let t = &s.tabs[s.active];
                                let changes = if selected > 1 {
                                    t.change_list.selected_changes(&t.files)
                                } else {
                                    t.files.clone()
                                };
                                if changes.len() != n {
                                    return;
                                }
                                let mode = if t.staged {
                                    revgrove_operations::BatchAction::Unstage
                                } else {
                                    revgrove_operations::BatchAction::Stage
                                };
                                s.start_plan(plans::Intent::Batch(mode, changes), w, cx);
                            })),
                    );
                }
                if selected <= 1
                    && t.inspecting.is_none()
                    && let Some(change) = t.file.and_then(|i| t.files.get(i))
                    && !change.is_conflicted()
                {
                    choices.push(actions::Op::File);
                    let partial = t.partial_choices();
                    if partial.lines.is_some() {
                        choices.push(actions::Op::Selection);
                    }
                    if partial.hunk.is_some() {
                        choices.push(actions::Op::Hunk);
                    }
                }
                if !t
                    .status
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .any(revgrove_git::Change::is_conflicted)
                    && t.status
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|c| c.index != ' ' && !c.is_untracked())
                {
                    choices.push(actions::Op::Commit)
                }
                if t.repo.as_ref().and_then(|r| r.head.as_ref()).is_some() {
                    header =
                        header.child(
                            btn("amend", p, false)
                                .child("修订")
                                .tooltip(tip("修改最后一次提交", p))
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.start_plan(plans::Intent::Amend, w, cx)
                                })),
                        );
                }
                for op in choices {
                    header = header.child(
                        btn(op.name(t.staged), p, false)
                            .px(px(if slim { 4. } else { 8. }))
                            .tooltip(tip(op.name(t.staged), p))
                            .when(op == actions::Op::Commit, |d| d.bg(rgb(p.badge)))
                            .child(if slim {
                                match op {
                                    actions::Op::Commit => "提交",
                                    actions::Op::File if t.staged => "撤回文件",
                                    actions::Op::Selection if t.staged => "撤回选区",
                                    actions::Op::Hunk if t.staged => "撤回此块",
                                    _ => op.name(t.staged),
                                }
                            } else {
                                op.name(t.staged)
                            })
                            .on_click(cx.listener(move |s, _, w, cx| s.dialog(op, w, cx))),
                    )
                }
            }
        } else if let Some(title) = &t.custom_compare {
            header = header
                .child(badge(
                    p,
                    if t.ancestor_comparison() {
                        "共同祖先 → B"
                    } else {
                        "快照比较"
                    },
                ))
                .child(self.snapshot_caption(t, title, p, cx));
            if matches!(&t.target, Some(DiffTarget::Range(..))) {
                header = header.child(self.base_controls(t, p, cx));
            }
            header = header.child(
                btn("leave-compare", p, false)
                    .child("返回提交")
                    .on_click(cx.listener(|s, _, w, cx| s.leave_snapshot(w, cx))),
            );
        } else if let Some(c) = t.selected.and_then(|i| t.history.commits.get(i)) {
            header = if t.base.is_some() && !t.demo {
                header.child(self.snapshot_caption(t, &c.subject, p, cx))
            } else {
                if let Some(b) = t.base {
                    header = header
                        .child(badge(p, short(&t.history.commits[b].id).to_owned()))
                        .child("→");
                }
                header
                    .child(badge(p, short(&c.id).to_owned()))
                    .child(cut().flex_1().child(c.subject.clone()))
            };
            header = header
                .when_some(self.directory_filter(t, p, cx), |d, control| {
                    d.child(control)
                })
                .when(t.base.is_some() && !t.demo, |d| {
                    d.child(self.base_controls(t, p, cx))
                })
                .when(!t.demo, |d| {
                    d.child(
                        btn("details", p, t.detail_open)
                            .child(if t.detail_open {
                                "返回差异"
                            } else {
                                "详情"
                            })
                            .on_click(cx.listener(|s, _, w, cx| {
                                let t = &mut s.tabs[s.active];
                                t.show_details(!t.detail_open, &s.jobs);
                                s.focus.focus(w, cx);
                                cx.notify()
                            })),
                    )
                })
                .child(
                    btn("copy-message", p, false)
                        .child(draw(Glyph::Copy, 14.))
                        .aria_label("复制提交信息")
                        .tooltip(tip("复制提交信息", p))
                        .when(!slim, |d| d.child("复制提交信息"))
                        .on_click(cx.listener(|s, _, _, cx| {
                            let t = &s.tabs[s.active];
                            if let Some(c) = t.selected.and_then(|i| t.history.commits.get(i)) {
                                let text = if let Some(info) = t.details() {
                                    info.message.clone()
                                } else if c.body.trim().is_empty() {
                                    c.subject.clone()
                                } else {
                                    format!("{}\n\n{}", c.subject, c.body)
                                };
                                cx.write_to_clipboard(ClipboardItem::new_string(text));
                                s.notice = "已复制提交信息".into();
                                cx.notify()
                            }
                        })),
                );
        }
        if !comparing && t.window_target().is_some() {
            let hint = if self.settings.choices.classic_keys {
                "Ctrl+N"
            } else {
                "Ctrl+Shift+N"
            };
            header = header.child(
                btn("open-snapshot-window", p, false)
                    .px_1()
                    .child(draw(Glyph::OpenWindow, 15.))
                    .aria_label("在独立只读窗口打开所选版本")
                    .tooltip(tip(format!("在独立只读窗口打开所选版本   {hint}"), p))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.invoke(crate::navigation::Command::OpenSnapshot, w, cx)
                    })),
            );
        }
        if !t.show_local && !self.nav.zen && t.inspecting.is_none() {
            header = header.child(
                btn("history-focus", p, false)
                    .px_1()
                    .child(draw(Glyph::Down, 14.))
                    .aria_label("收起详情以展开提交图")
                    .tooltip(tip(
                        format!("收起详情以展开提交图   {}", self.history_focus_shortcut()),
                        p,
                    ))
                    .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::HistoryFocus, w, cx))),
            );
        }
        header = header.child(
            btn("diff-focus", p, self.nav.zen)
                .px_1()
                .child(draw(
                    if self.nav.zen {
                        Glyph::Restore
                    } else {
                        Glyph::Expand
                    },
                    15.,
                ))
                .aria_label("专注差异")
                .tooltip(tip("切换差异专注视图   Ctrl+Shift+D", p))
                .on_click(cx.listener(|s, _, w, cx| s.invoke(Command::Zen, w, cx))),
        );
        if t.showing_commit_details() {
            return col()
                .flex_1()
                .child(header)
                .child(self.commit_details_view(p, cx));
        }
        let files = self.change_panes(p, cx);
        let unified = self.settings.unified;
        let file = t.file.and_then(|i| t.files.get(i)).map_or_else(
            || {
                if t.demo {
                    "render.rs".into()
                } else {
                    String::new()
                }
            },
            |f| f.path.display().to_string(),
        );
        let mut diffbar = bar(p).gap_1().when(narrow, |d| d.px_1().text_size(px(12.)));
        // Keep both arrows in the same place across repeated clicks, even
        // when the next file has no history, no patch or an image preview.
        if !comparing && !t.demo && t.file.is_some() && t.files.len() > 1 {
            diffbar = diffbar
                .when(narrow, |d| d.gap_px())
                .child(self.adjacent_file_buttons(p, cx));
        }
        if !comparing
            && t.file.and_then(|i| t.files.get(i)).is_some_and(|file| {
                !file.is_conflicted()
                    && !file.is_untracked()
                    && (!t.show_local
                        || (file.index != 'A'
                            && t.repo.as_ref().is_some_and(|repo| repo.head.is_some())))
            })
        {
            for (blame, name) in [(false, "文件历史"), (true, "追溯")] {
                if blame && !t.file_allows_blame() {
                    continue;
                }
                diffbar = diffbar.child(
                    btn(name, p, t.inspecting == Some(blame))
                        .when(narrow, |d| {
                            d.px_1().child(draw(
                                if blame {
                                    Glyph::Changes
                                } else {
                                    Glyph::History
                                },
                                15.,
                            ))
                        })
                        .aria_label(name)
                        .tooltip(tip(name, p))
                        .on_click(cx.listener(move |s, _, w, cx| s.toggle_inspection(blame, w, cx)))
                        .when(!narrow, |d| d.child(name)),
                );
            }
        }
        // The history and blame controls stay at fixed coordinates when
        // late file data changes the right-hand badges between two frames.
        let file = if comparing {
            t.revision_reader_label().to_owned()
        } else {
            file
        };
        diffbar = diffbar.child(
            cut()
                .id("current-file")
                .flex_1()
                .when_some(t.file.filter(|_| !comparing), |d, index| {
                    probe::instrument(d.relative(), &("diff-current-file", index).into())
                })
                .tooltip(tip(file.clone(), p))
                .child(file),
        );
        if (!comparing || t.patch.is_some() || t.changing_context())
            && (t.file.is_some() || t.patch.is_some() || t.demo)
            && t.media.is_none()
            && t.paged.is_none()
            && t.inspecting.is_none()
        {
            let encoding = t.encoding;
            let owner = t.key(Scope::File);
            diffbar = diffbar.child(
                btn("encoding", p, encoding != DiffEncoding::Utf8)
                    .when(narrow, |d| d.px_1())
                    .child(match encoding {
                        DiffEncoding::Utf8 => "UTF-8",
                        DiffEncoding::Utf8Bom => "UTF-8 BOM",
                        DiffEncoding::Gb18030 => "GB18030",
                    })
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(t) = s.tabs.get_mut(s.active)
                            && t.key(Scope::File) == owner
                            && t.encoding == encoding
                        {
                            t.cycle_diff_encoding();
                            cx.notify();
                        }
                    })),
            );
            if let Some(doc) = &t.patch {
                diffbar = diffbar
                    .child(
                        div()
                            .text_color(rgb(p.green))
                            .child(format!("+{}", doc.additions())),
                    )
                    .child(
                        div()
                            .text_color(rgb(p.red))
                            .child(format!("−{}", doc.deletions())),
                    );
            }
            if t.file.is_some() {
                diffbar = diffbar.child(
                    btn("whitespace", p, t.options.ignore_whitespace)
                        .when(narrow, |d| d.px_1())
                        .tooltip(tip("忽略空白和空行", p))
                        .child(if narrow { "空白" } else { "忽略空白" })
                        .on_click(self.context_click(diff_view::ContextAction::Whitespace, cx)),
                );
            }
            for (mode, name) in [(true, "单栏"), (false, "双栏")] {
                diffbar = diffbar.child(
                    btn(name, p, mode == unified)
                        .when(narrow, |d| d.px_1())
                        .child(name)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.settings.unified = mode;
                            s.tabs[s.active].diff.switch_layout();
                            s.save();
                            cx.notify();
                        })),
                );
            }
        }
        let mut diff = col().flex_1().overflow_hidden().when(
            t.file.is_some() || t.patch.is_some() || t.inspecting.is_some() || t.demo,
            |column| column.child(diffbar),
        );
        if let Some(note) = t.file_revision_notice(p) {
            diff = diff.child(note);
        } else if t.inspecting.is_some() {
            diff = diff.child(self.inspection_view(p, cx));
        } else if t.paged.is_some() {
            if !t.reading_revision_file() && t.options != revgrove_git::DiffOptions::default() {
                diff = diff.child(self.context_status(p, cx));
            }
            diff = diff.child(self.paged_view(p, cx));
        } else if let Some(media) = &t.media {
            diff = diff.child(media.panel(p, cx));
        } else if t.patch.is_some() || t.changing_context() {
            diff = diff.child(self.diff_reader(p, cx));
        } else {
            if t.file.is_some() && t.options != revgrove_git::DiffOptions::default() {
                diff = diff.child(self.context_status(p, cx));
            }
            diff = diff.child(self.preview_notice(p, cx));
        }
        let view = col().flex_1().child(header);
        view.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .when(!self.settings.collapse_files && !self.nav.zen, |d| {
                    d.child(files).child(self.divider(3, p, cx))
                })
                .child(diff),
        )
    }
}
