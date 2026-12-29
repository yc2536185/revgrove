//! Navigating source lines and selecting display text. Display offsets are
//! UTF-8 byte positions, distinct from indexes into the original patch.

use crate::{DiffDocument, DiffEncoding, DiffLine, LineKind, TextMetrics};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Side {
    #[default]
    Unified,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub struct TextPoint {
    /// Index in the unified patch, even when viewing a split row.
    pub index: usize,
    pub byte: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TextSelection {
    pub side: Side,
    pub anchor: TextPoint,
    pub head: TextPoint,
}

impl TextSelection {
    pub fn ordered(self) -> (TextPoint, TextPoint) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// Display byte range on a row, without inserting a newline at soft wraps.
    pub fn on_row(self, index: usize, side: Side, len: usize) -> Option<Range<usize>> {
        if self.side != side && side != Side::Unified {
            return None;
        }
        let (a, b) = self.ordered();
        if !(a.index..=b.index).contains(&index) {
            return None;
        }
        let start = if index == a.index { a.byte } else { 0 };
        let end = if index == b.index { b.byte } else { len };
        (start <= end && end <= len).then_some(start..end)
    }
}

impl TextMetrics {
    /// Copy from the same decoded lines used to lay out the visible rows.
    pub fn selected_text(
        &self,
        doc: &DiffDocument,
        selection: TextSelection,
        visible: impl Fn(usize) -> bool,
    ) -> Option<String> {
        doc.selected_from(selection, visible, |index| self.line(doc, index))
    }
}

const STRIDE: usize = 128;

/// The last source number reached in each group of physical patch rows.
/// A block of opposite-side edits may repeat the previous maximum. Finding
/// the first block which reached a number keeps the final scan bounded.
#[derive(Debug, Default)]
pub(super) struct Locations(Vec<[u32; 2]>);

impl Locations {
    pub(super) fn build(lines: &[crate::LineInfo]) -> Self {
        if lines.len() <= STRIDE {
            return Self::default();
        }
        let mut blocks = Vec::with_capacity(lines.len().div_ceil(STRIDE));
        let mut last = [0; 2];
        for block in lines.chunks(STRIDE) {
            for line in block {
                for (high, number) in last.iter_mut().zip([line.old, line.new]) {
                    if number != 0 {
                        if number <= *high {
                            // Combined file lists may restart numbering.
                            // Preserve the first matching hunk in that case.
                            return Self::default();
                        }
                        *high = number;
                    }
                }
            }
            blocks.push(last);
        }
        Self(blocks)
    }
}

impl DiffDocument {
    /// Resolve a file line to its physical patch row. Lines outside a displayed
    /// hunk have no corresponding row. Unified searches prefer the new side.
    pub fn source_index(&self, side: Side, number: u32) -> Option<usize> {
        if number == 0 {
            return None;
        }
        if side == Side::Unified {
            return self
                .source_index(Side::Right, number)
                .or_else(|| self.source_index(Side::Left, number));
        }
        if !self.locations.0.is_empty() {
            let column = usize::from(side == Side::Right);
            let block = self.locations.0.partition_point(|b| b[column] < number);
            let start = block * STRIDE;
            return self
                .lines
                .get(start..)?
                .iter()
                .take(STRIDE)
                .position(|info| [info.old, info.new][column] == number)
                .map(|i| start + i);
        }
        self.hunks.iter().find_map(|h| {
            let (start, count) = match side {
                Side::Left => (h.old_start, h.old_count),
                _ => (h.new_start, h.new_count),
            };
            if number.checked_sub(start)? >= count {
                return None;
            }
            (h.header + 1..h.end).find(|&i| {
                let info = &self.lines[i];
                (if side == Side::Left {
                    info.old
                } else {
                    info.new
                }) == number
            })
        })
    }

    /// Navigate by actual hunk boundaries, wrapping at both ends.
    pub fn adjacent_hunk(&self, from: Option<usize>, backwards: bool) -> Option<usize> {
        let count = self.hunks.len();
        if count == 0 {
            return None;
        }
        let current = from.map_or(0, |i| self.hunks.partition_point(|h| h.header <= i));
        let next = if !backwards {
            current % count
        } else if current == 0 {
            count - 1
        } else if from.is_some_and(|i| i >= self.hunks[current - 1].end) {
            current - 1
        } else {
            (current + count - 2) % count
        };
        Some(self.hunks[next].header)
    }

    /// Copy the visible source text, preserving tabs and excluding diff signs,
    /// paired lines from the opposite side, hidden rows and visual soft wraps.
    pub fn selected_text(
        &self,
        encoding: DiffEncoding,
        selection: TextSelection,
        visible: impl Fn(usize) -> bool,
    ) -> Option<String> {
        self.selected_from(selection, visible, |index| {
            self.line_encoded(index, encoding)
        })
    }

    fn selected_from<'a>(
        &self,
        selection: TextSelection,
        visible: impl Fn(usize) -> bool,
        line: impl Fn(usize) -> Option<DiffLine<'a>>,
    ) -> Option<String> {
        let (a, b) = selection.ordered();
        if a == b || b.index >= self.len() {
            return None;
        }
        let mut output = String::new();
        let mut first = true;
        for index in a.index..=b.index {
            // A source selection may cross hunk and EOF indicators. Do not
            // inject these rows or an extra newline into the copied text.
            if (a.index != b.index && !self.kind(index)?.is_source()) || !visible(index) {
                continue;
            }
            if selection.side != Side::Unified {
                let row = self.split_index(index)?;
                let [left, right] = self.split_indices(row)?;
                let expected = if selection.side == Side::Left {
                    left
                } else {
                    right
                };
                if expected != Some(index) {
                    continue;
                }
            }
            let line = line(index)?;
            let range = selection.on_row(index, selection.side, line.text.len())?;
            if !first {
                output.push_str("\r\n");
            }
            output.push_str(line.text.get(range)?);
            first = false;
        }
        (!first).then_some(output)
    }

    /// Resolve a slice of the decoded line to its original absolute byte
    /// range. A damaged GB18030 row has no unambiguous partial mapping.
    /// Never use display selections as a substitute for index-based staging.
    pub fn raw_text_range(
        &self,
        index: usize,
        encoding: DiffEncoding,
        range: Range<usize>,
    ) -> Option<Range<usize>> {
        let line = self.line_encoded(index, encoding)?;
        line.text.get(range.clone())?;
        let info = self.lines.get(index)?;
        let mut raw = self.display_bytes(index)?;
        let mut start = info.start + info.kind.prefix().len();
        if encoding == DiffEncoding::Utf8Bom
            && (info.old == 1 || info.new == 1)
            && let Some(body) = raw.strip_prefix(b"\xef\xbb\xbf")
        {
            start += 3;
            raw = body;
        }
        if range == (0..line.text.len()) {
            return Some(start..start + raw.len());
        }
        if raw == line.text.as_bytes() {
            return Some(start + range.start..start + range.end);
        }
        let is_gb = encoding == DiffEncoding::Gb18030
            && matches!(
                info.kind,
                LineKind::Context | LineKind::Addition | LineKind::Deletion | LineKind::Hunk
            );
        if is_gb && encoding_rs::GB18030.decode_without_bom_handling(raw).1 {
            return None;
        }
        let offset = |target| {
            if is_gb {
                gb_offset(raw, &line.text, target)
            } else {
                lossy_offset(raw, target)
            }
        };
        Some(start + offset(range.start)?..start + offset(range.end)?)
    }
}

// Both input and output have already passed encoding_rs validation. GBK
// characters use two bytes, GB18030 extensions use lead-digit-lead-digit.
fn gb_offset(raw: &[u8], text: &str, target: usize) -> Option<usize> {
    let mut pos = 0;
    for _ in text.get(..target)?.chars() {
        pos += match raw.get(pos)? {
            0x00..=0x80 => 1,
            _ if raw.get(pos + 1)?.is_ascii_digit() => 4,
            _ => 2,
        };
    }
    (pos <= raw.len()).then_some(pos)
}

fn lossy_offset(raw: &[u8], target: usize) -> Option<usize> {
    let (mut source, mut display) = (0, 0);
    for chunk in raw.utf8_chunks() {
        let valid = chunk.valid().len();
        if target >= display && target <= display + valid {
            return Some(source + (target - display));
        }
        source += valid + chunk.invalid().len();
        display += valid
            + if chunk.invalid().is_empty() {
                0
            } else {
                char::REPLACEMENT_CHARACTER.len_utf8()
            };
    }
    (target == display).then_some(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_and_hunk_locations_do_not_invent_hidden_lines() {
        let doc = DiffDocument::parse(
            b"header\n@@ -2,2 +2,2 @@\n-a\n+b\n c\n@@ -20 +20 @@\n-z\n+w\n".to_vec(),
        );
        assert_eq!(doc.source_index(Side::Left, 2), Some(2));
        assert_eq!(doc.source_index(Side::Unified, 2), Some(3));
        assert_eq!(doc.source_index(Side::Right, 11), None);
        assert_eq!(doc.source_index(Side::Left, 0), None);
        assert_eq!(doc.adjacent_hunk(None, false), Some(1));
        assert_eq!(doc.adjacent_hunk(None, true), Some(5));
        assert_eq!(doc.adjacent_hunk(Some(2), false), Some(5));
        assert_eq!(doc.adjacent_hunk(Some(6), false), Some(1));
        assert_eq!(doc.adjacent_hunk(Some(1), true), Some(5));
        assert_eq!(doc.adjacent_hunk(Some(7), true), Some(1));
        assert_eq!(DiffDocument::default().adjacent_hunk(None, true), None);
    }

    #[test]
    fn reversed_drag_uses_only_the_selected_side_and_visible_rows() {
        let doc = DiffDocument::parse(
            "@@ -1,3 +1,3 @@\n 起点\n-旧\n+新\n 尾\\t行\n"
                .replace("\\t", "\t")
                .into_bytes(),
        );
        let mut selection = TextSelection {
            side: Side::Right,
            anchor: TextPoint { index: 4, byte: 4 },
            head: TextPoint { index: 1, byte: 3 },
        };
        assert_eq!(
            doc.selected_text(DiffEncoding::Utf8, selection, |_| true)
                .as_deref(),
            Some("点\r\n新\r\n尾\t")
        );
        selection.side = Side::Left;
        assert_eq!(
            doc.selected_text(DiffEncoding::Utf8, selection, |_| true)
                .as_deref(),
            Some("点\r\n旧\r\n尾\t")
        );
        assert_eq!(
            doc.selected_text(DiffEncoding::Utf8, selection, |i| i != 2)
                .as_deref(),
            Some("点\r\n尾\t")
        );
        selection.head.byte = 2;
        assert_eq!(
            doc.selected_text(DiffEncoding::Utf8, selection, |_| true),
            None
        );
    }

    #[test]
    fn cross_hunk_copy_skips_headers_eof_markers_and_the_opposite_side() {
        let doc=DiffDocument::parse(b"@@ -1 +1 @@\n-old\n+new\n@@ -9 +9 @@\n-tail\n\\ No newline at end of file\n+next\n\\ No newline at end of file\n".to_vec());
        assert!(doc.issues().is_empty());
        for (side, first, last, want) in [
            (Side::Left, 1, 4, "ld\r\ntai"),
            (Side::Right, 2, 6, "ew\r\nnex"),
            (Side::Unified, 1, 6, "ld\r\nnew\r\ntail\r\nnex"),
        ] {
            let range = TextSelection {
                side,
                anchor: TextPoint {
                    index: last,
                    byte: 3,
                },
                head: TextPoint {
                    index: first,
                    byte: 1,
                },
            };
            assert_eq!(
                doc.selected_text(DiffEncoding::Utf8, range, |_| true)
                    .as_deref(),
                Some(want)
            );
        }
    }

    #[test]
    fn sparse_locations_find_each_side_over_long_opposite_runs_gaps_and_eof() {
        let mut raw = "@@ -1,2048 +1,2048 @@\n".to_string();
        raw.push_str(&"-old\n".repeat(2048));
        raw.push_str(&"+new\n".repeat(2048));
        raw.push_str("@@ -6000 +7000 @@\n-tail\n\\ No newline at end of file\n+last\n\\ No newline at end of file\n");
        let doc = DiffDocument::parse(raw.into_bytes());
        assert!(doc.issues().is_empty());
        assert_eq!(doc.locations.0.len(), doc.len().div_ceil(super::STRIDE));
        for n in 1..=2048 {
            assert_eq!(doc.source_index(Side::Left, n), Some(n as usize));
            assert_eq!(doc.source_index(Side::Right, n), Some(2048 + n as usize));
        }
        assert_eq!(doc.source_index(Side::Unified, 2048), Some(4096));
        assert_eq!(doc.source_index(Side::Unified, 2049), None);
        assert_eq!(doc.source_index(Side::Left, 6000), Some(4098));
        assert_eq!(doc.source_index(Side::Right, 7000), Some(4100));
        assert_eq!(doc.source_index(Side::Right, u32::MAX), None);
    }

    #[test]
    fn repeated_file_numbers_keep_the_first_matching_hunk() {
        let raw = format!(
            "@@ -1,160 +1,160 @@\n{}diff --git a/b b/b\n@@ -1 +1 @@\n-a\n+b\n",
            " context\n".repeat(160)
        );
        let doc = DiffDocument::parse(raw.into_bytes());
        assert!(doc.locations.0.is_empty());
        assert_eq!(doc.source_index(Side::Unified, 1), Some(1));
    }

    #[test]
    fn decoded_selections_map_to_original_bytes_without_eol_or_prefix() {
        for (raw, enc, range, bytes) in [
            (
                b"+\xef\xbb\xbfabc\r\n".as_slice(),
                DiffEncoding::Utf8Bom,
                0..2,
                b"ab".as_slice(),
            ),
            (b"+a\xffb\r\n", DiffEncoding::Utf8, 1..4, b"\xff"),
            (
                b"+\xd6\xd0\xce\xc4\x950\xd82\n",
                DiffEncoding::Gb18030,
                3..10,
                b"\xce\xc4\x950\xd82",
            ),
        ] {
            let doc = DiffDocument::parse([b"@@ -0,0 +1 @@\n".as_slice(), raw].concat());
            let span = doc.raw_text_range(1, enc, range).unwrap();
            assert_eq!(&doc.raw()[span], bytes);
            assert!(doc.raw_text_range(1, enc, 0..usize::MAX).is_none());
        }
    }
}
