//! One immutable commit or one explicit multi-selection. A multi-selection
//! never falls back to the previous single-commit target, even if empty.
use super::*;
use crate::{
    glyph::{Glyph, glyph},
    history::{CopyFormat, HistoryFrame},
    plans::Intent,
    ui::*,
};
use revgrove_operations::sequence::Action;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Copy(CopyFormat),
    CopyMessage,
    Inspect,
    Relations,
    Browse,
    Mail,
    Bisect,
    Compare,
    Head,
    Parent,
    Branch,
    Detach,
    Tag,
    Worktree,
    Publish,
    Custom,
    Merge,
    Rebase,
    InteractiveRebase,
    CherryPick,
    Revert,
    Reset,
}
impl Command {
    fn entry(self) -> (&'static str, &'static str, Glyph, u8) {
        use Command::*;
        match self {
            Inspect => ("commit-info", "查看提交详情", Glyph::History, 0),
            Relations => ("commit-relations", "查看父子提交与引用", Glyph::Merge, 0),
            Browse => ("commit-browse", "浏览此提交的文件", Glyph::Folder, 0),
            Mail => ("commit-mail", "导出邮件补丁…", Glyph::File, 0),
            Bisect => ("bisect-commit", "二分定位回归…", Glyph::Search, 0),
            Parent => ("commit-parent", "定位第一父提交", Glyph::Back, 0),
            Compare => ("compare", "与已选提交比较", Glyph::Split, 0),
            Head => ("commit-head", "与当前 HEAD 比较", Glyph::Changes, 0),
            Branch => ("commit-branch", "在此创建分支…", Glyph::Branch, 1),
            Detach => ("commit-detach", "分离检出此提交…", Glyph::Branch, 1),
            Tag => ("commit-tag", "创建标签…", Glyph::Tag, 1),
            Worktree => ("commit-worktree", "从此处新建工作树…", Glyph::Worktree, 1),
            Custom => ("commit-custom", "针对此提交运行动作…", Glyph::Terminal, 1),
            Publish => ("commit-publish", "发布为新远程分支…", Glyph::Push, 1),
            Merge => ("commit-merge", "合并到当前分支…", Glyph::Merge, 2),
            Rebase => ("commit-rebase", "将当前分支变基到此处…", Glyph::Layers, 2),
            InteractiveRebase => ("interactive-rebase", "从此处交互式变基…", Glyph::Layers, 2),
            CherryPick => ("commit-pick", "拣选到当前分支…", Glyph::Add, 2),
            Revert => ("commit-revert", "还原此提交的更改…", Glyph::Restore, 2),
            Reset => ("reset-commit", "重置当前分支到此处…", Glyph::Warning, 2),
            Copy(CopyFormat::Id) => ("copy-id", "复制完整提交 ID", Glyph::Copy, 3),
            Copy(CopyFormat::IdSubject) => {
                ("copy-id-subject", "复制 10 位 ID 和摘要", Glyph::Copy, 3)
            }
            Copy(CopyFormat::Subject) => ("copy-subject", "复制摘要", Glyph::Copy, 3),
            CopyMessage => ("copy-commit-message", "复制完整提交说明", Glyph::Copy, 3),
        }
    }
}

const COPY_ACTIONS: [Command; 3] = [
    Command::Copy(CopyFormat::Id),
    Command::Copy(CopyFormat::IdSubject),
    Command::Copy(CopyFormat::Subject),
];

enum Target {
    Single { row: usize, oid: String },
    Marked(usize),
}

pub struct Menu {
    serial: usize,
    frame: HistoryFrame,
    target: Target,
    point: Point<Pixels>,
    actions: Vec<Command>,
    current: Option<usize>,
    scroll: ScrollHandle,
}

