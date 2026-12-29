//! GPUI text entry. Adapted from gpui 0.3.0 examples/input.rs (Apache-2.0).
//! Windows key routing, scrolling, composition, history, and multiline layout.
#[path = "text_menu.rs"]
mod menu;
use crate::editor::{Editor, Motion};
use gpui::{prelude::*, *};
pub(crate) use menu::Menu;
use std::{
    ops::{Deref, Range},
    rc::Rc,
};

pub struct TextInput {
    focus: FocusHandle,
    placeholder: SharedString,
    buffer: Editor,
    strict_line: bool,
    rows: usize,
    last: Option<Rc<Layout>>,
    selecting: bool,
    x: f32,
    first: usize,
    wheel_rows: f32,
    follow: bool,
}

pub(crate) struct RejectedLine;
impl EventEmitter<RejectedLine> for TextInput {}

fn rejects_line(strict: bool, text: &str) -> bool {
    strict && text.contains(['\r', '\n', '\0'])
}
impl Deref for TextInput {
    type Target = Editor;
    fn deref(&self) -> &Editor {
        &self.buffer
    }
}
impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl TextInput {
    pub fn create(placeholder: &str, cx: &mut App) -> Entity<Self> {
        Self::with_rows(placeholder, 1, cx)
    }
    pub fn with_rows(placeholder: &str, rows: usize, cx: &mut App) -> Entity<Self> {
        Self::prefilled(placeholder, "", rows, cx)
    }
    pub fn prefilled(placeholder: &str, text: &str, rows: usize, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut buffer = Editor::default();
            buffer.multiline = rows > 1;
            buffer.set(text);
            Self {
                focus: cx.focus_handle().tab_stop(true),
                placeholder: placeholder.to_owned().into(),
                buffer,
                strict_line: false,
                rows: rows.max(1),
                last: None,
                selecting: false,
                x: 0.,
                first: 0,
                wheel_rows: 0.,
                follow: true,
            }
        })
    }
    pub fn set_value(&mut self, text: impl Into<SharedString>, w: &Window, cx: &mut Context<Self>) {
        self.buffer.set(&text.into());
        self.first = 0;
        self.x = 0.;
        self.last = None;
        self.selecting = false;
        self.changed(w, cx);
    }
    pub(crate) fn replace_draft(&mut self, text: &str, w: &Window, cx: &mut Context<Self>) {
        if !self.is_composing() && text != self.buffer.content.as_ref() {
            let len = self.buffer.content.len();
            self.buffer.select(0, len);
            self.buffer.replace(None, text);
            self.first = 0;
            self.x = 0.;
            self.last = None;
            self.changed(w, cx);
        }
    }
    pub fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    /// A verbatim expression must not be changed by the normal single-line
    /// editor's CR/LF folding or NUL removal. Other fields keep that behavior.
    pub(crate) fn set_strict_line(field: &Entity<Self>, enabled: bool, cx: &mut App) {
        if field.read(cx).strict_line != enabled {
            field.update(cx, |input, _| input.strict_line = enabled);
        }
    }

    fn reject_line(&mut self, text: &str, w: &Window, cx: &mut Context<Self>) -> bool {
        if !rejects_line(self.strict_line, text) {
            return false;
        }
        if self.is_composing() {
            self.buffer.replace_input(None, "");
            self.changed(w, cx);
        }
        cx.emit(RejectedLine);
        true
    }
    pub fn reset(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.set_value("", w, cx)
    }
    pub fn select_all(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.buffer.select(0, self.buffer.content.len());
        self.moved(w, cx)
    }
    fn changed(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.wheel_rows = 0.;
        self.follow = true;
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn moved(&mut self, w: &Window, cx: &mut Context<Self>) {
        self.wheel_rows = 0.;
        self.follow = true;
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    fn keys(&mut self, ev: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        use Motion::*;
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let m = k.modifiers;
        // A composition owns its navigation keys until the platform commits it.
        if self.is_composing() {
            cx.stop_propagation();
            return;
        }
        if m.alt || m.platform {
            if m.control && m.alt {
                cx.stop_propagation()
            }
            return;
        }
        if !m.control
            && ((key == "f10" && m.shift) || matches!(key, "menu" | "contextmenu" | "apps"))
        {
            if !ev.is_held {
                self.menu_at_caret(w, cx)
            }
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        if self.multiline && !m.control && matches!(key, "pageup" | "pagedown") {
            self.buffer.page(key == "pagedown", self.rows, m.shift);
            self.moved(w, cx);
            cx.stop_propagation();
            w.prevent_default();
            return;
        }
        let motion = match (m.control, key) {
            (false, "left") => Some(Left),
            (false, "right") => Some(Right),
            (true, "left") => Some(WordLeft),
            (true, "right") => Some(WordRight),
            (false, "up") if self.multiline => Some(Up),
            (false, "down") if self.multiline => Some(Down),
            (false, "home") => Some(Start),
            (false, "end") => Some(End),
            (true, "home") => Some(Top),
            (true, "end") => Some(Bottom),
            _ => None,
        };
        if let Some(motion) = motion {
            self.buffer.navigate(motion, m.shift);
            self.moved(w, cx);
        } else {
            let mut changed = true;
            match (m.control, key) {
                (true, "a") => {
                    self.select_all(w, cx);
                    changed = false;
                }
                (true, "c" | "x" | "insert") | (false, "delete") if key != "delete" || m.shift => {
                    let range = self.selection();
                    if !range.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.content[range].replace('\n', "\r\n"),
                        ));
                        if matches!(key, "x" | "delete") {
                            self.buffer.replace(None, "")
                        } else {
                            changed = false;
                        }
                    } else {
                        changed = false;
                    }
                }
                (true, "v") | (false, "insert") if key == "v" || m.shift => {
                    if let Some(s) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        changed = !self.reject_line(&s, w, cx);
                        if changed {
                            self.buffer.replace(None, &s)
                        }
                    }
                }
                (true, "z" | "y") => self.buffer.undo(key == "y" || m.shift),
                (_, "backspace" | "delete") => self.buffer.delete(key == "backspace", m.control),
                (false, "enter") if self.multiline => self.buffer.replace(None, "\n"),
                _ => return,
            }
            if changed {
                self.changed(w, cx);
            }
        }
        cx.stop_propagation();
        w.prevent_default();
    }
    fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(w, cx);
        w.request_virtual_keyboard();
        let Some(pos) = self.hit(e.position) else {
            return;
        };
        let r = match e.click_count {
            2 => Some(self.word_at(pos)),
            3.. => Some(self.line_at(pos)),
            _ => None,
        };
        self.buffer.finish_ime();
        if let Some(r) = r {
            self.buffer.select(r.start, r.end)
        } else {
            self.buffer.move_to(pos, e.modifiers.shift)
        }
        self.selecting = true;
        self.moved(w, cx);
        cx.stop_propagation()
    }
    fn drag(&mut self, e: &MouseMoveEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.selecting
            && e.dragging()
            && let Some(pos) = self.hit(e.position)
        {
            self.buffer.move_to(pos, true);
            self.moved(w, cx)
        }
    }
    fn hit(&self, at: Point<Pixels>) -> Option<usize> {
        self.last
            .as_ref()
            .filter(|l| l.text == self.content)?
            .hit(at)
    }
}

