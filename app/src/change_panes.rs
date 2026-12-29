//! The two worktree panes share a single porcelain result. Only the active
//! side materializes a file tree, patch and selection model. The other side
//! keeps indexes into that status snapshot for its virtual list.
use super::*;
use crate::glyph::{Glyph, glyph};
use revgrove_operations::BatchAction;

pub(crate) fn included(file: &Change, staged: bool) -> bool {
    if staged {
        file.index != ' ' && !file.is_untracked() && !file.is_conflicted()
    } else {
        file.worktree != ' ' || file.is_conflicted()
    }
}

#[derive(Default)]
pub(super) struct Other {
    indexes: Vec<usize>,
    scroll: UniformListScrollHandle,
}
impl ChangeListState {
    pub(crate) fn set_other(&mut self, changes: &[Change], active_staged: bool) {
        self.other.indexes = changes
            .iter()
            .enumerate()
            .filter(|(_, c)| included(c, !active_staged))
            .map(|(i, _)| i)
            .collect();
        self.other.scroll = UniformListScrollHandle::new();
    }
}
#[derive(Clone)]
struct MoveFile {
    owner: worker::Key,
    status: worker::Key,
    staged: bool,
    file: Change,
    selected: usize,
    p: Colors,
}
impl Render for MoveFile {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let caption = if self.selected > 1 {
            format!("{} 个文件", self.selected)
        } else {
            label(&self.file.path)
        };
        row()
            .h(px(32.))
            .max_w(px(314.))
            .bg(rgb(self.p.sel))
            .text_color(rgb(self.p.text))
            .px_3()
            .gap_2()
            .shadow_md()
            .rounded_md()
            .child(glyph(if self.staged {
                Glyph::Back
            } else {
                Glyph::Forward
            }))
            .child(cut().child(caption))
    }
}

impl Shell {
    fn can_drag_change(&self, t: &Tab) -> bool {
        t.show_local
            && !t.demo
            && !t.loading
            && !t.stale
            && t.dirty.is_none()
            && !t.status_pending
            && !self.actions.readonly
            && !self.actions.busy
            && !t.preview_locked()
            && !self.settings.choices.single_changes
            && self.can_open()
    }
    pub(super) fn change_draggable(
        &self,
        entry: Stateful<Div>,
        t: &Tab,
        file: &Change,
        staged: bool,
        active: bool,
        p: Colors,
    ) -> Stateful<Div> {
        if file.is_conflicted() || !self.can_drag_change(t) {
            return entry;
        }
        let selected = if active && staged == t.staged {
            t.change_list.selected_count().max(1)
        } else {
            1
        };
        let drag = MoveFile {
            owner: t.key(Scope::Detail),
            status: t.key(Scope::Status),
            staged,
            file: file.clone(),
            selected,
            p,
        };
        entry.on_drag(drag, |value, _, _, cx| cx.new(|_| value.clone()))
    }
    fn drop_change(
        &mut self,
        d: &MoveFile,
        destination: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        if self.overview
            || d.staged == destination
            || !self.can_drag_change(t)
            || t.key(Scope::Detail) != d.owner
            || t.key(Scope::Status) != d.status
            || !included(&d.file, d.staged)
            || !t.status.as_ref().is_some_and(|v| v.contains(&d.file))
        {
            return;
        }
        let changes = if d.selected > 1 {
            let selected = t.change_list.selected_changes(&t.files);
            if t.staged != d.staged || selected.len() != d.selected || !selected.contains(&d.file) {
                return;
            }
            selected
        } else {
            vec![d.file.clone()]
        };
        if changes.iter().any(Change::is_conflicted) {
            return;
        }
        let action = if destination {
            BatchAction::Stage
        } else {
            BatchAction::Unstage
        };
        trace(
            self.startup,
            if destination {
                "drop-stage-preview"
            } else {
                "drop-unstage-preview"
            },
        );
        self.start_plan(plans::Intent::Batch(action, changes), w, cx);
    }
    fn pane_drop(&self, body: Div, staged: bool, p: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let key = if staged {
            "pane-index"
        } else {
            "pane-worktree"
        };
        let pane = probe::instrument(body.id(key), &key.into());
        if !self.can_drag_change(&self.tabs[self.active]) {
            return pane;
        }
        pane.drag_over::<MoveFile>(move |style, d, _, _| {
            if d.staged != staged {
                style.bg(rgb(p.sel)).border_1().border_color(rgb(p.accent))
            } else {
                style
            }
        })
        .on_drop(cx.listener(move |s, d: &MoveFile, w, cx| {
            cx.stop_propagation();
            s.drop_change(d, staged, w, cx)
        }))
    }

