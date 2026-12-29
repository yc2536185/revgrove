use crate::{DiffDocument, DiffEncoding, DiffLine, LineInfo, LineKind};

#[derive(Debug, Eq, PartialEq)]
pub struct SplitLine<'a> {
    pub left: Option<DiffLine<'a>>,
    pub right: Option<DiffLine<'a>>,
}

// A missing column always resolves to None through slice::get.
const EMPTY: usize = usize::MAX;

#[derive(Debug)]
pub(super) struct SplitIndex {
    rows: Vec<[usize; 2]>,
    unified_to_split: Vec<usize>,
    unbalanced: Vec<std::ops::Range<usize>>,
    changes: Vec<usize>,
}

impl DiffDocument {
    fn split_rows(&self) -> &SplitIndex {
        self.split.get_or_init(|| SplitIndex::build(&self.lines))
    }

    /// Building the split index is deferred until the first split or paired
    /// line request. Subsequent lookups in either direction take constant time.
    pub fn split_len(&self) -> usize {
        self.split_rows().rows.len()
    }

    /// First unified row of each contiguous edit, shared by both layouts.
    /// One @@ hunk can contain many edits. EOF markers never split a pair.
    /// This index is for reading only. Patch generation still uses hunks.
    pub fn change_starts(&self) -> &[usize] {
        &self.split_rows().changes
    }

    /// Find a split row from a unified row, e.g. when switching views.
    pub fn split_index(&self, index: usize) -> Option<usize> {
        self.split_rows().unified_to_split.get(index).copied()
    }

    /// Retrieve only row identifiers. Useful for filtering and virtualization
    /// without decoding either side.
    pub fn split_indices(&self, row: usize) -> Option<[Option<usize>; 2]> {
        Some(
            self.split_rows()
                .rows
                .get(row)?
                .map(|i| (i != EMPTY).then_some(i)),
        )
    }

    pub fn split_line(&self, index: usize) -> Option<SplitLine<'_>> {
        self.split_line_encoded(index, DiffEncoding::Utf8)
    }

    pub fn split_line_encoded(
        &self,
        index: usize,
        encoding: DiffEncoding,
    ) -> Option<SplitLine<'_>> {
        let &[left, right] = self.split_rows().rows.get(index)?;
        Some(SplitLine {
            left: self.line_encoded(left, encoding),
            right: self.line_encoded(right, encoding),
        })
    }

    /// Unified indexes of the deletion and addition on this row, if paired.
    pub fn change_pair(&self, index: usize) -> Option<(usize, usize)> {
        if !self.kind(index)?.is_change() {
            return None;
        }
        let row = self.split_index(index)?;
        let [left, right] = self.split_rows().rows[row];
        (left != EMPTY && right != EMPTY).then_some((left, right))
    }

    /// Do not guess which lines correspond if an edit block includes
    /// inserted or dropped rows. An EOF annotation never counts as a row.
    pub(super) fn inline_pair(&self, index: usize) -> Option<(usize, usize)> {
        let pair = self.change_pair(index)?;
        let skipped = &self.split_rows().unbalanced;
        let i = skipped.partition_point(|r| r.end <= index);
        (!skipped.get(i).is_some_and(|r| r.contains(&index))).then_some(pair)
    }
}

impl SplitIndex {
    fn build(lines: &[LineInfo]) -> Self {
        let mut map = Self {
            rows: Vec::with_capacity(lines.len()),
            unified_to_split: vec![0; lines.len()],
            unbalanced: vec![],
            changes: vec![],
        };
        let mut i = 0;
        while i < lines.len() {
            if !lines[i].kind.is_change() {
                // Only the right EOF is known for filtered context. Its
                // annotation remains separate from any following deletion.
                map.push(if lines[i].new_side_eof { EMPTY } else { i }, i);
                i += 1;
                continue;
            }

            // Keep EOF annotations outside the run, otherwise an old-side
            // marker can consume the row belonging to a real addition.
            let start = i;
            map.changes.push(start);
            let first = map.rows.len();
            let mut row = [first; 2];
            let mut marker = [EMPTY; 2];
            let mut column = 0;
            while i < lines.len()
                && (lines[i].kind.is_change() || lines[i].kind == LineKind::NoNewline)
            {
                if lines[i].kind == LineKind::NoNewline {
                    marker[column] = i;
                } else {
                    column = usize::from(lines[i].kind == LineKind::Addition);
                    let pos = row[column];
                    if pos == map.rows.len() {
                        map.rows.push([EMPTY; 2]);
                    }
                    map.rows[pos][column] = i;
                    map.unified_to_split[i] = pos;
                    row[column] += 1;
                }
                i += 1;
            }
            if row[0] != row[1] && row[0].min(row[1]) > first {
                map.unbalanced.push(start..i);
            }
            if marker != [EMPTY; 2] {
                map.push(marker[0], marker[1]);
            }
        }
        map
    }

    fn push(&mut self, left: usize, right: usize) {
        for index in [left, right] {
            if index != EMPTY {
                self.unified_to_split[index] = self.rows.len();
            }
        }
        self.rows.push([left, right]);
    }
}
