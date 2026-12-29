//! Per-conflict choices stay in memory. No replacement bytes reach Git
//! until the user has seen the complete merged result and confirmed a plan.

use super::*;
use revgrove_operations::sequence::{BlockChoice, ConflictBlocks, MAX_EDIT_BYTES};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;
#[path = "conflict_partial.rs"]
mod partial;
#[path = "conflict_result.rs"]
mod result_editor;
use result_editor::Complete;

enum Preview {
    Unresolved(partial::Review),
    Resolved(Complete),
}

struct Piece {
    row: usize,
    bytes: Range<usize>,
}
pub(super) struct Text {
    text: String,
    pieces: Vec<Piece>,
    lines: Vec<usize>,
    endings: String,
    pending: Vec<partial::Spot>,
}

impl Text {
    pub(super) fn new(text: String, columns: usize) -> Self {
        let mut pieces = vec![];
        let mut lines = vec![];
        let mut offset = 0;
        let (mut crlf, mut lf) = (0, 0);
        for (i, wire) in text.split_inclusive('\n').enumerate() {
            lines.push(pieces.len());
            let body = if let Some(line) = wire.strip_suffix("\r\n") {
                crlf += 1;
                line
            } else if let Some(line) = wire.strip_suffix('\n') {
                lf += 1;
                line
            } else {
                wire
            };
            let (mut first, mut width, mut row) = (0, 0, i + 1);
            for (pos, cluster) in body.grapheme_indices(true) {
                let cells = if cluster == "\t" {
                    4
                } else if cluster.is_ascii() {
                    1
                } else {
                    2
                };
                if width + cells > columns {
                    pieces.push(Piece {
                        row,
                        bytes: offset + first..offset + pos,
                    });
                    first = pos;
                    width = 0;
                    row = 0;
                }
                width += cells;
            }
            pieces.push(Piece {
                row,
                bytes: offset + first..offset + body.len(),
            });
            offset += wire.len();
        }
        let mut endings = match (crlf, lf) {
            (0, 0) if text.is_empty() => "空片段".to_string(),
            (0, 0) => "无行尾".into(),
            (0, _) => "LF".into(),
            (_, 0) => "CRLF".into(),
            _ => format!("混合 · CRLF {crlf} / LF {lf}"),
        };
        if !text.is_empty() && !text.ends_with('\n') && crlf + lf != 0 {
            endings.push_str(" · 末行无换行");
        }
        lines.push(pieces.len());
        Self {
            text,
            pieces,
            lines,
            endings,
            pending: Vec::new(),
        }
    }

    fn logical(&self, line: usize) -> Option<Range<usize>> {
        Some(*self.lines.get(line)?..*self.lines.get(line + 1)?)
    }
}

/// Each source line starts at the same visual row in every pane. Additional
/// wrapped fragments on one side leave explicit blank cells on the others.
pub(super) struct Grid(Vec<usize>);
impl Grid {
    fn new(sides: &[Option<Arc<Text>>; 3], ancestor: bool) -> Self {
        let panes = &sides[usize::from(!ancestor)..];
        let count = panes
            .iter()
            .flatten()
            .map(|t| t.lines.len() - 1)
            .max()
            .unwrap_or(0);
        let mut starts = Vec::with_capacity(count + 1);
        starts.push(0);
        for line in 0..count {
            let height = panes
                .iter()
                .flatten()
                .filter_map(|t| t.logical(line))
                .map(|v| v.len())
                .max()
                .unwrap_or(0);
            starts.push(starts[line] + height);
        }
        Self(starts)
    }
    fn rows(&self) -> usize {
        self.0.last().copied().unwrap_or_default()
    }
    fn piece<'a>(&self, text: &'a Text, visual: usize) -> Option<&'a Piece> {
        let line = self
            .0
            .partition_point(|&start| start <= visual)
            .checked_sub(1)?;
        let span = text.logical(line)?;
        let at = span.start + visual - self.0[line];
        (at < span.end).then(|| &text.pieces[at])
    }
}