    fn opposite_row(
        &self,
        t: &Tab,
        index: usize,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let data = &t.change_list.other;
        let file = t.status.as_ref()?.get(*data.indexes.get(index)?)?;
        let staged = !t.staged;
        let (letter, kind, color) = status(file, true, staged, p);
        let title = label(&file.path);
        let path = file.path.clone();
        let owner = t.key(Scope::Detail);
        let entry = btn(("other-file", index), p, false)
            .h(px(HEIGHT))
            .w_full()
            .min_w_0()
            .rounded_none()
            .px_1()
            .gap_1()
            .text_size(p.font(12.))
            .child(
                div()
                    .w(px(18.))
                    .text_center()
                    .font_family("Consolas")
                    .text_color(rgb(color))
                    .child(letter),
            )
            .child(icon(file_icon(&path)).text_color(rgb(p.dim)))
            .child(cut().child(title))
            .when_some(
                path.parent().filter(|p| !p.as_os_str().is_empty()),
                |d, parent| {
                    d.child(
                        cut()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child(parent.display().to_string()),
                    )
                },
            )
            .tooltip(tip(format!("{kind}\n{}", path_label(t, &path)), p))
            .on_click(cx.listener(move |s, _, w, cx| {
                let Some(t) = s.tabs.get_mut(s.active) else {
                    return;
                };
                if !t.show_local || t.key(Scope::Detail) != owner || staged == t.staged {
                    return;
                }
                t.local_path(staged, Some(path.clone()), &s.jobs);
                t.change_list.focus(cx).focus(w, cx);
                trace(
                    s.startup,
                    if staged {
                        "side-index"
                    } else {
                        "side-worktree"
                    },
                );
                cx.notify()
            }));
        Some(self.change_draggable(entry, t, file, staged, false, p))
    }
    fn opposite(&self, t: &Tab, p: Colors, cx: &Context<Self>) -> Div {
        let staged = !t.staged;
        let index = &t.change_list.other;
        let count = index.indexes.len();
        let owner = t.key(Scope::Detail);
        let title = if staged { "已暂存" } else { "未暂存" };
        let mut pane = col().size_full().child(
            bar(p)
                .gap_1()
                .px_1()
                .child(
                    btn("side-activate", p, false)
                        .child(title)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(t) = s
                                .tabs
                                .get_mut(s.active)
                                .filter(|t| t.key(Scope::Detail) == owner && t.show_local)
                            {
                                t.local(staged, &s.jobs);
                                t.change_list.focus(cx).focus(w, cx);
                                cx.notify()
                            }
                        })),
                )
                .child(badge(p, count.to_string()))
                .child(div().flex_1())
                .child(
                    btn("changes-compact", p, false)
                        .px_1()
                        .child(glyph(Glyph::Restore))
                        .tooltip(tip("切换为单列表，可在设置中恢复双列表", p))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.settings.choices.single_changes = true;
                            s.save();
                            cx.notify()
                        })),
                ),
        );
        if count == 0 {
            return pane.child(
                col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_size(p.font(12.))
                    .text_color(rgb(p.dim))
                    .child(if !self.can_drag_change(t) {
                        "没有文件"
                    } else if staged {
                        "拖到这里预览暂存"
                    } else {
                        "拖到这里预览取消暂存"
                    }),
            );
        }
        let list = uniform_list(
            ("other-changes", t.id as usize),
            count,
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                let Some(t) = s
                    .tabs
                    .get(s.active)
                    .filter(|t| t.key(Scope::Detail) == owner)
                else {
                    return vec![];
                };
                range
                    .filter_map(|i| s.opposite_row(t, i, p, cx))
                    .collect::<Vec<_>>()
            }),
        );
        pane = pane.child(scroll_list("other-rail", list, &index.scroll, p, cx));
        pane
    }
    pub(crate) fn change_panes(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let active = self.change_files(p, cx);
        if !t.show_local || self.settings.choices.single_changes {
            return active;
        }
        let mut column = col()
            .flex_shrink_0()
            .w(px(self.nav.panels.files))
            .h_full()
            .overflow_hidden();
        let mut primary = Some(active);
        for staged in [false, true] {
            let body = if staged == t.staged {
                primary.take().unwrap()
            } else {
                self.opposite(t, p, cx)
            };
            column = column.child(
                self.pane_drop(
                    col()
                        .flex_1()
                        .overflow_hidden()
                        .when(staged, |pane| pane.border_t_1().border_color(rgb(p.line)))
                        .child(body.h_full()),
                    staged,
                    p,
                    cx,
                ),
            );
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, included};
    #[test]
    fn mixed_paths_appear_on_both_sides_conflicts_stay_in_worktree() {
        for (index, worktree, a, b) in [
            ('M', 'M', true, true),
            (' ', 'D', true, false),
            ('R', ' ', false, true),
            ('?', '?', true, false),
            ('U', 'U', true, false),
            ('A', 'A', true, false),
        ] {
            let f = Change {
                path: "nested/双侧".into(),
                old_path: None,
                index,
                worktree,
            };
            assert_eq!((included(&f, false), included(&f, true)), (a, b));
        }
    }
}
