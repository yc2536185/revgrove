//! Keyboard selection moves in decoded source coordinates. A soft wrap is
//! never a newline, and an empty cell on the other side is never a target.
use revgrove_diff::{DiffDocument, Side, TextMetrics, TextPoint, TextSelection, ViewRows};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
    First,
    Last,
    All,
}

// Text layout can provide a character position inside a grapheme, for
// example between a base letter and its combining accent. Start at the
// boundary of that cluster, even on very long lines.
fn boundary(text: &str, byte: usize) -> Option<usize> {
    if !text.is_char_boundary(byte) {
        return None;
    }
    let mut cursor = GraphemeCursor::new(byte, text.len(), true);
    if cursor.is_boundary(text, 0).ok()? {
        Some(byte)
    } else {
        cursor.prev_boundary(text, 0).ok()?
    }
}

impl Motion {
    pub(crate) fn shortcut(key: &str, ctrl: bool, shift: bool) -> Option<Self> {
        Some(match (ctrl, shift, key) {
            (true, false, "a") => Self::All,
            (false, true, "left") => Self::Left,
            (false, true, "right") => Self::Right,
            (true, true, "left") => Self::WordLeft,
            (true, true, "right") => Self::WordRight,
            (false, true, "up") => Self::Up,
            (false, true, "down") => Self::Down,
            (false, true, "home") => Self::Home,
            (false, true, "end") => Self::End,
            (true, true, "home") => Self::First,
            (true, true, "end") => Self::Last,
            _ => return None,
        })
    }

    pub(crate) fn apply(
        self,
        doc: &DiffDocument,
        metrics: &TextMetrics,
        rows: &ViewRows,
        mut selected: TextSelection,
        desired_column: Option<usize>,
    ) -> Option<(TextSelection, Option<usize>)> {
        use Motion::*;
        let side = selected.side;
        if rows.is_unified() != (side == Side::Unified) {
            return None;
        }
        let pane = usize::from(side == Side::Right);
        for point in [&mut selected.anchor, &mut selected.head] {
            let row = rows.locate(doc, *point)?;
            if rows.indices(doc, row)?[pane] != Some(point.index)
                || !doc.kind(point.index)?.is_source()
            {
                return None;
            }
            point.byte = boundary(&metrics.line(doc, point.index)?.text, point.byte)?;
        }
        let TextPoint { index, byte } = selected.head;
        let line = metrics.line(doc, index)?;
        let text = line.text.as_ref();
        let mut column = None;
        let edge = |index, end| {
            let byte = if end {
                metrics.line(doc, index)?.text.len()
            } else {
                0
            };
            Some(TextPoint { index, byte })
        };
        let limit = |end| edge(rows.adjacent_source(doc, side, None, end)?, end);
        let adjacent = |back| rows.adjacent_source(doc, side, Some(index), back);
        selected.head = match self {
            All => {
                selected.anchor = limit(false)?;
                limit(true)?
            }
            First | Last => limit(self == Last)?,
            Home | End => edge(index, self == End)?,
            Up | Down => {
                let goal = match desired_column {
                    Some(value) => value,
                    None => metrics.column(index, text, byte)?,
                };
                column = Some(goal);
                if let Some(index) = adjacent(self == Up) {
                    let next = metrics.line(doc, index)?;
                    let pos = metrics.window(index, &next.text, goal..goal).bytes.start;
                    TextPoint {
                        index,
                        byte: boundary(&next.text, pos)?,
                    }
                } else {
                    edge(index, self == Down)?
                }
            }
            Left | WordLeft if byte == 0 => match adjacent(true) {
                Some(prev) => edge(prev, true)?,
                None => selected.head,
            },
            Right | WordRight if byte == text.len() => match adjacent(false) {
                Some(next) => edge(next, false)?,
                None => selected.head,
            },
            Left | Right | WordLeft | WordRight => {
                let mut cursor = GraphemeCursor::new(byte, text.len(), true);
                let next = match self {
                    Left => cursor.prev_boundary(text, 0).ok()??,
                    Right => cursor.next_boundary(text, 0).ok()??,
                    WordLeft => text[..byte]
                        .unicode_word_indices()
                        .next_back()
                        .map_or(0, |(i, _)| i),
                    WordRight => text[byte..]
                        .unicode_word_indices()
                        .find(|(i, _)| *i > 0)
                        .map_or(text.len(), |(i, _)| byte + i),
                    _ => unreachable!(),
                };
                TextPoint {
                    index,
                    byte: boundary(text, next)?,
                }
            }
        };
        Some((selected, column))
    }
}

#[cfg(test)]
#[path = "keyboard_tests.rs"]
mod tests;
