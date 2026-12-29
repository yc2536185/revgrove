use crate::{DiffDocument, Hunk, LineKind, without_eol};
use std::fmt;

/// Both directions generate a patch for direct application. Do not also pass
/// `--reverse` to Git.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatchDirection {
    /// Apply selected changes to the old side (stage a working tree diff).
    Forward,
    /// Undo selected changes on the new side (unstage an index diff).
    Reverse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatchError {
    Unsupported,
    Malformed,
    OutOfBounds,
    NoChanges,
    NoNewlineBoundary,
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "Partial staging requires one modified regular text file",
            Self::Malformed => "Cannot stage an incomplete or inconsistent patch",
            Self::OutOfBounds => "The selected line is outside the patch",
            Self::NoChanges => "Select at least one added or deleted line",
            Self::NoNewlineBoundary => {
                "Select the entire change at the unterminated end of the file"
            }
        })
    }
}

impl std::error::Error for PatchError {}

/// Generates a patch from Git's byte stream, never from display strings.
/// File creation, deletion, mode changes and renames require whole-file
/// staging. Run `git apply --cached --check` before applying the result.
pub struct PatchBuilder<'a> {
    doc: &'a DiffDocument,
}

/// Only meaningful partial operations for the indicated unified rows. The
/// actual patch must still pass build() and Git's index checks.
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct PatchChoices {
    pub lines: Option<(usize, usize)>,
    pub hunk: Option<usize>,
}

impl<'a> PatchBuilder<'a> {
    pub fn new(doc: &'a DiffDocument) -> Self {
        Self { doc }
    }

    pub fn choices(&self, first: usize, last: usize) -> PatchChoices {
        let hunks = self.doc.hunks();
        let Some(index) = hunks.partition_point(|h| h.header <= first).checked_sub(1) else {
            return PatchChoices::default();
        };
        if first > last
            || last >= self.doc.len()
            || !*self.doc.partial_file.get_or_init(|| self.header().is_ok())
        {
            return PatchChoices::default();
        }
        let hunk = &hunks[index];
        let changed = self.doc.lines[first..=last]
            .iter()
            .any(|line| line.kind.is_change());
        let header = first == last
            && first == hunk.header
            && self.doc.lines[hunk.header + 1..hunk.end]
                .iter()
                .any(|line| line.kind.is_change());
        PatchChoices {
            lines: changed.then_some((first, last)),
            hunk: ((changed || header) && last < hunk.end).then_some(index),
        }
    }

    /// Select by unified indexes. Context and header rows inside a selection
    /// are harmless, so a whole hunk can be passed as `hunk.header..hunk.end`.
    pub fn build(
        &self,
        selected: impl IntoIterator<Item = usize>,
        direction: PatchDirection,
    ) -> Result<Vec<u8>, PatchError> {
        let doc = self.doc;
        let mut output = self.header()?;
        let mut keep = vec![false; doc.len()];
        for index in selected {
            let slot = keep.get_mut(index).ok_or(PatchError::OutOfBounds)?;
            *slot = doc.lines[index].kind.is_change();
        }
        if !keep.contains(&true) {
            return Err(PatchError::NoChanges);
        }

        // Count only selected changes from previous hunks. The input side's
        // position is authoritative, since the other side includes changes
        // we may have omitted.
        let mut delta = 0i64;
        for hunk in doc.hunks() {
            if !keep[hunk.header..hunk.end].contains(&true) {
                continue;
            }
            let (start, count) = match direction {
                PatchDirection::Forward => (hunk.old_start, hunk.old_count),
                PatchDirection::Reverse => (hunk.new_start, hunk.new_count),
            };
            let (body, result_count) = self.body(hunk, &keep, direction)?;
            // An empty range is anchored on the line *before* the insertion.
            let before = i64::from(start) - i64::from(count != 0);
            let result_start = u32::try_from(before + delta + i64::from(result_count != 0))
                .map_err(|_| PatchError::Malformed)?;
            let header = format!("@@ -{start},{count} +{result_start},{result_count} @@\n");
            output.extend_from_slice(header.as_bytes());
            output.extend_from_slice(&body);
            delta += i64::from(result_count) - i64::from(count);
        }
        Ok(output)
    }