impl Menu {
    fn new(t: &Tab, clicked: Option<usize>, pos: Point<Pixels>, write: bool) -> Option<Self> {
        let frame = t.history_frame();
        if !t.accepts_history_frame(frame) {
            return None;
        }
        let (target, actions) = if let Some(rows) = t.marked_rows() {
            if rows.is_empty() || clicked.is_some_and(|i| rows.binary_search(&i).is_err()) {
                return None;
            }
            (Target::Marked(rows.len()), COPY_ACTIONS.to_vec())
        } else {
            let row = clicked.or(t.selected)?;
            t.visible.binary_search(&row).ok()?;
            let oid = t.history.commits.get(row)?.id.clone();
            (Target::Single { row, oid }, choices(t, row, write))
        };
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Some(Self {
            serial: NEXT.fetch_add(1, Ordering::Relaxed),
            frame,
            target,
            point: pos,
            actions,
            current: None,
            scroll: ScrollHandle::new(),
        })
    }

    fn current_for(&self, t: &Tab) -> bool {
        t.accepts_history_frame(self.frame)
            && match &self.target {
                Target::Single { row, oid } => {
                    t.marked_rows().is_none()
                        && t.visible.binary_search(row).is_ok()
                        && t.history.commits.get(*row).is_some_and(|c| c.id == *oid)
                }
                Target::Marked(count) => t.marked_rows().is_some_and(|rows| rows.len() == *count),
            }
    }

    fn allows(&self, t: &Tab, cmd: Command, write: bool) -> bool {
        self.current_for(t)
            && self.actions.contains(&cmd)
            && match &self.target {
                Target::Single { row, .. } => choices(t, *row, write).contains(&cmd),
                Target::Marked(_) => COPY_ACTIONS.contains(&cmd),
            }
    }
}
fn choices(t: &Tab, index: usize, write: bool) -> Vec<Command> {
    use Command::*;
    let Some(commit) = t.history.commits.get(index) else {
        return vec![];
    };
    let mut items = if t.demo { vec![] } else { vec![Inspect] };
    if let Some(repo) = &t.repo {
        let same = repo.head.as_ref() == Some(&commit.id);
        items.push(Relations);
        if !repo.bare {
            items.push(Browse)
        }
        if write && commit.parents.len() <= 1 {
            items.push(Mail);
        }
        if repo.head.is_some() {
            items.push(Bisect);
        }
        if !commit.parents.is_empty() {
            items.push(Parent)
        }
        if t.selected.is_some_and(|i| i != index) {
            items.push(Compare)
        }
        if !same && repo.head.is_some() {
            items.push(Head)
        }
        if write && !repo.bare {
            items.extend([Branch, Tag, Worktree, Publish, Custom]);
            if repo.head.is_some() && (!same || repo.branch.is_some()) {
                items.push(Detach);
            }
            if repo.head.is_some() && repo.branch.is_some() {
                if !same {
                    items.extend([Merge, Rebase, InteractiveRebase, Reset]);
                    if commit.parents.len() <= 1 {
                        items.push(CherryPick)
                    }
                }
                if commit.parents.len() <= 1 {
                    items.push(Revert)
                }
            }
        }
    }
    items.extend(COPY_ACTIONS);
    items.push(CopyMessage);
    items
}
impl Shell {
    pub(crate) fn open_commit_menu(
        &mut self,
        frame: HistoryFrame,
        clicked: Option<usize>,
        pos: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_history_frame(frame) || self.search.read(cx).is_composing() {
            return;
        }
        let Some(menu) = Menu::new(
            &self.tabs[self.active],
            clicked,
            pos,
            !self.actions.busy && !self.actions.readonly,
        ) else {
            return;
        };
        self.close_history_menu();
        self.menu = Some(menu);
        self.focus.focus(w, cx);
        cx.notify()
    }

    pub(crate) fn copy_history_rows(
        &mut self,
        frame: HistoryFrame,
        single: Option<usize>,
        format: CopyFormat,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_history_frame(frame) {
            return;
        }
        let t = &self.tabs[self.active];
        let rows = match (single.as_ref(), t.marked_rows()) {
            (Some(row), None) => std::slice::from_ref(row),
            (None, Some(rows)) => rows,
            _ => return,
        };
        self.notice = match t.history_copy_text(rows, format) {
            Ok(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                format!("已按列表顺序复制 {} 条提交", rows.len())
            }
            Err(message) => message.into(),
        };
        cx.notify();
    }

