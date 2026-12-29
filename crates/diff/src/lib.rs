//! Byte-preserving indexes over uncoloured, two-way Git unified diffs.
//!
//! All indexes are zero-based positions in the original patch, including file
//! headers, hunk headers and "No newline" markers. Source line numbers, when
//! present, are one-based. Only requested rows are decoded.
#![forbid(unsafe_code)]

mod inline;
pub mod pages;
mod parse;
mod patch;
mod reading;
mod search;
mod split;
mod syntax;
#[cfg(test)]
mod tests;
mod viewport;

use std::{borrow::Cow, sync::OnceLock};

pub use inline::inline_changes;
pub use patch::{PatchBuilder, PatchChoices, PatchDirection, PatchError};
pub use reading::{Side, TextPoint, TextSelection};
pub use search::{SearchIndex, SearchIssue, SearchMatch, SearchOptions};
pub use split::SplitLine;
pub use syntax::{Language, SyntaxIndex, SyntaxKind, SyntaxToken};
pub use viewport::{
    ChangeMap, ContextFolds, ContextIndex, DisplaySlice, MapKind, RenderedText, TextMetrics,
    ViewRows,
};

/// Display encoding of file content. Git metadata and path headers stay
/// UTF-8 regardless of the file encoding.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum DiffEncoding {
    #[default]
    Utf8,
    /// Hide an initial UTF-8 BOM only on source line one.
    Utf8Bom,
    /// GB18030 includes the two-byte GBK repertoire.
    Gb18030,
}

impl DiffEncoding {
    /// Decode file content without interpreting any unified diff prefixes.
    /// The BOM-aware variant is intended for the beginning of a file.
    pub fn decode_bytes(self, bytes: &[u8]) -> Cow<'_, str> {
        match self {
            Self::Utf8 => String::from_utf8_lossy(bytes),
            Self::Utf8Bom => {
                String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            }
            Self::Gb18030 => encoding_rs::GB18030.decode_without_bom_handling(bytes).0,
        }
    }
}

/// A physical row of the patch. Non-body rows have no source line numbers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineKind {
    Header,
    Hunk,
    Context,
    Addition,
    Deletion,
    NoNewline,
    Binary,
    Other,
}

