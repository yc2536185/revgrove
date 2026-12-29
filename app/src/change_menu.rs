//! Context actions always target the row or selection captured on right-click.
//! Any status refresh or change in file generation invalidates the menu.
use super::*;
use crate::glyph::{Glyph, draw};
use revgrove_operations::BatchAction;

#[path = "explorer_file.rs"]
mod explorer;

pub struct FileMenu {
    position: Point<Pixels>,
    file_key: worker::Key,
    explorer: Option<Arc<explorer::ChangeRow>>,
    reader: Option<diff_view::ReaderMenu>,
    selected: usize,
    folder: bool,
    current: Option<Action>,
    scroll: ScrollHandle,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    CopyText,
    FindSelection,
    CopyPatch,
    FullLines,
    CurrentChange,
    SelectVisible,
    Stage,
    History,
    Blame,
    Ignore,
    AssumeUnchanged,
    Discard,
    MoveUntracked,
    Conflict,
    Patch,
    Explorer,
    Editor,
    CompareTool,
    Custom,
    Path,
    Absolute,
    Name,
}
impl Action {
    fn info(self, staged: bool, classic: bool) -> (&'static str, &'static str, Glyph) {
        match self {
            Self::CopyText => ("diff-copy-text", "复制正文   Ctrl+C", Glyph::Copy),
            Self::FindSelection => (
                "diff-find-selection",
                if classic {
                    "查找所选文字   Ctrl+F"
                } else {
                    "查找所选文字   Ctrl+Shift+F"
                },
                Glyph::Search,
            ),
            Self::CopyPatch => ("diff-copy-patch", "复制为补丁…", Glyph::File),
            Self::FullLines => ("diff-full-lines", "扩展到完整行", Glyph::Expand),
            Self::CurrentChange => ("diff-select-change", "选中此处变化", Glyph::Changes),
            Self::SelectVisible => (
                "diff-select-visible",
                "全选本栏可见源码   Ctrl+A",
                Glyph::Expand,
            ),
            Self::Stage => (
                "file-stage",
                if staged {
                    "取消暂存…"
                } else {
                    "暂存修改…"
                },
                Glyph::Check,
            ),
            Self::History => ("file-history", "查看文件历史", Glyph::History),
            Self::Blame => ("file-blame", "逐行追溯", Glyph::Changes),
            Self::Ignore => ("ignore-local", "仅在此仓库忽略…", Glyph::Filter),
            Self::AssumeUnchanged => ("file-assume", "假定此文件未修改…", Glyph::Warning),
            Self::Discard => ("file-discard", "丢弃未暂存修改…", Glyph::Restore),
            Self::MoveUntracked => ("file-move-untracked", "移出到本地恢复点…", Glyph::Restore),
            Self::Conflict => ("file-conflict", "检查冲突", Glyph::Merge),
            Self::Patch => ("file-patch", "补丁工具…", Glyph::File),
            Self::Custom => ("file-custom", "针对此文件运行动作…", Glyph::Terminal),
            Self::Editor => ("file-editor", "编辑工作区文件", Glyph::Edit),
            Self::CompareTool => ("file-external-diff", "外部对照临时副本…", Glyph::Split),
            Self::Explorer => ("file-reveal", "在资源管理器中定位", Glyph::Folder),
            Self::Path => ("copy-relative", "复制相对路径", Glyph::Copy),
            Self::Absolute => ("copy-absolute", "复制完整路径", Glyph::Copy),
            Self::Name => ("copy-basename", "复制文件名", Glyph::Copy),
        }
    }
}
impl FileMenu {
    fn valid(&self, t: &Tab) -> bool {
        self.file_key == t.key(Scope::File)
            && match &self.reader {
                Some(snapshot) => snapshot.valid(t),
                None => self.selected == t.change_list.selected_count() && self.selected > 0,
            }
    }
    fn items(&self, t: &Tab, writable: bool) -> Vec<Action> {
        if !self.valid(t) {
            return vec![];
        }
        let mut list = Vec::new();
        let single = self.selected == 1;
        let entry = t.file.and_then(|i| t.files.get(i));
        if let Some(snapshot) = &self.reader {
            list.push(Action::CopyText);
            if snapshot.can_find {
                list.push(Action::FindSelection);
            }
            if snapshot.patch.is_some() {
                list.push(Action::CopyPatch);
            }
            if snapshot.lines.is_some() {
                list.push(Action::FullLines);
            }
            if snapshot.edit.is_some() {
                list.push(Action::CurrentChange);
            }
            list.push(Action::SelectVisible);
            if !t.comparing_file_revisions()
                && entry.is_some_and(|file| {
                    !file.is_conflicted()
                        && !file.is_untracked()
                        && (!t.show_local
                            || (file.index != 'A'
                                && t.repo.as_ref().is_some_and(|r| r.head.is_some())))
                })
            {
                list.push(Action::History);
                if t.file_allows_blame() {
                    list.push(Action::Blame);
                }
            }
            return list;
        }
        if let Some(file) = entry.filter(|_| single) {
            if file.is_conflicted() {
                list.push(Action::Conflict)
            } else {
                if t.show_local && writable {
                    if file.is_untracked() {
                        list.push(Action::Ignore);
                        if !self.folder
                            && !t.staged
                            && !t.preview_locked()
                            && t.change_list.selected_untracked(&t.files).is_some()
                        {
                            list.push(Action::MoveUntracked)
                        }
                    }
                    if !t.staged
                        && file.index == ' '
                        && file.worktree == 'M'
                        && file.old_path.is_none()
                        && !t.preview_locked()
                    {
                        list.push(Action::AssumeUnchanged)
                    }
                    if (t.patch.is_some() || t.media.is_some() || t.paged.is_some())
                        && !t.preview_locked()
                    {
                        list.push(Action::Stage);
                        if !t.staged && !file.is_untracked() {
                            list.push(Action::Discard)
                        }
                    }
                }
                if !file.is_untracked()
                    && (!t.show_local
                        || (file.index != 'A' && t.repo.as_ref().is_some_and(|r| r.head.is_some())))
                {
                    list.push(Action::History);
                    if t.file_allows_blame() {
                        list.push(Action::Blame)
                    }
                }
            }
            if writable && !t.demo {
                if t.show_local && file.worktree != 'D' && file.index != 'D' {
                    list.extend([Action::Editor, Action::Custom])
                }
                if !file.is_conflicted() && !t.preview_locked() {
                    list.push(Action::CompareTool)
                }
            }
            list.push(Action::Explorer);
        } else if writable && t.show_local && !t.preview_locked() {
            list.push(Action::Stage);
            if !t.staged {
                if !self.folder && t.change_list.selected_untracked(&t.files).is_some() {
                    list.push(Action::MoveUntracked)
                } else {
                    list.push(Action::Discard)
                }
            }
        }
        if !t.comparing_file_revisions() && !entry.is_some_and(Change::is_conflicted) {
            list.push(Action::Patch)
        }
        list.extend([Action::Path, Action::Absolute]);
        if single {
            list.push(Action::Name)
        }
        list
    }
}
impl Shell {
    pub(crate) fn show_reader_menu(
        &mut self,
        at: Option<(revgrove_diff::Side, revgrove_diff::TextPoint)>,
        position: Option<Point<Pixels>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open() || self.overview {
            return;
        }
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(snapshot) = t.reader_menu(at) else {
            return;
        };
        let position = position.unwrap_or_else(|| {
            let rect = t.diff_scroll.0.borrow().base_handle.bounds();
            point(rect.left() + px(12.), rect.top() + px(8.))
        });
        self.file_menu = Some(FileMenu {
            position,
            file_key: t.key(Scope::File),
            explorer: None,
            reader: Some(snapshot),
            selected: 1,
            folder: false,
            current: None,
            scroll: ScrollHandle::new(),
        });
        self.focus.focus(w, cx);
        trace(self.startup, "diff-menu");
        cx.notify();
    }