    fn invoke_commit(
        &mut self,
        serial: usize,
        cmd: Command,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu.as_ref().is_none_or(|m| m.serial != serial) {
            return;
        }
        let Some(menu) = self.menu.take() else { return };
        cx.notify();
        if !self.can_open() || self.overview {
            return;
        }
        let write = !self.actions.busy && !self.actions.readonly;
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| menu.allows(t, cmd, write))
        else {
            return;
        };
        if let Command::Copy(format) = cmd {
            let single = match menu.target {
                Target::Single { row, .. } => Some(row),
                Target::Marked(_) => None,
            };
            self.copy_history_rows(menu.frame, single, format, cx);
            return;
        }
        let Target::Single { row, oid: id } = menu.target else {
            return;
        };
        let commit = t.history.commits[row].clone();
        let sequence = |action| Intent::Sequence(action);
        use Command::*;
        match cmd {
            Copy(_) => unreachable!(),
            CopyMessage => {
                let value = if commit.body.trim().is_empty() {
                    commit.subject.clone()
                } else {
                    format!("{}\n\n{}", commit.subject, commit.body)
                };
                cx.write_to_clipboard(ClipboardItem::new_string(value));
                self.notice = "已复制到剪贴板".into();
            }
            Inspect => {
                t.history_only = false;
                if !t.show_local
                    && t.selected == Some(row)
                    && t.custom_compare.is_none()
                    && t.base.is_none()
                {
                    t.show_details(true, &self.jobs);
                } else {
                    t.detail_open = true;
                    t.visit_commit(row, false, &self.jobs);
                }
            }
            Relations => self.open_relations(id, w, cx),
            Browse => self.open_revision(id, w, cx),
            Mail => self.open_mail_patch(vec![commit], w, cx),
            Bisect => self.open_bisect(id, w, cx),
            Compare => t.visit_commit(row, true, &self.jobs),
            Head => self.ui_compare_head(id.clone(), short(&id).into(), w, cx),
            Parent => {
                if let Some(oid) = commit.parents.first() {
                    self.jump(oid, w, cx)
                }
            }
            Branch => self.start_plan(Intent::CreateBranch(id), w, cx),
            Detach => self.start_plan(
                Intent::Checkout(revgrove_operations::CheckoutAction::Detach(id)),
                w,
                cx,
            ),
            Tag => self.start_plan(Intent::Tag(id), w, cx),
            Worktree => self.start_tree(Some(id), w, cx),
            Publish => self.publish_commit(id, w, cx),
            Custom => self.open_custom(crate::custom_action::Target::Commit(id), w, cx),
            Merge => self.start_plan(sequence(Action::Merge(id)), w, cx),
            Rebase => self.start_plan(sequence(Action::Rebase(id)), w, cx),
            InteractiveRebase => self.open_interactive_rebase(id, w, cx),
            CherryPick => self.start_plan(sequence(Action::CherryPick(id)), w, cx),
            Revert => self.start_plan(sequence(Action::Revert(id)), w, cx),
            Reset => self.open_reset(id, w, cx),
        }
    }
    pub fn commit_menu_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let k = &e.keystroke;
        let Some(m) = &mut self.menu else {
            if k.modifiers.shift
                && k.key == "f10"
                && self.focus.is_focused(w)
                && self.can_open()
                && !self.overview
                && let Some(t) = self.tabs.get(self.active).filter(|t| {
                    !t.show_local && (t.marked_rows().is_some() || t.selected.is_some())
                })
            {
                if !e.is_held {
                    self.open_commit_menu(
                        t.history_frame(),
                        None,
                        point(w.viewport_size().width * 0.45, px(130.)),
                        w,
                        cx,
                    );
                }
                return true;
            }
            return false;
        };
        if self.tabs.get(self.active).is_none_or(|t| !m.current_for(t)) {
            self.menu = None;
            cx.notify();
            return true;
        }
        let serial = m.serial;
        let n = m.actions.len();
        match k.key.as_str() {
            "escape" => self.menu = None,
            "up" | "down" | "tab" | "home" | "end" if n > 0 => {
                let i = match k.key.as_str() {
                    "home" => 0,
                    "end" => n - 1,
                    "up" => (m.current.unwrap_or(0) + n - 1) % n,
                    "tab" if k.modifiers.shift => (m.current.unwrap_or(0) + n - 1) % n,
                    _ => (m.current.unwrap_or(n - 1) + 1) % n,
                };
                m.current = Some(i);
                m.scroll.scroll_to_item(i);
            }
            "enter" if !e.is_held => {
                if let Some(cmd) = m.current.and_then(|i| m.actions.get(i)).copied() {
                    self.invoke_commit(serial, cmd, w, cx);
                }
            }
            "c" if k.modifiers.control && !e.is_held && matches!(m.target, Target::Marked(_)) => {
                self.invoke_commit(serial, Command::Copy(CopyFormat::Id), w, cx);
            }
            _ => {}
        }
        cx.notify();
        true
    }
    pub fn commit_popup(
        &mut self,
        p: Colors,
        w: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let m = self.menu.as_ref()?;
        let Some(t) = self
            .tabs
            .get(self.active)
            .filter(|t| !self.overview && m.current_for(t))
        else {
            self.menu = None;
            return None;
        };
        let serial = m.serial;
        let (badge_text, subtitle, title) = match &m.target {
            Target::Single { row, oid } => {
                let commit = t.history.commits.get(*row)?;
                (
                    short(oid).to_owned(),
                    commit.author.clone(),
                    commit.subject.clone(),
                )
            }
            Target::Marked(n) => (
                format!("已选 {n} 项"),
                "按列表顺序".to_owned(),
                "每条提交一行 · Ctrl+C 复制完整 ID".to_owned(),
            ),
        };
        let view = w.viewport_size();
        let height = (px(69.) + px(29.) * m.actions.len() as f32).min(view.height - px(16.));
        let width = px(275.).min(view.width - px(16.));
        let mut list = col()
            .id("commit-command-list")
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&m.scroll);
        let mut prev = 0;
        for (index, cmd) in m.actions.iter().copied().enumerate() {
            let (id, name, symbol, group) = cmd.entry();
            let selected = m.current == Some(index);
            let mut item = btn(id, p, selected)
                .h(px(29.))
                .w_full()
                .gap_3()
                .child(glyph(symbol).text_color(rgb(if selected { p.accent } else { p.dim })))
                .child(name)
                .on_click(cx.listener(move |s, _, w, cx| s.invoke_commit(serial, cmd, w, cx)));
            if prev != group {
                item = item.border_t_1().border_color(rgb(p.line));
            }
            prev = group;
            list = list.child(item);
        }
        Some(
            col()
                .id(("commit-menu", serial))
                .absolute()
                .w(width)
                .max_h(height)
                .top(m.point.y.min(view.height - height - px(8.)).max(px(4.)))
                .left(m.point.x.min(view.width - width - px(8.)).max(px(4.)))
                .p_1()
                .rounded_lg()
                .border_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.panel))
                .shadow_lg()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    col()
                        .h(px(54.))
                        .flex_shrink_0()
                        .px_2()
                        .justify_center()
                        .gap_1()
                        .child(
                            row()
                                .gap_2()
                                .child(badge(p, badge_text))
                                .child(cut().flex_1().text_color(rgb(p.dim)).child(subtitle)),
                        )
                        .child(cut().font_weight(FontWeight::SEMIBOLD).child(title)),
                )
                .child(
                    row()
                        .min_h_0()
                        .w_full()
                        .h((height - px(66.)).max(px(29.)))
                        .child(list)
                        .child(crate::scroll::rail("commit-rail", &m.scroll, p, cx)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{COPY_ACTIONS, Command, CopyFormat, History, Menu, Scope, Tab, Target};
    use revgrove_git::Commit;
    use std::sync::Arc;

    fn sample() -> Tab {
        let mut t = Tab::new(4, "fixture".into(), false);
        let mut history = History::default();
        for (id, subject) in [
            ("0".repeat(40), "previous single selection"),
            ("0123456789".repeat(4), "修正波形"),
            ("b".repeat(40), "filtered out"),
            ("0123456789abcdef".repeat(4), "修正波形"),
        ] {
            history.push(Arc::new(Commit {
                id,
                subject: subject.into(),
                body: "private body".into(),
                author: String::new(),
                email: String::new(),
                timestamp: 0,
                committer_timestamp: 1,
                parents: vec![],
                decorations: vec![],
            }));
        }
        t.history = Arc::new(history);
        t.selected = Some(0);
        t.visible = vec![0, 1, 3];
        t
    }

    #[test]
    fn shift_f10_and_marked_right_click_never_use_the_previous_single_commit() {
        let mut t = sample();
        let open = |t: &Tab, row| Menu::new(t, row, Default::default(), true);
        let single = open(&t, None).unwrap();
        assert!(matches!(single.target, Target::Single { row: 0, .. }));
        t.pick_history_row(0, false);
        assert_eq!(t.selected, Some(0));
        assert!(!single.current_for(&t));
        assert!(open(&t, None).is_none());
        assert!(open(&t, Some(0)).is_none());
        t.pick_history_row(3, false);
        assert!(open(&t, Some(0)).is_none());
        let one = open(&t, None).unwrap();
        assert!(matches!(one.target, Target::Marked(1)));
        assert_eq!(one.actions, COPY_ACTIONS);
        t.pick_history_row(1, false);
        assert!(!one.current_for(&t));
        let keyboard = open(&t, None).unwrap();
        let right = open(&t, Some(3)).unwrap();
        assert_ne!(keyboard.serial, right.serial);
        for menu in [&keyboard, &right] {
            assert_eq!(menu.actions, COPY_ACTIONS);
            for write in [false, true] {
                assert!(COPY_ACTIONS.iter().all(|&cmd| menu.allows(&t, cmd, write)));
                for cmd in [
                    Command::Inspect,
                    Command::CopyMessage,
                    Command::Reset,
                    Command::CherryPick,
                ] {
                    assert!(!menu.allows(&t, cmd, write));
                }
            }
        }
        t.pick_history_row(1, false);
        t.pick_history_row(0, false);
        assert_eq!(t.marked_rows().unwrap(), [0, 3]);
        assert!(!keyboard.current_for(&t));
        t.pick_history_row(0, false);
        t.pick_history_row(1, false);
        assert!(!right.current_for(&t));
        let earlier = open(&t, None).unwrap();
        t.visited += 1;
        assert!(!earlier.current_for(&t));
        let earlier = open(&t, None).unwrap();
        t.requests[Scope::Detail as usize].next();
        assert!(!earlier.current_for(&t));
        let earlier = open(&t, None).unwrap();
        t.panel.filter.next();
        assert!(!earlier.current_for(&t));
    }

    #[test]
    fn copy_payload_is_complete_and_in_display_order_without_accessing_the_clipboard() {
        let mut t = sample();
        t.pick_history_row(0, false);
        t.pick_history_row(3, false);
        t.pick_history_row(1, false);
        let rows = t.marked_rows().unwrap();
        assert_eq!(rows, [1, 3]);
        assert_eq!(
            t.history_copy_text(rows, CopyFormat::Id).unwrap(),
            format!(
                "{}\n{}",
                "0123456789".repeat(4),
                "0123456789abcdef".repeat(4)
            )
        );
        assert_eq!(
            t.history_copy_text(rows, CopyFormat::IdSubject).unwrap(),
            "0123456789 - 修正波形\n0123456789 - 修正波形"
        );
        assert_eq!(
            t.history_copy_text(rows, CopyFormat::Subject).unwrap(),
            "修正波形\n修正波形"
        );
        for bad in [&[][..], &[1, 2], &[3, 77]] {
            assert!(t.history_copy_text(bad, CopyFormat::Id).is_err());
        }
    }
}