impl LineKind {
    /// Prefix removed from the displayed text.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Context => " ",
            Self::Addition => "+",
            Self::Deletion => "-",
            _ => "",
        }
    }

    pub fn is_change(self) -> bool {
        matches!(self, Self::Addition | Self::Deletion)
    }

    /// A real source line, as opposed to a patch header or an EOF marker.
    pub fn is_source(self) -> bool {
        matches!(self, Self::Context | Self::Addition | Self::Deletion)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffLine<'a> {
    pub index: usize,
    pub kind: LineKind,
    pub old_lineno: Option<u32>,
    pub new_lineno: Option<u32>,
    /// Display text without diff prefix or line ending. Never use it for patches.
    pub text: Cow<'a, str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hunk {
    /// Index of the @@ header.
    pub header: usize,
    /// Exclusive end, including any trailing no-newline marker.
    pub end: usize,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ParseIssue {
    pub index: usize,
    pub kind: IssueKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IssueKind {
    InvalidHunk,
    IncompleteHunk,
    UnexpectedLine,
    UnexpectedMarker,
    CombinedDiff,
}

// Zero denotes a blank line-number column. Store only the starting offset,
// deriving the end from the next row, so no text or line bytes are copied.
#[derive(Clone, Copy, Debug)]
struct LineInfo {
    start: usize,
    old: u32,
    new: u32,
    kind: LineKind,
    // Only on an EOF annotation after a filtered context row. Even if
    // both hunk counts end here, Git reports only the new terminator.
    new_side_eof: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Missing,
}

#[derive(Debug, Default)]
pub struct DiffDocument {
    raw: Vec<u8>,
    lines: Vec<LineInfo>,
    hunks: Vec<Hunk>,
    locations: reading::Locations,
    issues: Vec<ParseIssue>,
    additions: usize,
    deletions: usize,
    binary: bool,
    display_only: bool,
    split: OnceLock<split::SplitIndex>,
    partial_file: OnceLock<bool>,
    highlights: inline::HighlightCache,
}

impl DiffDocument {
    /// Takes ownership of Git's stdout, even for malformed or binary input.
    /// See `issues` before using the parsed structure to generate a new patch.
    pub fn parse(raw: Vec<u8>) -> Self {
        parse::parse(raw, false)
    }

    /// Read a Git comparison with whitespace or line-ending suppression.
    /// Its shared context carries only the new side's bytes. Never use
    /// these bytes to construct a patch, even if they look unfiltered.
    pub fn parse_for_display(raw: Vec<u8>) -> Self {
        parse::parse(raw, true)
    }

    pub fn is_display_only(&self) -> bool {
        self.display_only
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// Exact bytes, including prefix and original line ending, if present.
    pub fn raw_line(&self, index: usize) -> Option<&[u8]> {
        let start = self.lines.get(index)?.start;
        let end = self
            .lines
            .get(index + 1)
            .map_or(self.raw.len(), |l| l.start);
        Some(&self.raw[start..end])
    }

    /// Bytes passed to the display decoder. Use `raw_line` for patch generation.
    pub fn display_bytes(&self, index: usize) -> Option<&[u8]> {
        let line = self.lines.get(index)?;
        let bytes = self.raw_line(index)?;
        let body = if self.kind(index + 1) == Some(LineKind::NoNewline) {
            // Git supplies a separator LF before the annotation. A preceding
            // CR in the source is literal content on an unterminated line.
            bytes.strip_suffix(b"\n").unwrap_or(bytes)
        } else {
            without_eol(bytes)
        };
        body.get(line.kind.prefix().len()..)
    }

    /// Source ending as represented by this patch. Metadata and annotations
    /// have no source-file ending of their own.
    pub fn line_ending(&self, index: usize) -> Option<LineEnding> {
        if !matches!(
            self.kind(index)?,
            LineKind::Context | LineKind::Addition | LineKind::Deletion
        ) {
            return None;
        }
        let bytes = self.raw_line(index)?;
        Some(
            if self.kind(index + 1) == Some(LineKind::NoNewline) || !bytes.ends_with(b"\n") {
                LineEnding::Missing
            } else if bytes.ends_with(b"\r\n") {
                LineEnding::Crlf
            } else {
                LineEnding::Lf
            },
        )
    }

    /// Git emits the new bytes for shared context. With whitespace or CR
    /// suppression even the presence of a final LF can differ on the left.
    /// The unified view reports the patch ending, i.e. the new one here.
    pub fn line_ending_on(&self, index: usize, side: Side) -> Option<LineEnding> {
        let info = self.lines.get(index)?;
        match side {
            Side::Left
                if info.old == 0 || (self.display_only && info.kind == LineKind::Context) =>
            {
                None
            }
            Side::Right if info.new == 0 => None,
            _ => self.line_ending(index),
        }
    }

    /// Valid UTF-8 borrows directly from the original buffer. Invalid bytes
    /// become replacement characters in the returned display string only.
    pub fn line(&self, index: usize) -> Option<DiffLine<'_>> {
        self.line_encoded(index, DiffEncoding::Utf8)
    }

    /// Decode one visible line without changing the patch or its row indexes.
    /// Use the same encoding with `highlights_encoded`.
    pub fn line_encoded(&self, index: usize, encoding: DiffEncoding) -> Option<DiffLine<'_>> {
        let line = self.lines.get(index)?;
        self.line_with(index, |bytes| match encoding {
            DiffEncoding::Utf8Bom if line.old == 1 || line.new == 1 => encoding.decode_bytes(bytes),
            DiffEncoding::Gb18030
                if matches!(
                    line.kind,
                    LineKind::Addition | LineKind::Deletion | LineKind::Context | LineKind::Hunk
                ) =>
            {
                encoding.decode_bytes(bytes)
            }
            _ => String::from_utf8_lossy(bytes),
        })
    }

    /// Request an alternate decoder for this row, e.g. a repository-specific
    /// legacy encoding. Retains the same stable row index and line numbers.
    pub fn line_with<'a>(
        &'a self,
        index: usize,
        decode: impl FnOnce(&'a [u8]) -> Cow<'a, str>,
    ) -> Option<DiffLine<'a>> {
        let line = self.lines.get(index)?;
        Some(DiffLine {
            index,
            kind: line.kind,
            old_lineno: (line.old != 0).then_some(line.old),
            new_lineno: (line.new != 0).then_some(line.new),
            text: decode(self.display_bytes(index)?),
        })
    }

    pub fn kind(&self, index: usize) -> Option<LineKind> {
        self.lines.get(index).map(|l| l.kind)
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn is_binary(&self) -> bool {
        self.binary
    }

    pub fn additions(&self) -> usize {
        self.additions
    }

    pub fn deletions(&self) -> usize {
        self.deletions
    }

    pub fn hunks(&self) -> &[Hunk] {
        &self.hunks
    }

    pub fn issues(&self) -> &[ParseIssue] {
        &self.issues
    }
}

fn without_eol(raw: &[u8]) -> &[u8] {
    if let Some(line) = raw.strip_suffix(b"\n") {
        line.strip_suffix(b"\r").unwrap_or(line)
    } else {
        raw
    }
}