pub(super) struct Prepared {
    pub(super) model: Arc<ConflictBlocks>,
    sides: Vec<[Option<Arc<Text>>; 3]>,
    grids: Vec<[Arc<Grid>; 2]>,
}
impl Prepared {
    pub(super) fn new(model: ConflictBlocks) -> Self {
        let sides: Vec<[Option<Arc<Text>>; 3]> = (0..model.blocks().len())
            .map(|i| {
                std::array::from_fn(|stage| {
                    model
                        .side(i, stage as u8 + 1)
                        .map(|s| Arc::new(Text::new(s.to_owned(), 48)))
                })
            })
            .collect();
        let grids = sides
            .iter()
            .map(|parts| {
                let two = Arc::new(Grid::new(parts, false));
                let three = if parts[0].is_some() {
                    Arc::new(Grid::new(parts, true))
                } else {
                    two.clone()
                };
                [two, three]
            })
            .collect();
        Self {
            model: Arc::new(model),
            sides,
            grids,
        }
    }
}

pub(super) struct Draft {
    pub(super) active: bool,
    data: Arc<Prepared>,
    choices: Vec<BlockChoice>,
    saved: Vec<Option<String>>,
    saved_bytes: usize,
    at: usize,
    editor: Option<Entity<TextInput>>,
    partial: Option<partial::Review>,
    result: Option<Complete>,
    waiting: Option<Arc<()>>,
    show_base: bool,
    shift: f32,
    problem: String,
    navigation: UniformListScrollHandle,
    text_scroll: UniformListScrollHandle,
}

fn label(choice: &BlockChoice) -> &'static str {
    match choice {
        BlockChoice::Pending => "未处理",
        BlockChoice::Ours => "阶段 2",
        BlockChoice::Theirs => "阶段 3",
        BlockChoice::OursThenTheirs => "2 → 3",
        BlockChoice::TheirsThenOurs => "3 → 2",
        BlockChoice::Edit(_) => "自定义",
    }
}

impl Draft {
    pub(super) fn protected(&self) -> bool {
        self.active
            && (self.editor.is_some() || self.result.as_ref().is_some_and(|r| r.edited().is_some()))
    }
    pub(super) fn unsaved(&self) -> bool {
        self.protected()
            || self.choices.iter().any(|c| *c != BlockChoice::Pending)
            || self.saved.iter().any(Option::is_some)
    }