struct Placed {
    start: usize,
    end: usize,
    line: ShapedLine,
    origin: Point<Pixels>,
}
struct Layout {
    text: SharedString,
    lines: Vec<Placed>,
    bounds: Bounds<Pixels>,
    height: Pixels,
    x: f32,
    first: usize,
}
impl Layout {
    fn hit(&self, at: Point<Pixels>) -> Option<usize> {
        let n = ((at.y - self.bounds.top()) / self.height).floor().max(0.) as usize;
        let row = self.lines.get(n).or_else(|| self.lines.last())?;
        Some((row.start + row.line.closest_index_for_x(at.x - row.origin.x)).min(row.end))
    }
    fn rectangles(&self, r: Range<usize>) -> Vec<Bounds<Pixels>> {
        self.lines
            .iter()
            .filter_map(|row| {
                if r.start > row.end || r.end < row.start {
                    return None;
                }
                let x = |v: usize| {
                    row.origin.x
                        + row
                            .line
                            .x_for_index(v.clamp(row.start, row.end) - row.start)
                };
                let (a, b) = (x(r.start), x(r.end));
                let right = a.max(b) + if r.end > row.end { px(5.) } else { px(0.) };
                Some(Bounds::new(
                    point(a.min(b), row.origin.y),
                    size((right - a.min(b)).max(px(1.5)), self.height),
                ))
            })
            .collect()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.byte_range(r);
        *actual = Some(self.native_range(r.clone()));
        Some(self.content[r].to_string())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.native_range(self.selection()),
            reversed: self.caret < self.anchor,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let r = self.byte_range(r);
        self.buffer.select(r.start, r.end);
        self.moved(w, cx)
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.utf16(self.content.len()))
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|r| self.native_range(r))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.buffer.finish_ime();
        self.changed(w, cx)
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reject_line(text, w, cx) {
            return;
        }
        self.buffer.replace_input(r, text);
        self.changed(w, cx)
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reject_line(text, w, cx) {
            return;
        }
        self.buffer.compose(r, text, sel);
        self.changed(w, cx)
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        self.selection_bounds_for_range(r, bounds, w, cx)
            .into_iter()
            .next()
    }
    fn selection_bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        w: &mut Window,
        _: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let range = self.byte_range(r);
        if let Some(layout) = self
            .last
            .as_ref()
            .filter(|l| l.text == self.content && l.bounds == bounds && !self.follow)
        {
            layout.rectangles(range)
        } else {
            // Windows can ask for new IME geometry before the next paint.
            // Never apply current UTF-8 offsets to a stale shaped line.
            self.layout(bounds, w).rectangles(range)
        }
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.hit(p).map(|pos| self.utf16(pos))
    }
}