    pub(super) fn show_change_menu(
        &mut self,
        row: usize,
        position: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(item) = t.change_list.model.item(row) else {
            return;
        };
        let folder = item.kind == Item::Folder;
        // An initially focused file is not an explicit selection. Re-reading
        // that same row here would drop its comparison just by opening a menu.
        let same_comparison = t.comparing_file_revisions()
            && matches!(item.kind, Item::File(source) if t.file == Some(source));
        if item.selected == 0
            || item.total != item.selected
            || (!folder
                && t.change_list.selected_count() == 1
                && !same_comparison
                && !t.change_list.model.explicit_files())
        {
            self.select_change(row, Pick::default(), w, cx)
        }
        let t = &self.tabs[self.active];
        let selected = t.change_list.selected_count();
        if selected == 0 {
            return;
        }
        t.change_list.focus(cx).focus(w, cx);
        self.menu = None;
        self.nav.tab_menu = None;
        self.file_menu = Some(FileMenu {
            position,
            file_key: t.key(Scope::File),
            explorer: explorer::ChangeRow::capture(t),
            reader: None,
            selected,
            folder,
            current: None,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }
    fn invoke_file_action(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.file_menu.take() else {
            return;
        };
        cx.notify();
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        if !menu
            .items(t, !self.actions.readonly && !self.actions.busy)
            .contains(&action)
        {
            if action == Action::Explorer {
                self.reject_location(explorer::STALE, cx);
            }
            return;
        }
        let path = t.file.and_then(|i| t.files.get(i)).map(|f| f.path.clone());
        match action {
            Action::CopyText => self.copy_selection(cx),
            Action::FindSelection => self.find_selected_text(w, cx),
            Action::CopyPatch => {
                if let Some((a, b)) = menu.reader.and_then(|r| r.patch) {
                    self.review_reader_patch(a..=b, w, cx);
                }
            }
            Action::FullLines | Action::CurrentChange => {
                if let Some(selection) = menu.reader.and_then(|r| {
                    if action == Action::FullLines {
                        r.lines
                    } else {
                        r.edit
                    }
                }) {
                    self.tabs[self.active].choose_reader_range(selection);
                    trace(self.startup, "diff-menu-selection");
                }
            }
            Action::SelectVisible => {
                self.tabs[self.active].select_visible_source(self.settings.unified, self.startup);
            }
            Action::Stage if menu.selected > 1 => {
                let action = if t.staged {
                    BatchAction::Unstage
                } else {
                    BatchAction::Stage
                };
                let selected = t.change_list.selected_changes(&t.files);
                self.start_plan(plans::Intent::Batch(action, selected), w, cx)
            }
            Action::Stage => self.dialog(actions::Op::File, w, cx),
            Action::History => self.toggle_inspection(false, w, cx),
            Action::Blame => self.toggle_inspection(true, w, cx),
            Action::Discard => {
                self.recovery_open = true;
                self.focus.focus(w, cx);
            }
            Action::MoveUntracked => {
                if let Some(selected) = t.change_list.selected_untracked(&t.files) {
                    self.start_plan(plans::Intent::MoveUntracked(selected), w, cx);
                }
            }
            Action::Patch => self.open_patch_dialog(None, w, cx),
            Action::Path | Action::Absolute => {
                self.copy_change_paths(action == Action::Absolute, cx)
            }
            Action::Ignore => {
                if let Some(p) = path {
                    self.open_local_ignore(&p, w, cx)
                }
            }
            Action::AssumeUnchanged => {
                if let Some(change) = t.file.and_then(|i| t.files.get(i)).cloned() {
                    self.start_plan(
                        plans::Intent::IndexFlag(revgrove_operations::FlagAction::Assume(change)),
                        w,
                        cx,
                    )
                }
            }
            Action::Custom => {
                if let Some(file) = path {
                    self.open_custom(crate::custom_action::Target::File(file), w, cx)
                }
            }
            Action::Editor => self.external_file(crate::programs::Kind::Editor, w, cx),
            Action::CompareTool => self.external_file(crate::programs::Kind::Compare, w, cx),
            Action::Explorer => self.locate_change_file(menu.explorer, cx),
            Action::Conflict => {
                if let Some(p) = path {
                    self.inspect_conflict(p, w, cx)
                }
            }
            Action::Name => {
                if let Some(name) = path.as_deref().and_then(|p| p.file_name()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        name.to_string_lossy().into_owned(),
                    ));
                    self.notice = "已复制文件名".into()
                }
            }
        }
    }
    pub fn file_menu_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(t) = self.tabs.get(self.active) else {
            return false;
        };
        let key = &ev.keystroke;
        let Some(menu) = self.file_menu.as_mut() else {
            if key.key == "f10"
                && key.modifiers.shift
                && t.change_list.focus(cx).is_focused(w)
                && let Some(n) = t.change_list.model.cursor
            {
                self.show_change_menu(
                    n,
                    point(
                        px(self.nav.width - self.nav.panels.reader),
                        w.viewport_size().height * 0.6,
                    ),
                    w,
                    cx,
                );
                return true;
            }
            return false;
        };
        let items = menu.items(t, !self.actions.readonly && !self.actions.busy);
        let count = items.len();
        if count == 0 {
            self.file_menu = None;
            return false;
        }
        let pos = menu
            .current
            .and_then(|v| items.iter().position(|i| *i == v));
        match key.key.as_str() {
            "escape" => self.file_menu = None,
            "up" | "down" | "tab" | "home" | "end" => {
                let n = match key.key.as_str() {
                    "home" => 0,
                    "end" => count - 1,
                    "up" => (pos.unwrap_or(0) + count - 1) % count,
                    "tab" if key.modifiers.shift => (pos.unwrap_or(0) + count - 1) % count,
                    _ => (pos.unwrap_or(count - 1) + 1) % count,
                };
                menu.current = Some(items[n]);
                menu.scroll.scroll_to_item(n)
            }
            "enter" if !ev.is_held => {
                if let Some(i) = pos {
                    self.invoke_file_action(items[i], w, cx)
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }
    pub fn file_popup(&mut self, p: Colors, w: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let menu = self.file_menu.as_ref()?;
        let t = self.tabs.get(self.active)?;
        let entries = menu.items(t, !self.actions.readonly && !self.actions.busy);
        if entries.is_empty() {
            self.file_menu = None;
            return None;
        }
        let title = if let Some(reader) = &menu.reader {
            reader.title().to_owned()
        } else if menu.selected == 1 {
            t.file
                .and_then(|i| t.files.get(i))
                .map(|f| f.path.display().to_string())
                .unwrap_or_default()
        } else {
            format!("已选择 {} 个文件", menu.selected)
        };
        let mut list = col()
            .id(SharedString::from(format!(
                "file-command-list-{}-{}-{}",
                t.id, t.visited, menu.file_key.2
            )))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll);
        let height = px(52. + entries.len() as f32 * 30.).min(w.viewport_size().height - px(12.));
        for action in entries {
            let (id, label, symbol) =
                action.info(t.staged, self.settings.choices.classic_keys && !t.demo);
            let find_origin = menu
                .reader
                .as_ref()
                .filter(|_| action == Action::FindSelection)
                .cloned();
            let origin = menu
                .explorer
                .as_ref()
                .filter(|_| action == Action::Explorer)
                .cloned();
            list = list.child(
                btn(id, p, menu.current == Some(action))
                    .gap_3()
                    .h(px(30.))
                    .child(draw(symbol, 15.).text_color(rgb(p.dim)))
                    .child(label)
                    .when(action == Action::Discard, |d| d.text_color(rgb(p.red)))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(origin) = &find_origin
                            && !s.tabs.get(s.active).is_some_and(|t| origin.valid(t))
                        {
                            return;
                        }
                        if let Some(row) = &origin
                            && !s
                                .file_menu
                                .as_ref()
                                .and_then(|m| m.explorer.as_ref())
                                .is_some_and(|active| Arc::ptr_eq(active, row))
                        {
                            return s.reject_location(explorer::STALE, cx);
                        }
                        s.invoke_file_action(action, w, cx)
                    })),
            );
        }
        let width = px(260.);
        let panel = col()
            .absolute()
            .w(width)
            .max_h(height)
            .left(
                menu.position
                    .x
                    .min(w.viewport_size().width - width - px(6.))
                    .max(px(4.)),
            )
            .top(
                menu.position
                    .y
                    .min(w.viewport_size().height - height - px(6.))
                    .max(px(4.)),
            )
            .p_1()
            .rounded_md()
            .shadow_lg()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .child(
                cut()
                    .px_2()
                    .py_2()
                    .text_size(px(12.))
                    .flex_shrink_0()
                    .text_color(rgb(p.dim))
                    .child(title),
            )
            .child(list)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|s, _, _, cx| {
                        s.file_menu = None;
                        cx.notify()
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|s, _, _, cx| {
                        s.file_menu = None;
                        cx.notify()
                    }),
                )
                .child(panel)
                .into_any_element(),
        )
    }
}