    pub(super) fn editor(&self) -> Option<Entity<TextInput>> {
        self.editor.clone()
    }
    fn new(data: Arc<Prepared>) -> Self {
        let count = data.model.blocks().len();
        Self {
            data,
            active: true,
            choices: vec![BlockChoice::Pending; count],
            saved: vec![None; count],
            saved_bytes: 0,
            at: 0,
            editor: None,
            partial: None,
            result: None,
            waiting: None,
            show_base: false,
            shift: 0.,
            problem: String::new(),
            navigation: UniformListScrollHandle::new(),
            text_scroll: UniformListScrollHandle::new(),
        }
    }
    fn remaining(&self) -> usize {
        self.choices
            .iter()
            .filter(|v| **v == BlockChoice::Pending)
            .count()
    }
    fn selected_text(&self) -> String {
        let ours = self.data.model.side(self.at, 2).unwrap_or_default();
        let theirs = self.data.model.side(self.at, 3).unwrap_or_default();
        match &self.choices[self.at] {
            BlockChoice::Pending | BlockChoice::Ours => ours.to_owned(),
            BlockChoice::Theirs => theirs.to_owned(),
            BlockChoice::OursThenTheirs => [ours, theirs].concat(),
            BlockChoice::TheirsThenOurs => [theirs, ours].concat(),
            BlockChoice::Edit(text) => text.clone(),
        }
    }
    fn move_to(&mut self, i: usize) {
        if self.editor.is_some()
            || self.partial.is_some()
            || self.result.is_some()
            || self.waiting.is_some()
            || i >= self.choices.len()
        {
            return;
        }
        self.at = i;
        self.problem.clear();
        self.result = None;
        self.shift = 0.;
        self.navigation.scroll_to_item(i, ScrollStrategy::Nearest);
        self.text_scroll = UniformListScrollHandle::new();
    }
    fn next(&mut self, reverse: bool, unresolved: bool) {
        let n = self.choices.len();
        for step in 1..=n {
            let i = if reverse {
                (self.at + n - step) % n
            } else {
                (self.at + step) % n
            };
            if !unresolved || self.choices[i] == BlockChoice::Pending {
                self.move_to(i);
                return;
            }
        }
    }
    fn choose(&mut self, choice: BlockChoice) -> bool {
        if self.waiting.is_some() || self.partial.is_some() || self.result.is_some() {
            return false;
        }
        let editing = matches!(choice, BlockChoice::Edit(_));
        if !editing
            && let BlockChoice::Edit(text) = &self.choices[self.at]
            && self.saved_bytes.saturating_add(text.len()) > 16 * 1024 * 1024
        {
            self.problem = "保留的自定义片段已达 16 MiB，当前编辑仍保留。请先恢复其他片段。".into();
            return false;
        }
        let previous = std::mem::replace(&mut self.choices[self.at], choice);
        if let Err(error) = self.data.model.draft_bytes(&self.choices) {
            self.choices[self.at] = previous;
            self.problem = error.to_string();
            return false;
        }
        if editing {
            if let Some(old) = self.saved[self.at].take() {
                self.saved_bytes -= old.len();
            }
        } else if let BlockChoice::Edit(text) = previous {
            self.saved_bytes += text.len();
            self.saved[self.at] = Some(text);
        }
        self.problem.clear();
        self.editor = None;
        true
    }
}

impl Shell {
    pub(super) fn show_blocks(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(ins) = &mut self.conflict else {
            return;
        };
        if let Some(d) = &mut ins.blocks {
            d.active = true;
        } else if let Some(Ok(data)) = ins.data.as_ref().map(|d| &d.blocks) {
            ins.blocks = Some(Draft::new(data.clone()));
        } else {
            return;
        }
        self.focus.focus(w, cx);
        trace(self.startup, "conflict-blocks-open");
        cx.notify();
    }

    fn active_blocks(&mut self) -> Option<&mut Draft> {
        self.conflict.as_mut()?.blocks.as_mut().filter(|d| d.active)
    }
    fn leave_block_step(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(d) = self.active_blocks().filter(|d| d.protected()) {
            let next = if d.editor.is_some() {
                guard::Pending::CancelEdit
            } else {
                guard::Pending::UndoResult
            };
            self.ask_conflict(next, w, cx);
            return;
        }
        self.cancel_block_step(w, cx);
    }
    pub(super) fn cancel_block_step(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.active_blocks() else {
            return;
        };
        d.problem.clear();
        let cancelled = d.editor.take().is_some();
        let restored = !cancelled && d.result.as_mut().is_some_and(Complete::restore);
        if !cancelled
            && !restored
            && d.partial.take().is_none()
            && d.result.take().is_none()
            && d.waiting.take().is_none()
        {
            d.active = false;
        }
        d.shift = 0.;
        d.text_scroll = UniformListScrollHandle::new();
        self.focus.focus(w, cx);
        if cancelled {
            trace(self.startup, "conflict-edit-cancel");
        }
        if restored {
            trace(self.startup, "conflict-result-restored");
        }
        cx.notify();
    }

    fn choose_block(&mut self, choice: BlockChoice, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.active_blocks() else {
            return;
        };
        if d.choose(choice) {
            self.focus.focus(w, cx);
            trace(self.startup, "conflict-block-chosen");
        }
        cx.notify();
    }