// Keep only visible line ranges, including an empty row after a final LF.
fn viewport(
    text: &str,
    caret: usize,
    top: usize,
    rows: usize,
    follow: bool,
) -> (usize, usize, Vec<Range<usize>>) {
    let rows = rows.max(1);
    let caret_row = text[..caret].matches('\n').count();
    let count = caret_row + 1 + text[caret..].matches('\n').count();
    let first = if follow {
        top.clamp((caret_row + 1).saturating_sub(rows), caret_row)
    } else {
        top
    }
    .min(count.saturating_sub(rows));
    let ranges = text
        .split('\n')
        .scan(0, |start, part| {
            let end = *start + part.len();
            let range = *start..end;
            *start = end + 1;
            Some(range)
        })
        .skip(first)
        .take(rows)
        .collect();
    (first, caret_row, ranges)
}

fn wheel_rows(remainder: &mut f32, delta: f32) -> isize {
    if !delta.is_finite() {
        return 0;
    }
    if delta.signum() != remainder.signum() {
        *remainder = 0.
    }
    *remainder += delta;
    let rows = remainder.trunc();
    *remainder -= rows;
    rows as isize
}

impl TextInput {
    fn layout(&self, bounds: Bounds<Pixels>, w: &mut Window) -> Layout {
        let height = w.line_height();
        let style = w.text_style();
        let placeholder = self.content.is_empty();
        let mut lines = Vec::new();
        let mut x = self.x;
        let (first, caret_row, ranges) = viewport(
            &self.content,
            self.caret,
            self.first,
            self.rows,
            self.follow,
        );
        for (n, r) in ranges.into_iter().enumerate() {
            let display: SharedString = if placeholder {
                self.placeholder.clone()
            } else {
                self.content[r.clone()].to_string().into()
            };
            let run = TextRun {
                len: display.len(),
                font: style.font(),
                color: if placeholder {
                    hsla(0.59, 0.13, 0.54, 1.)
                } else {
                    style.color
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = if let Some(mark) = self
                .marked
                .as_ref()
                .filter(|mark| mark.end > r.start && mark.start < r.end)
            {
                let a = mark.start.max(r.start) - r.start;
                let b = mark.end.min(r.end) - r.start;
                [
                    TextRun {
                        len: a,
                        ..run.clone()
                    },
                    TextRun {
                        len: b - a,
                        underline: Some(UnderlineStyle {
                            color: Some(run.color),
                            thickness: px(1.),
                            wavy: false,
                        }),
                        ..run.clone()
                    },
                    TextRun {
                        len: display.len() - b,
                        ..run
                    },
                ]
                .into_iter()
                .filter(|r| r.len > 0)
                .collect()
            } else {
                vec![run]
            };
            let line = w.text_system().shape_line(
                display,
                style.font_size.to_pixels(w.rem_size()),
                &runs,
                None,
            );
            if n + first == caret_row && self.follow {
                let pos = f32::from(line.x_for_index(self.caret - r.start));
                let width = (f32::from(bounds.size.width) - 4.).max(1.);
                x = x
                    .min(pos)
                    .max((pos - width).max(0.))
                    .min((f32::from(line.width) - width).max(0.));
            }
            lines.push(Placed {
                start: r.start,
                end: r.end,
                line,
                origin: point(bounds.left(), bounds.top() + height * n as f32),
            });
        }
        for row in &mut lines {
            row.origin.x -= px(x);
        }
        Layout {
            text: self.content.clone(),
            bounds,
            height,
            lines,
            x,
            first,
        }
    }
}

struct TextElement {
    input: Entity<TextInput>,
}
impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = Rc<Layout>;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (w.line_height() * self.input.read(cx).rows as f32).into();
        (w.request_layout(style, [], cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        b: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) -> Rc<Layout> {
        Rc::new(self.input.read(cx).layout(b, w))
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        b: Bounds<Pixels>,
        _: &mut (),
        l: &mut Rc<Layout>,
        w: &mut Window,
        cx: &mut App,
    ) {
        let input = self.input.read(cx);
        let focus = input.focus.clone();
        let selection = input.selection();
        let cursor = selection.is_empty();
        let active = focus.is_focused(w);
        w.handle_input(&focus, ElementInputHandler::new(b, self.input.clone()), cx);
        if active {
            crate::probe::text_input_ready(b, w);
        }
        w.with_content_mask(Some(ContentMask { bounds: b }), |w| {
            if !cursor || active {
                let color = if cursor {
                    rgba(0x549bfaff)
                } else if active {
                    rgba(0x4588ee66)
                } else {
                    rgba(0x7086a23f)
                };
                for area in l.rectangles(selection) {
                    w.paint_quad(fill(area, color));
                }
            }
            for row in &l.lines {
                let _ = row
                    .line
                    .paint(row.origin, l.height, TextAlign::Left, None, w, cx);
            }
        });
        self.input.update(cx, |s, _| {
            s.last = Some(l.clone());
            s.first = l.first;
            s.x = l.x;
            s.follow = false;
        });
    }
}
impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("edit")
            .track_focus(&self.focus)
            .key_context("TextInput")
            .role(if self.multiline {
                Role::MultilineTextInput
            } else {
                Role::TextInput
            })
            .aria_label(self.placeholder.clone())
            .cursor(CursorStyle::IBeam)
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .line_height(px(20.))
            .p(px(4.))
            .h(px(8. + self.rows as f32 * 20.))
            .on_key_down(cx.listener(Self::keys))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::context_menu))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.selecting = false),
            )
            .on_scroll(cx.listener(|s, e: &ScrollEvent, w, cx| {
                if s.multiline {
                    let delta = e.delta.pixel_delta(w.line_height());
                    if delta.y == px(0.) {
                        return;
                    }
                    let shift = wheel_rows(&mut s.wheel_rows, -(delta.y / w.line_height()));
                    cx.stop_propagation();
                    if shift != 0 {
                        s.first = s.first.saturating_add_signed(shift);
                        s.follow = false;
                        cx.notify();
                    }
                }
            }))
            .child(TextElement { input: cx.entity() })
    }
}