    fn header(&self) -> Result<Vec<u8>, PatchError> {
        let doc = self.doc;
        if doc.is_display_only() || doc.is_binary() {
            return Err(PatchError::Unsupported);
        }
        if !doc.issues().is_empty() || !doc.raw().ends_with(b"\n") {
            return Err(PatchError::Malformed);
        }
        let first = doc.hunks().first().ok_or(PatchError::Unsupported)?;
        let mut next = first.header;
        let mut previous = [0u64; 2];
        for h in doc.hunks() {
            if h.header != next {
                return Err(PatchError::Unsupported);
            }
            next = h.end;
            let old = u64::from(h.old_start) - u64::from(h.old_count != 0);
            let new = u64::from(h.new_start) - u64::from(h.new_count != 0);
            if old < previous[0] || new < previous[1] || old - previous[0] != new - previous[1] {
                return Err(PatchError::Malformed);
            }
            previous = [old + u64::from(h.old_count), new + u64::from(h.new_count)];
        }
        if next != doc.len() || first.header < 2 {
            return Err(PatchError::Unsupported);
        }

        // Preserve the exact path bytes, including Git's quoting and tabs.
        // Omit the original index hashes, which describe the *whole* change.
        let mut metadata = (0..first.header - 2)
            .map(|i| without_eol(doc.raw_line(i).unwrap()))
            .peekable();
        if metadata
            .peek()
            .is_some_and(|s| s.starts_with(b"diff --git "))
        {
            metadata.next();
        }
        if let Some(line) = metadata.next()
            && (!line.starts_with(b"index ")
                || !(line.ends_with(b" 100644") || line.ends_with(b" 100755"))
                || metadata.next().is_some())
        {
            return Err(PatchError::Unsupported);
        }
        let old = without_eol(doc.raw_line(first.header - 2).unwrap());
        let new = without_eol(doc.raw_line(first.header - 1).unwrap());
        let same_name = [
            (b"--- a/".as_slice(), b"+++ b/".as_slice()),
            (b"--- \"a/", b"+++ \"b/"),
        ]
        .into_iter()
        .any(|(a, b)| {
            old.strip_prefix(a)
                .is_some_and(|p| !p.is_empty() && new.strip_prefix(b) == Some(p))
        });
        if !same_name {
            return Err(PatchError::Unsupported);
        }
        Ok([old, b"\n", new, b"\n"].concat())
    }

    fn body(
        &self,
        hunk: &Hunk,
        keep: &[bool],
        direction: PatchDirection,
    ) -> Result<(Vec<u8>, u32), PatchError> {
        let mut body = vec![];
        let mut count = 0u32;
        let removal = match direction {
            PatchDirection::Forward => LineKind::Deletion,
            PatchDirection::Reverse => LineKind::Addition,
        };
        let mut previous = None;
        let mut eof = [false; 2];
        for (i, &selected) in keep.iter().enumerate().take(hunk.end).skip(hunk.header + 1) {
            let raw = self.doc.raw_line(i).unwrap();
            let kind = self.doc.lines[i].kind;
            if kind == LineKind::NoNewline {
                if let Some(prefix) = previous {
                    eof[0] |= prefix != b'+';
                    eof[1] |= prefix != b'-';
                    body.extend_from_slice(raw);
                }
                continue;
            }
            // Unselected source rows remain context, unselected rows present
            // only on the destination side are omitted entirely.
            let prefix = if kind == LineKind::Context {
                b' '
            } else if kind == removal {
                if selected { b'-' } else { b' ' }
            } else if selected {
                b'+'
            } else {
                previous = None;
                continue;
            };
            if (eof[0] && prefix != b'+') || (eof[1] && prefix != b'-') {
                return Err(PatchError::NoNewlineBoundary);
            }
            if prefix != b'-' {
                count = count.checked_add(1).ok_or(PatchError::Malformed)?;
            }
            previous = Some(prefix);
            body.push(prefix);
            body.extend_from_slice(&raw[1..]);
        }
        Ok((body, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_modified_rows_and_well_defined_hunks_are_offered_for_review() {
        let bytes=b"diff --git a/f b/f\nindex abc..def 100644\n--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n one\n-before\n+after\n end\n@@ -20 +20 @@\n-old\n+new\n";
        let doc = DiffDocument::parse(bytes.to_vec());
        let b = PatchBuilder::new(&doc);
        for (a, z) in [(0, 0), (1, 2), (5, 5), (8, 8), (1, 7), (7, 6), (9, 99)] {
            assert_eq!(b.choices(a, z), PatchChoices::default());
        }
        assert_eq!(
            b.choices(4, 4),
            PatchChoices {
                lines: None,
                hunk: Some(0)
            }
        );
        assert_eq!(
            b.choices(5, 8),
            PatchChoices {
                lines: Some((5, 8)),
                hunk: Some(0)
            }
        );
        assert_eq!(
            b.choices(7, 11),
            PatchChoices {
                lines: Some((7, 11)),
                hunk: None
            }
        );
        assert_eq!(b.choices(10, 11).hunk, Some(1));
        for sample in [
            "diff --git a/f b/f\nnew file mode 100644\n--- /dev/null\n+++ b/f\n@@ -0,0 +1 @@\n+new\n",
            "diff --git a/f b/f\nold mode 100644\nnew mode 100755\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-a\n+b\n",
            "diff --git a/f b/g\n--- a/f\n+++ b/g\n@@ -1 +1 @@\n-a\n+b\n",
        ] {
            let changed = DiffDocument::parse(sample.as_bytes().to_vec());
            let last = changed.len() - 1;
            assert_eq!(
                PatchBuilder::new(&changed).choices(last, last),
                PatchChoices::default()
            );
        }
    }
}