    fn edit_block(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.active_blocks() else {
            return;
        };
        if d.partial.is_some() || d.waiting.is_some() || d.result.is_some() || d.editor.is_some() {
            return;
        }
        if d.data.model.blocks()[d.at].edit_ending().is_none() {
            d.problem = "此块混用 CRLF 和 LF，请直接选择原始片段，避免自动转换行尾。".into();
        } else {
            let text = d.selected_text();
            if text.len() > MAX_EDIT_BYTES {
                d.problem = "片段超过 64 KiB，请选择一侧或在外部编辑器中处理。".into();
            } else {
                d.problem.clear();
                let editor = TextInput::prefilled("输入这个冲突块的替换内容", &text, 5, cx);
                editor.update(cx, |e, c| e.select_all(w, c));
                editor.focus_handle(cx).focus(w, cx);
                d.editor = Some(editor);
                trace(self.startup, "conflict-edit-open");
            }
        }
        cx.notify();
    }

    fn keep_edit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(editor) = self.active_blocks().and_then(|d| d.editor.clone()) else {
            return;
        };
        if editor.read(cx).is_composing() {
            return;
        }
        let text = editor.read(cx).content.to_string();
        if self.active_blocks().is_some_and(|d| d.result.is_some()) {
            self.keep_complete(&text, w, cx);
        } else {
            self.choose_block(BlockChoice::Edit(text), w, cx);
        }
    }

    pub(super) fn block_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.active_blocks() else {
            return;
        };
        let key = event.keystroke.key.as_str();
        if d.editor.as_ref().is_some_and(|f| f.read(cx).is_composing()) {
            return;
        }
        if key == "escape" {
            self.leave_block_step(w, cx);
            return;
        }
        if key == "f5" && !d.protected() {
            let path = d.data.model.path().to_owned();
            self.inspect_conflict(path, w, cx);
            return;
        }
        if d.editor.is_some() {
            if key == "enter" && event.keystroke.modifiers.control {
                self.keep_edit(w, cx);
            }
            return;
        }
        if d.partial.is_some() {
            let m = event.keystroke.modifiers;
            if !m.control && !m.alt && !m.platform && !m.function && !event.is_held {
                if key == "f3" {
                    self.step_unresolved_block(m.shift, cx);
                    return;
                }
                if key == "enter" && !m.shift {
                    self.open_draft_block(w, cx);
                    return;
                }
            }
        }
        match key {
            "f3" if d.result.is_none() && d.partial.is_none() => {
                d.next(event.keystroke.modifiers.shift, false)
            }
            "left" => d.shift = (d.shift - 64.).max(0.),
            "right" => d.shift = (d.shift + 64.).min(1024.),
            _ => return,
        }
        cx.notify();
    }

    fn preview_blocks(&mut self, unresolved: bool, cx: &mut Context<Self>) {
        let Some(d) = self.active_blocks() else {
            return;
        };
        if d.editor.is_some()
            || (d.remaining() > 0) != unresolved
            || d.waiting.is_some()
            || d.partial.is_some()
            || d.result.is_some()
        {
            return;
        }
        let model = d.data.model.clone();
        let choices = d.choices.clone();
        let at = d.at;
        let ticket = Arc::new(());
        d.waiting = Some(ticket.clone());
        d.problem.clear();
        let task = cx.background_executor().spawn(async move {
            if unresolved {
                partial::Review::prepare(&model, &choices, at).map(Preview::Unresolved)
            } else {
                Complete::prepare(&model, &choices).map(Preview::Resolved)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                let start = s.startup;
                let Some(d) = s.active_blocks() else { return };
                if !d.waiting.as_ref().is_some_and(|r| Arc::ptr_eq(r, &ticket)) {
                    return;
                }
                d.waiting = None;
                match result {
                    Ok(preview) => {
                        d.text_scroll = UniformListScrollHandle::new();
                        d.shift = 0.;
                        match preview {
                            Preview::Unresolved(review) => {
                                review.reveal(&d.text_scroll, start);
                                d.partial = Some(review);
                            }
                            Preview::Resolved(text) => {
                                d.result = Some(text);
                                trace(start, "conflict-block-preview");
                            }
                        }
                    }
                    Err(problem) => d.problem = problem,
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn start_block_plan(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(d) = self.active_blocks() else {
            return;
        };
        if d.result.is_none() || d.partial.is_some() || d.editor.is_some() || d.remaining() != 0 {
            return;
        }
        let intent = Intent::ResolveBlocks(
            d.data.model.clone(),
            Arc::from(d.choices.clone()),
            d.result.as_ref().and_then(Complete::edited),
        );
        self.start_plan(intent, w, cx);
    }

    pub(super) fn conflict_text_view(
        &self,
        columns: Vec<(&'static str, u32, Arc<Text>)>,
        grid: Option<Arc<Grid>>,
        shift: f32,
        scroll: &UniformListScrollHandle,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let mut titles = bar(p).gap_0().px_0();
        for (caption, color, text) in &columns {
            titles = titles.child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap_2()
                    .px_3()
                    .child(cut().flex_1().text_color(rgb(*color)).child(*caption))
                    .child(
                        div()
                            .text_color(rgb(p.dim))
                            .text_size(px(11.))
                            .child(format!("{} B · {}", text.text.len(), text.endings)),
                    ),
            );
        }
        let max_rows = grid
            .as_ref()
            .map_or_else(
                || {
                    columns
                        .iter()
                        .map(|(_, _, t)| t.pieces.len())
                        .max()
                        .unwrap_or_default()
                },
                |g| g.rows(),
            )
            .max(1);
        let lines = uniform_list("block-text", max_rows, move |range, _, _| {
            range
                .map(|index| {
                    let mut r = row()
                        .w_full()
                        .h(px(22.))
                        .text_size(px(13.))
                        .font_family("Consolas");
                    for (column, (_, color, text)) in columns.iter().enumerate() {
                        let mut cell = row()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .border_r_1()
                            .border_color(rgb(p.line));
                        let piece = match &grid {
                            Some(mapping) => mapping.piece(text, index),
                            None => text.pieces.get(index),
                        };
                        if let Some(piece) = piece {
                            if text.unresolved(index) {
                                cell = cell.bg(rgb(p.del)).border_l_2().border_color(rgb(p.red));
                            }
                            let content = text.text[piece.bytes.clone()].replace('\t', "    ");
                            let line_number = div()
                                .w(px(55.))
                                .flex_shrink_0()
                                .text_right()
                                .pr_2()
                                .text_color(rgb(p.dim))
                                .child(if piece.row == 0 {
                                    "↪".into()
                                } else {
                                    piece.row.to_string()
                                });
                            let label = if piece.row == 0 {
                                line_number.into_any_element()
                            } else {
                                let id: ElementId =
                                    ("conflict-line", piece.row * 3 + column).into();
                                crate::probe::instrument(line_number.id(id.clone()), &id)
                                    .into_any_element()
                            };
                            cell = cell.child(label).child(
                                div().flex_1().overflow_hidden().child(
                                    div()
                                        .relative()
                                        .left(px(-shift))
                                        .whitespace_nowrap()
                                        .child(content),
                                ),
                            );
                        } else if index == 0 {
                            cell = cell.child(div().px_3().text_color(rgb(*color)).child("空片段"));
                        }
                        r = r.child(cell);
                    }
                    r
                })
                .collect()
        });
        col()
            .h_full()
            .flex_1()
            .bg(rgb(p.bg))
            .child(titles)
            .child(scroll_list("block-text-rail", lines, scroll, p, cx))
    }

    pub(super) fn block_panel(
        &self,
        data: &Inspection,
        d: &Draft,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let mut head = bar(p).h(px(42.)).gap_2();
        let count = d.choices.len();
        let todo = d.remaining();
        let block = &d.data.model.blocks()[d.at];
        let reading = d.result.is_some() || d.partial.is_some();
        let editing = d.editor.is_some();
        let revised = d.result.as_ref().is_some_and(|r| r.edited().is_some());
        let busy = d.waiting.is_some();
        let back = if editing {
            "取消编辑"
        } else if revised {
            "撤销整份编辑"
        } else if reading || busy {
            "返回逐块选择"
        } else {
            "返回文件检查"
        };
        head = head
            .child(
                btn("block-back", p, false)
                    .child(back)
                    .on_click(cx.listener(|s, _, w, cx| s.leave_block_step(w, cx))),
            )
            .child(badge(p, format!("已处理 {} / {count}", count - todo)));
        if let Some(review) = &d.partial {
            head = partial::controls(head, review, p, cx);
        } else if !editing && !busy && !reading {
            for (id, name, prev, pending) in [
                ("block-prev", "上一处", true, false),
                ("block-next", "下一处  F3", false, false),
                ("block-pending", "下一未处理", false, true),
            ] {
                if !pending || todo > 0 {
                    head = head.child(btn(id, p, false).child(name).on_click(cx.listener(
                        move |s, _, _, cx| {
                            if let Some(d) = s.active_blocks() {
                                d.next(prev, pending);
                                cx.notify();
                            }
                        },
                    )));
                }
            }
            if d.data.sides[d.at][0].is_some() {
                head = head.child(
                    btn("block-base", p, d.show_base)
                        .child("显示祖先")
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(d) = s.active_blocks() {
                                d.show_base = !d.show_base;
                                cx.notify();
                            }
                        })),
                );
            }
            if d.saved[d.at].is_some() {
                head = head.child(
                    btn("block-recover-edit", p, true)
                        .child("恢复自定义")
                        .tooltip(tip("恢复本块上次保留的手动内容。方案写入后清除。", p))
                        .on_click(cx.listener(|s, _, w, cx| {
                            if let Some(text) =
                                s.active_blocks().and_then(|d| d.saved[d.at].clone())
                            {
                                s.choose_block(BlockChoice::Edit(text), w, cx);
                            }
                        })),
                );
            }
            head = head.child(div().flex_1()).child(cut().child(format!(
                "第 {} 块 · 原第 {} – {} 行 · {}",
                d.at + 1,
                block.start_line,
                block.end_line,
                label(&d.choices[d.at])
            )));
        }
        let mut body = row().min_h_0().w_full().flex_1().overflow_hidden();
        if !reading && !editing && !busy {
            let list = uniform_list(
                "block-list",
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(d) = s.conflict.as_ref().and_then(|i| i.blocks.as_ref()) else {
                        return Vec::new();
                    };
                    range
                        .map(|i| {
                            let choice = &d.choices[i];
                            let color = if choice == &BlockChoice::Pending {
                                p.red
                            } else {
                                p.green
                            };
                            btn(("block", i), p, i == d.at)
                                .h(px(31.))
                                .w_full()
                                .rounded_none()
                                .child(div().w(px(36.)).text_right().child(format!("#{}", i + 1)))
                                .child(cut().flex_1().text_color(rgb(color)).child(label(choice)))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(d) = s.active_blocks() {
                                        d.move_to(i);
                                        cx.notify();
                                    }
                                }))
                        })
                        .collect()
                }),
            );
            body = body.child(
                col()
                    .w(px(154.))
                    .h_full()
                    .flex_shrink_0()
                    .child(bar(p).child("冲突块"))
                    .child(scroll_list("block-rail", list, &d.navigation, p, cx)),
            );
        }
        let mut columns = Vec::new();
        if let Some(review) = &d.partial {
            columns.push((
                "草稿预览 · 未处理块保留原始标记",
                p.accent,
                review.text.clone(),
            ));
        } else if let Some(result) = &d.result {
            let caption = if editing {
                "编辑前的合并结果"
            } else if revised {
                "已编辑整份结果"
            } else {
                "合并结果"
            };
            columns.push((caption, p.green, result.preview()));
        } else {
            for stage in [2, 1, 3] {
                if stage == 1 && !d.show_base {
                    continue;
                }
                if let Some(text) = &d.data.sides[d.at][stage - 1] {
                    let color = match stage {
                        2 => p.accent,
                        3 => p.green,
                        _ => p.dim,
                    };
                    columns.push((data.label(stage), color, text.clone()));
                }
            }
        }
        let grid = (!reading).then(|| d.data.grids[d.at][usize::from(d.show_base)].clone());
        body = body.child(self.conflict_text_view(columns, grid, d.shift, &d.text_scroll, p, cx));
        let mut panel = col().flex_1().child(head).child(body);
        if !d.problem.is_empty() {
            panel = panel.child(
                div()
                    .px_3()
                    .py_2()
                    .text_color(rgb(p.red))
                    .bg(rgb(p.del))
                    .child(d.problem.clone()),
            );
        }
        let saved = d.saved.iter().filter(|value| value.is_some()).count();
        if saved > 0 {
            panel = panel.child(div().px_3().py_1().text_color(rgb(p.accent)).child(format!(
                "{saved} 处自定义内容未采用，可在相应块恢复。确认写入后不再保留。"
            )));
        }
        let mut footer = row().gap_2().h(px(52.)).px_3().flex_shrink_0();
        if let Some(input) = &d.editor {
            let eol = if block.edit_ending() == Some("\r\n") {
                "CRLF"
            } else {
                "LF"
            };
            let field = if reading {
                "result-field"
            } else {
                "block-field"
            };
            panel = panel.child(
                row().px_3().py_2().child(
                    crate::probe::instrument(div().id(field), &field.into())
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .child(input_field(input, p)),
                ),
            );
            let hint = if let Some(result) = &d.result {
                format!(
                    "{} · 编辑整份文件，末行换行由输入决定。Ctrl+Z 撤销，Esc 取消。",
                    result.format()
                )
            } else {
                format!(
                    "第 {} 块 · 按 {eol} 保存。非文件末尾保留必要的分隔换行，空内容删除这一段。",
                    d.at + 1
                )
            };
            footer = footer
                .child(cut().flex_1().text_color(rgb(p.dim)).child(hint))
                .child(
                    primary(
                        if reading {
                            "result-preview"
                        } else {
                            "block-save-edit"
                        },
                        p,
                    )
                    .child(if reading {
                        "预览编辑   Ctrl+Enter"
                    } else {
                        "保留编辑   Ctrl+Enter"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.keep_edit(w, cx))),
                );
        } else if busy {
            footer = footer.child(if todo > 0 {
                "正在生成草稿预览…"
            } else {
                "正在核对完整结果…"
            });
        } else if d.partial.is_some() {
            footer = footer.child(cut().flex_1().text_color(rgb(p.dim)).child(
                format!("只读草稿 · 剩余 {todo} 块 · F3 / Shift+F3 定位未处理块，Enter 继续处理。全部处理后才能检查并确认。")
            ));
        } else if let Some(result) = &d.result {
            if let Some(reason) = result.blocked() {
                footer = footer.child(
                    btn("result-blocked", p, false)
                        .child("整份编辑不可用")
                        .tooltip(tip(reason.to_owned(), p)),
                );
            } else if !self.actions.readonly {
                footer = footer.child(
                    btn("result-edit", p, revised)
                        .child(glyph(Glyph::Edit))
                        .child("编辑整份结果")
                        .tooltip(tip(
                            "编辑冲突块及其上下文，最多 64 KiB。必须重新预览和确认。",
                            p,
                        ))
                        .on_click(cx.listener(|s, _, w, cx| s.edit_complete(w, cx))),
                );
            }
            footer = footer
                .child(cut().flex_1().text_color(rgb(p.dim)).child(if revised {
                    format!(
                        "{} · 整份文件尚未写入，下一步核对文件和索引。",
                        result.format()
                    )
                } else {
                    "尚未写入。下一步会重新读取文件、索引和操作状态，核对后再确认。".into()
                }))
                .child(
                    primary("block-review", p)
                        .child("检查并确认")
                        .on_click(cx.listener(|s, _, w, cx| s.start_block_plan(w, cx))),
                );
        } else {
            for (id, name, choice) in [
                ("block-ours", "阶段 2", BlockChoice::Ours),
                ("block-theirs", "阶段 3", BlockChoice::Theirs),
                (
                    "block-ours-first",
                    "2 → 3 都保留",
                    BlockChoice::OursThenTheirs,
                ),
                (
                    "block-theirs-first",
                    "3 → 2 都保留",
                    BlockChoice::TheirsThenOurs,
                ),
                ("block-reset", "重置本块", BlockChoice::Pending),
            ] {
                footer = footer.child(btn(id, p, d.choices[d.at] == choice).child(name).on_click(
                    cx.listener(move |s, _, w, cx| s.choose_block(choice.clone(), w, cx)),
                ));
            }
            footer = footer
                .child(
                    btn(
                        "block-edit",
                        p,
                        matches!(d.choices[d.at], BlockChoice::Edit(_)),
                    )
                    .child(glyph(Glyph::Edit))
                    .child("编辑小段")
                    .on_click(cx.listener(|s, _, w, cx| s.edit_block(w, cx))),
                )
                .child(div().flex_1());
            if todo == 0 {
                footer = footer.child(
                    primary("block-preview", p)
                        .child("预览完整结果")
                        .on_click(cx.listener(|s, _, _, cx| s.preview_blocks(false, cx))),
                );
            } else {
                footer = footer.child(
                    btn("block-draft", p, false)
                        .child("预览草稿")
                        .tooltip(tip(
                            format!("剩余 {todo} 块，查看已选结果和未处理块。尚未写入。"),
                            p,
                        ))
                        .on_click(cx.listener(|s, _, _, cx| s.preview_blocks(true, cx))),
                );
            }
        }
        panel.child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Grid, Text};
    #[test]
    fn each_logical_row_aligns_across_asymmetric_wrapping_and_empty_sides() {
        let text = |s: &str| Some(Arc::new(Text::new(s.to_owned(), 4)));
        let sides = [
            text("一二三四五\r\n祖先\n"),
            text("一二三\n甲\n\n"),
            text("A\nB\tC\n"),
        ];
        for (show, second) in [(false, 2), (true, 3)] {
            let grid = Grid::new(&sides, show);
            let ours = sides[1].as_ref().unwrap();
            let theirs = sides[2].as_ref().unwrap();
            // B, the four-space tab, and C occupy three visual rows when
            // the test viewport is exactly four columns wide.
            assert_eq!(grid.rows(), second + 4);
            assert!(grid.piece(theirs, 1).is_none());
            for pane in sides[usize::from(!show)..].iter().flatten() {
                assert_eq!(grid.piece(pane, second).unwrap().row, 2);
                let rebuilt = (0..grid.rows())
                    .filter_map(|at| grid.piece(pane, at))
                    .map(|piece| &pane.text[piece.bytes.clone()])
                    .collect::<String>();
                assert_eq!(rebuilt, pane.text.replace(['\r', '\n'], ""));
            }
            assert!(grid.piece(ours, second + 1).is_none());
            assert!(grid.piece(ours, second + 2).is_none());
            assert_eq!(grid.piece(ours, second + 3).unwrap().row, 3);
            assert!(grid.piece(theirs, second + 3).is_none());
        }
        let empty = [None, text(""), text("A\n")];
        let grid = Grid::new(&empty, false);
        assert!(grid.piece(empty[1].as_ref().unwrap(), 0).is_none());
        assert_eq!(grid.rows(), 1);
    }
    #[test]
    fn soft_wrap_never_drops_code_or_splits_unicode_clusters() {
        let input = "abc👩‍💻\r\n你好\te\u{301}\nend";
        let displayed = Text::new(input.into(), 4);
        let parts = displayed
            .pieces
            .iter()
            .map(|piece| &displayed.text[piece.bytes.clone()])
            .collect::<Vec<_>>();
        assert_eq!(parts.concat(), "abc👩‍💻你好\te\u{301}end");
        assert!(parts.contains(&"👩‍💻"));
        assert!(displayed.endings.contains("CRLF 1"));
        assert!(displayed.endings.contains("末行无换行"));
    }
}