#[cfg(test)]
mod tests {
    use super::{rejects_line, viewport, wheel_rows};
    #[test]
    fn a_verbatim_single_line_rejects_only_unrepresentable_insertions() {
        for text in ["\r", "first\nsecond", "abc\0def"] {
            assert!(rejects_line(true, text));
            assert!(!rejects_line(false, text));
        }
        for text in ["", " 中文 ", "字", r"^\[abc\]$", r"\n", "--all --ext-diff"] {
            assert!(!rejects_line(true, text));
        }
    }
    #[test]
    fn view_has_no_hidden_row_allocations_and_keeps_trailing_line() {
        let data = "中文\n".repeat(10000);
        let (top, caret, visible) = viewport(&data, data.len(), 0, 4, true);
        assert_eq!((top, caret, visible.len()), (9997, 10000, 4));
        assert_eq!(&data[visible[2].clone()], "中文");
        assert_eq!(visible[3], data.len()..data.len());
        assert_eq!(
            viewport("a\nb\n", 0, usize::MAX, 2, false),
            (1, 0, vec![2..3, 4..4])
        );
        assert_eq!(
            viewport("", 0, 8, 5, true),
            (0, 0, vec![std::ops::Range { start: 0, end: 0 }])
        );
    }
    #[test]
    fn small_scroll_deltas_accumulate_and_switch_direction() {
        let mut value = 0.;
        assert_eq!(wheel_rows(&mut value, 0.45), 0);
        assert_eq!(wheel_rows(&mut value, 0.7), 1);
        assert_eq!(wheel_rows(&mut value, -0.6), 0);
        assert_eq!(wheel_rows(&mut value, -0.5), -1);
        assert_eq!(wheel_rows(&mut value, 3.), 3);
    }
}
