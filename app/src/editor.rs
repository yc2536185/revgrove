//! Editing state for single-line controls and the commit message field.
//! Selections are byte offsets into UTF-8. Only the IME boundary uses UTF-16.
use gpui::SharedString;
use std::{
    collections::VecDeque,
    ops::Range,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

const HISTORY_BYTES: usize = 4 * 1024 * 1024;
const HISTORY_EDITS: usize = 160;

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct EditState {
    pub content: SharedString,
    pub caret: usize,
    pub anchor: usize,
}
impl EditState {
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
}

#[derive(Default)]
pub struct Editor {
    pub state: EditState,
    pub multiline: bool,
    pub marked: Option<Range<usize>>,
    composing: Option<EditState>,
    undo: VecDeque<EditState>,
    redo: Vec<EditState>,
    typed: Option<Instant>,
    desired_column: Option<usize>,
}
impl std::ops::Deref for Editor {
    type Target = EditState;
    fn deref(&self) -> &EditState {
        &self.state
    }
}

fn normalize(text: &str, multiline: bool) -> SharedString {
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "");
    if multiline {
        normalized.into()
    } else {
        normalized.replace('\n', " ").into()
    }
}

#[derive(Clone, Copy)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Start,
    End,
    Top,
    Bottom,
}

impl Editor {
    pub fn set(&mut self, text: &str) {
        let multi = self.multiline;
        *self = Self {
            multiline: multi,
            ..Self::default()
        };
        self.state.content = normalize(text, multi);
        self.state.caret = self.content.len();
        self.state.anchor = self.caret;
    }
    pub fn utf16(&self, offset: usize) -> usize {
        self.content[..self
            .content
            .floor_char_boundary(offset.min(self.content.len()))]
            .encode_utf16()
            .count()
    }
    fn utf8(&self, target: usize) -> usize {
        let mut units = 0;
        for (i, c) in self.content.char_indices() {
            if units >= target {
                return i;
            }
            units += c.len_utf16();
        }
        self.content.len()
    }
    pub fn native_range(&self, range: Range<usize>) -> Range<usize> {
        self.utf16(range.start)..self.utf16(range.end)
    }
    pub fn byte_range(&self, range: Range<usize>) -> Range<usize> {
        self.utf8(range.start.min(range.end))..self.utf8(range.end.max(range.start))
    }
    pub fn line_at(&self, pos: usize) -> Range<usize> {
        let pos = self
            .content
            .floor_char_boundary(pos.min(self.content.len()));
        let start = self.content[..pos].rfind('\n').map_or(0, |i| i + 1);
        let end = self.content[pos..]
            .find('\n')
            .map_or(self.content.len(), |i| i + pos);
        start..end
    }
    pub fn word_at(&self, pos: usize) -> Range<usize> {
        if self.content.is_empty() {
            return 0..0;
        }
        let pos = pos.min(self.content.len() - 1);
        self.content
            .split_word_bound_indices()
            .find_map(|(start, s)| {
                let end = start + s.len();
                (start <= pos && pos < end).then_some(start..end)
            })
            .unwrap_or(0..0)
    }
    fn prior_grapheme(&self, pos: usize) -> usize {
        self.content[..pos]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(start, _)| start)
    }
    fn next_grapheme(&self, pos: usize) -> usize {
        self.content[pos..]
            .graphemes(true)
            .next()
            .map_or(pos, |s| pos + s.len())
    }
    pub fn select(&mut self, anchor: usize, caret: usize) {
        let clamp = |x: usize| self.content.floor_char_boundary(x.min(self.content.len()));
        (self.state.anchor, self.state.caret) = (clamp(anchor), clamp(caret));
        self.typed = None;
        self.desired_column = None;
    }
    pub fn move_to(&mut self, dest: usize, extend: bool) {
        self.select(if extend { self.anchor } else { dest }, dest)
    }
    pub fn navigate(&mut self, motion: Motion, extend: bool) {
        use Motion::*;
        let range = self.selection();
        let pos = self.caret;
        let mut vertical = None;
        let next = match motion {
            Left if !extend && !range.is_empty() => range.start,
            Right if !extend && !range.is_empty() => range.end,
            Left => self.prior_grapheme(pos),
            Right => self.next_grapheme(pos),
            WordLeft => self.content[..pos]
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(start, _)| start),
            WordRight => self.content[pos..]
                .unicode_word_indices()
                .find(|(i, _)| *i > 0)
                .map_or(self.content.len(), |(start, _)| pos + start),
            Top => 0,
            Bottom => self.content.len(),
            Start => self.line_at(pos).start,
            End => self.line_at(pos).end,
            Up | Down => {
                let row = self.line_at(pos);
                let col = self
                    .desired_column
                    .unwrap_or_else(|| self.content[row.start..pos].graphemes(true).count());
                vertical = Some(col);
                let other = match motion {
                    Up if row.start > 0 => self.line_at(row.start - 1),
                    Down if row.end < self.content.len() => self.line_at(row.end + 1),
                    _ => return,
                };
                self.content[other.clone()]
                    .grapheme_indices(true)
                    .nth(col)
                    .map_or(other.end, |(idx, _)| other.start + idx)
            }
        };
        self.move_to(next, extend);
        self.desired_column = vertical;
    }
    pub fn page(&mut self, down: bool, rows: usize, extend: bool) {
        let direction = if down { Motion::Down } else { Motion::Up };
        for _ in 0..rows.saturating_sub(1).max(1) {
            let before = self.caret;
            self.navigate(direction, extend);
            if self.caret == before {
                break;
            }
        }
    }

    fn remember(&mut self, state: EditState) {
        self.redo.clear();
        if state.content.len() > HISTORY_BYTES {
            self.undo.clear();
            return;
        }
        let mut bytes =
            state.content.len() + self.undo.iter().map(|s| s.content.len()).sum::<usize>();
        while self.undo.len() >= HISTORY_EDITS || bytes > HISTORY_BYTES {
            if let Some(first) = self.undo.pop_front() {
                bytes -= first.content.len()
            } else {
                break;
            }
        }
        self.undo.push_back(state);
    }
    pub fn can_undo(&self, redo: bool) -> bool {
        if redo {
            !self.redo.is_empty()
        } else {
            !self.undo.is_empty()
        }
    }
    pub fn undo(&mut self, redo: bool) {
        self.finish_ime();
        if redo {
            if let Some(next) = self.redo.pop() {
                self.undo
                    .push_back(std::mem::replace(&mut self.state, next));
            }
        } else if let Some(prev) = self.undo.pop_back() {
            self.redo.push(std::mem::replace(&mut self.state, prev));
        }
        self.typed = None;
        self.desired_column = None;
    }
    fn substitute(&mut self, range: Range<usize>, text: &str) {
        let mut value = String::with_capacity(self.content.len() - range.len() + text.len());
        value.push_str(&self.content[..range.start]);
        value.push_str(text);
        value.push_str(&self.content[range.end..]);
        let end = range.start + text.len();
        self.state = EditState {
            content: value.into(),
            caret: end,
            anchor: end,
        };
        self.desired_column = None;
    }
    fn replacement_range(&self, native: Option<Range<usize>>) -> Range<usize> {
        native
            .map(|r| self.byte_range(r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection())
    }
    pub fn replace(&mut self, native: Option<Range<usize>>, text: &str) {
        let text = normalize(text, self.multiline);
        let typing = native.is_none()
            && self.composing.is_none()
            && self.selection().is_empty()
            && text.chars().count() == 1
            && !text.contains(char::is_whitespace);
        let range = self.replacement_range(native);
        let prev = self.composing.take().unwrap_or_else(|| self.state.clone());
        self.marked = None;
        self.substitute(range, &text);
        if self.content == prev.content {
            return;
        }
        if !typing
            || self
                .typed
                .is_none_or(|time| time.elapsed() >= Duration::from_millis(650))
        {
            self.remember(prev)
        }
        self.typed = typing.then(Instant::now);
    }
    pub fn delete(&mut self, back: bool, word: bool) {
        if self.selection().is_empty() {
            let motion = match (back, word) {
                (true, true) => Motion::WordLeft,
                (true, false) => Motion::Left,
                (false, true) => Motion::WordRight,
                _ => Motion::Right,
            };
            let before = self.state.clone();
            self.navigate(motion, true);
            let range = self.selection();
            if range.is_empty() {
                return;
            }
            self.remember(before);
            self.substitute(range, "");
        } else {
            self.replace(None, "")
        }
    }
    /// An empty, implicit platform result while preediting is a cancellation.
    /// Restore both selection endpoints. Normal deletions and explicit native
    /// replacement ranges continue through replace().
    pub fn replace_input(&mut self, range: Option<Range<usize>>, text: &str) {
        if range.is_none() && text.is_empty() && (cfg!(windows) || self.composing.is_some()) {
            self.cancel_ime();
            return;
        }
        self.replace(range, text)
    }
    fn cancel_ime(&mut self) {
        if let Some(before) = self.composing.take() {
            self.state = before;
            self.marked = None;
            self.typed = None;
            self.desired_column = None;
        }
    }
    pub fn compose(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        native_selection: Option<Range<usize>>,
    ) {
        self.typed = None;
        if text.is_empty() && range.is_none() {
            self.cancel_ime();
            return;
        }
        let text = normalize(text, self.multiline);
        let range = self.replacement_range(range);
        let start = range.start;
        if self.composing.is_none() {
            self.composing = Some(self.state.clone())
        }
        self.substitute(range, &text);
        self.marked = (!text.is_empty()).then_some(start..start + text.len());
        if let Some(selection) = native_selection {
            let len = text.encode_utf16().count();
            let base = self.utf16(start);
            let r = self.byte_range(base + selection.start.min(len)..base + selection.end.min(len));
            self.select(r.start, r.end)
        }
        if self.marked.is_none() {
            self.finish_ime()
        }
    }
    pub fn finish_ime(&mut self) {
        self.marked = None;
        if let Some(before) = self.composing.take()
            && before.content != self.content
        {
            self.remember(before)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelled_preedit_preserves_reversed_selection_history_and_redo() {
        for via_result in [false, true] {
            let mut e = Editor {
                multiline: true,
                ..Default::default()
            };
            e.set("保留🚲\n原来的文字");
            let left = "保留🚲\n".len();
            e.select(e.content.len(), left);
            let original = e.state.clone();
            e.replace(None, "替换");
            e.undo(false);
            assert_eq!(e.state, original);
            e.compose(None, "yuan", Some(0..4));
            e.compose(None, "预编辑", Some(3..3));
            if via_result {
                e.replace_input(None, "")
            } else {
                e.compose(None, "", None)
            }
            assert_eq!(e.state, original);
            assert!(e.marked.is_none());
            #[cfg(windows)]
            {
                e.replace_input(None, "");
                assert_eq!(e.state, original)
            }
            assert!(!e.can_undo(false) && e.can_undo(true));
            e.undo(true);
            assert_eq!(e.content.as_ref(), "保留🚲\n替换");
            e.replace_input(Some(0..2), "");
            assert_eq!(e.content.as_ref(), "🚲\n替换");
        }
    }
    #[test]
    fn page_motion_keeps_grapheme_column_and_selection_across_short_rows() {
        let mut e = Editor {
            multiline: true,
            ..Default::default()
        };
        e.set("😀aBC\n1\n\n中🚲文Z\n\nabcde");
        e.move_to("😀a".len(), false);
        e.page(true, 4, true);
        assert_eq!(&e.content[e.selection()], "BC\n1\n\n中🚲");
        e.page(true, 4, true);
        assert_eq!(&e.content[e.caret..], "cde");
        e.page(false, 6, true);
        assert_eq!(e.caret, "😀a".len());
        assert!(e.selection().is_empty());
        e.page(true, 2, false);
        assert_eq!(&e.content[..e.caret], "😀aBC\n1");
    }
    #[test]
    fn ime_converts_to_bytes_once_and_undoes_the_whole_word() {
        let mut e = Editor::default();
        e.set("a🌕发b");
        e.select(5, 8);
        e.compose(None, "zhong", Some(1..3));
        assert_eq!(e.native_range(e.selection()), 4..6);
        e.compose(None, "中国", Some(2..2));
        assert_eq!(e.marked, Some(5..11));
        e.replace(None, "中国");
        assert_eq!(e.content.as_ref(), "a🌕中国b");
        e.undo(false);
        assert_eq!(e.content.as_ref(), "a🌕发b");
        assert_eq!(e.selection(), 5..8);
        e.undo(true);
        assert_eq!(e.content.as_ref(), "a🌕中国b");
    }
    #[test]
    fn crlf_and_reverse_selections() {
        let mut e = Editor::default();
        e.set("a\r\nb\rc");
        assert_eq!(e.content.as_ref(), "a b c");
        e.multiline = true;
        e.set("中\r\n🚲\rc");
        assert_eq!(e.content.as_ref(), "中\n🚲\nc");
        e.select(e.content.len(), 0);
        e.replace(None, "ABC");
        assert_eq!(e.content.as_ref(), "ABC");
        e.undo(false);
        assert_eq!(e.caret, 0);
        assert_eq!(e.anchor, e.content.len());
    }
    #[test]
    fn deletes_graphemes_not_emoji_parts() {
        let mut e = Editor::default();
        e.set("中👩‍💻a\u{301}");
        e.delete(true, false);
        e.delete(true, false);
        assert_eq!(e.content.as_ref(), "中");
        e.undo(false);
        assert_eq!(e.content.as_ref(), "中👩‍💻");
        e.move_to(0, false);
        e.delete(false, false);
        assert_eq!(e.content.as_ref(), "👩‍💻");
        e.delete(false, false);
        assert!(e.content.is_empty());
    }
    #[test]
    fn vertical_motion_retains_target_across_short_lines() {
        let mut e = Editor {
            multiline: true,
            ..Editor::default()
        };
        e.set("abcde\n中\n😀x中z");
        e.move_to(3, false);
        e.navigate(Motion::Down, false);
        assert_eq!(e.caret, "abcde\n中".len());
        e.navigate(Motion::Down, false);
        assert_eq!(e.caret, "abcde\n中\n😀x中".len());
        e.navigate(Motion::Start, true);
        assert_eq!(&e.content[e.selection()], "😀x中");
    }
    #[test]
    fn native_ranges_clamp_and_typed_runs_undo() {
        let mut e = Editor::default();
        e.set("x🌕你");
        assert_eq!(e.byte_range(2..999), 5..8);
        assert_eq!(e.byte_range(usize::MAX..usize::MAX), 8..8);
        e.replace(None, "a");
        e.replace(None, "b");
        e.undo(false);
        assert_eq!(e.content.as_ref(), "x🌕你");
        e.replace(None, "c");
        e.undo(true);
        assert_eq!(e.content.as_ref(), "x🌕你c");
    }
}
