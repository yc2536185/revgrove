//! Search the complete decoded patch. Keep a sparse index for each line,
//! with at most 64 nearby matches between checkpoints.

use crate::{DiffDocument, DiffEncoding, DiffLine, Side, TextMetrics, TextSelection, ViewRows};
use std::ops::Range;

mod regular;
pub use regular::SearchIssue;

const STRIDE: usize = 64;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub changes_only: bool,
    /// Require boundaries in the original decoded source, before wrapping.
    pub whole_word: bool,
    /// Opt in to line-local regular expressions. Literal search is the default.
    pub regex: bool,
}

impl SearchOptions {
    /// A short selection can seed Find without folding newlines, expanding
    /// tabs or interpreting source code as a regular expression. Check the
    /// range before copying, even for a selection of the entire document.
    pub fn selection_query(
        self,
        doc: &DiffDocument,
        metrics: &TextMetrics,
        rows: &ViewRows,
        selection: TextSelection,
    ) -> Option<String> {
        const MAX_BYTES: usize = 4096;
        let (a, b) = selection.ordered();
        if a.index != b.index
            || !(1..=MAX_BYTES).contains(&(b.byte - a.byte))
            || rows.is_unified() != (selection.side == Side::Unified)
            || !doc.kind(a.index)?.is_source()
        {
            return None;
        }
        let text = metrics.selected_text(doc, selection, |_| rows.locate(doc, a).is_some())?;
        if text.contains(['\0', '\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']) {
            return None;
        }
        Some(if self.regex {
            regex::escape(&text)
        } else {
            text
        })
    }
}

#[cfg(test)]
mod selection_tests;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchMatch {
    pub index: usize,
    pub ordinal: usize,
    pub range: Range<usize>,
}

#[derive(Debug)]
struct Checkpoint {
    index: usize,
    byte: usize,
    last_end: usize,
    ordinal: usize,
}

#[derive(Debug, Default)]
struct Locations {
    checkpoints: Vec<Checkpoint>,
    count: usize,
}

impl Locations {
    fn push(&mut self, index: usize, row_base: usize, range: Range<usize>) {
        if let Some(cp) = self.checkpoints.last_mut()
            && !(self.count - row_base).is_multiple_of(STRIDE)
            && range.start - cp.byte < 4096
        {
            cp.last_end = range.end;
        } else {
            self.checkpoints.push(Checkpoint {
                index,
                byte: range.start,
                last_end: range.end,
                ordinal: self.count,
            });
        }
        self.count += 1;
    }
}

#[derive(Debug)]
enum Matches {
    Literal(Pattern),
    // Greediness and assertions can depend on text beyond the viewport.
    // Only the worker runs the regex. Painting and navigation use its spans.
    Regex(Vec<Range<u32>>),
    Issue(SearchIssue),
}

#[derive(Debug)]
pub struct SearchIndex {
    encoding: DiffEncoding,
    matches: Matches,
    locations: Locations,
}

impl SearchIndex {
    /// Returns None when superseded. Empty needles have zero matches.
    /// Results are non-overlapping and in unified document order. Invalid
    /// expressions return a completed, empty index with a diagnostic in issue().
    pub fn build(
        doc: &DiffDocument,
        encoding: DiffEncoding,
        needle: &str,
        options: SearchOptions,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        Self::build_from(doc, encoding, needle, options, cancelled, |i| {
            doc.line_encoded(i, encoding)
        })
    }

    /// Reuse the reader's decoded long lines for this exact document.
    pub fn build_measured(
        doc: &DiffDocument,
        metrics: &TextMetrics,
        needle: &str,
        options: SearchOptions,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        Self::build_from(doc, metrics.encoding(), needle, options, cancelled, |i| {
            metrics.line(doc, i)
        })
    }

    fn build_from<'a>(
        doc: &DiffDocument,
        encoding: DiffEncoding,
        needle: &str,
        options: SearchOptions,
        cancelled: impl Fn() -> bool,
        line: impl Fn(usize) -> Option<DiffLine<'a>>,
    ) -> Option<Self> {
        if options.regex && !needle.is_empty() {
            return Self::build_regex(
                doc,
                encoding,
                needle,
                options,
                cancelled,
                line,
                regular::LIMITS,
            );
        }
        let pattern = Pattern::new(needle, options.case_sensitive, options.whole_word);
        let mut locations = Locations::default();
        if !needle.is_empty() {
            let mut positions = vec![0; pattern.chars.len()];
            for index in 0..doc.len() {
                if cancelled() {
                    return None;
                }
                if options.changes_only && !doc.kind(index)?.is_change() {
                    continue;
                }
                let line = line(index)?;
                let row_base = locations.count;
                pattern.scan(
                    &line.text,
                    0..line.text.len(),
                    &mut positions,
                    &cancelled,
                    |range| {
                        locations.push(index, row_base, range);
                        true
                    },
                )?;
            }
        }
        Some(Self {
            encoding,
            matches: Matches::Literal(pattern),
            locations,
        })
    }

    pub fn issue(&self) -> Option<&SearchIssue> {
        match &self.matches {
            Matches::Issue(issue) => Some(issue),
            _ => None,
        }
    }

    pub fn len(&self) -> usize {
        self.locations.count
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn contains_line(&self, index: usize) -> bool {
        self.locations
            .checkpoints
            .binary_search_by_key(&index, |c| c.index)
            .is_ok()
    }

    pub(crate) fn groups(&self) -> impl Iterator<Item = (usize, Range<usize>)> + '_ {
        self.locations
            .checkpoints
            .iter()
            .map(|c| (c.index, c.byte..c.last_end))
    }

    /// Find a specific occurrence by its zero-based ordinal. Rescans at most
    /// one short group of hits, not all prior matches on a long line.
    pub fn get(&self, doc: &DiffDocument, ordinal: usize) -> Option<SearchMatch> {
        self.get_from(ordinal, |i| doc.line_encoded(i, self.encoding))
    }

    /// Navigate using the reader's existing decoded source, including GB18030.
    pub fn get_measured(
        &self,
        doc: &DiffDocument,
        metrics: &TextMetrics,
        ordinal: usize,
    ) -> Option<SearchMatch> {
        if self.encoding != metrics.encoding() {
            return None;
        }
        self.get_from(ordinal, |i| metrics.line(doc, i))
    }

    fn get_from<'a>(
        &self,
        ordinal: usize,
        line: impl FnOnce(usize) -> Option<DiffLine<'a>>,
    ) -> Option<SearchMatch> {
        if ordinal >= self.len() {
            return None;
        }
        let points = &self.locations.checkpoints;
        let i = points.partition_point(|c| c.ordinal <= ordinal);
        let cp = points.get(i.checked_sub(1)?)?;
        let line = line(cp.index)?;
        let Matches::Literal(pattern) = &self.matches else {
            return self.regex_hit(cp.index, &line.text, ordinal);
        };
        let mut positions = vec![0; pattern.chars.len()];
        let mut current = cp.ordinal;
        let mut found = None;
        pattern.scan(
            &line.text,
            cp.byte..cp.last_end,
            &mut positions,
            &|| false,
            |range| {
                if current == ordinal {
                    found = Some(SearchMatch {
                        index: cp.index,
                        ordinal,
                        range,
                    });
                    false
                } else {
                    current += 1;
                    true
                }
            },
        )?;
        found
    }

    /// Retrieve only hits intersecting a displayed slice of this decoded
    /// line. Ranges refer to the complete line before tab expansion.
    pub fn in_range(&self, index: usize, text: &str, range: Range<usize>) -> Vec<SearchMatch> {
        let mut hits = vec![];
        if range.is_empty() || !self.contains_line(index) {
            return hits;
        }
        let points = &self.locations.checkpoints;
        let pos = points.partition_point(|cp| (cp.index, cp.last_end) <= (index, range.start));
        let Some(cp) = points.get(pos) else {
            return hits;
        };
        if cp.index != index || cp.byte >= range.end {
            return hits;
        }
        let Matches::Literal(pattern) = &self.matches else {
            let after = points.partition_point(|p| (p.index, p.byte) < (index, range.end));
            let end = points.get(after).map_or(self.len(), |p| p.ordinal);
            return (cp.ordinal..end)
                .filter_map(|n| self.regex_hit(index, text, n))
                .filter(|m| m.range.end > range.start && m.range.start < range.end)
                .collect();
        };
        let mut positions = vec![0; pattern.chars.len()];
        let mut ordinal = cp.ordinal;
        // One original scalar per pattern scalar is the largest possible
        // UTF-8 span. Do not scan the rest of a long row looking for a hit.
        let limit = text.len().min(
            range
                .end
                .saturating_add(pattern.chars.len().saturating_mul(4)),
        );
        let scan_range = cp.byte..text.floor_char_boundary(limit);
        let _ = pattern.scan(text, scan_range, &mut positions, &|| false, |found| {
            if found.start >= range.end {
                return false;
            }
            if found.end > range.start {
                hits.push(SearchMatch {
                    index,
                    ordinal,
                    range: found,
                });
            }
            ordinal += 1;
            true
        });
        hits
    }
}

// Streaming KMP with a ring of original byte offsets. Unicode lowercase
// mappings can expand in length (e.g. U+0130), so offsets in a lowercased
// shadow string must never be used for selecting the original text.
#[derive(Debug)]
struct Pattern {
    chars: Vec<char>,
    fallback: Vec<usize>,
    sensitive: bool,
    ascii: bool,
    whole_word: bool,
}

// Identifier runs include Han characters, underscores, common combining
// accents, variation selectors, and joined emoji. No dictionary tokenizer.
fn identifier(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(c, '_' | '\u{0300}'..='\u{036f}'
        | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}'
        | '\u{200c}'..='\u{200d}' | '\u{20d0}'..='\u{20ff}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}'
        | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0100}'..='\u{e01ef}')
}

fn whole_word(text: &str, candidate: &Range<usize>) -> bool {
    !text[..candidate.start]
        .chars()
        .next_back()
        .is_some_and(identifier)
        && !text[candidate.end..].chars().next().is_some_and(identifier)
}

impl Pattern {
    fn new(needle: &str, sensitive: bool, whole_word: bool) -> Self {
        let chars: Vec<char> = if sensitive {
            needle.chars().collect()
        } else {
            needle.chars().flat_map(char::to_lowercase).collect()
        };
        let mut fallback = vec![0; chars.len()];
        let mut common = 0;
        for i in 1..chars.len() {
            while common > 0 && chars[common] != chars[i] {
                common = fallback[common - 1];
            }
            if chars[common] == chars[i] {
                common += 1;
            }
            fallback[i] = common;
        }
        Self {
            whole_word,
            ascii: chars.iter().all(char::is_ascii),
            chars,
            fallback,
            sensitive,
        }
    }

    fn advance(&self, n: &mut usize, c: char) -> bool {
        while *n > 0 && self.chars[*n] != c {
            *n = self.fallback[*n - 1];
        }
        if self.chars[*n] == c {
            *n += 1;
        }
        *n == self.chars.len()
    }

    fn accepts(&self, text: &str, candidate: &Range<usize>) -> bool {
        !self.whole_word || whole_word(text, candidate)
    }

    fn scan(
        &self,
        text: &str,
        span: Range<usize>,
        positions: &mut [usize],
        cancelled: &impl Fn() -> bool,
        mut visit: impl FnMut(Range<usize>) -> bool,
    ) -> Option<()> {
        let start = span.start;
        let slice = text.get(span)?;
        let mut n = 0;
        // With one byte per scalar KMP needs no offset ring or Unicode
        // lowercase iterator. Mixed case-insensitive text stays on the
        // scalar path, including a Kelvin sign matching an ASCII 'k'.
        if self.ascii && (self.sensitive || slice.is_ascii()) {
            for (i, b) in slice.bytes().enumerate() {
                if i.is_multiple_of(4096) && cancelled() {
                    return None;
                }
                let c = char::from(if self.sensitive {
                    b
                } else {
                    b.to_ascii_lowercase()
                });
                if self.advance(&mut n, c) {
                    let end = start + i + 1;
                    let range = end - n..end;
                    if !self.accepts(text, &range) {
                        // A rejected candidate can overlap the next valid word.
                        n = self.fallback[n - 1];
                        continue;
                    }
                    if !visit(range) {
                        break;
                    }
                    n = 0;
                }
            }
            return Some(());
        }
        let mut slot = 0;
        for (step, (offset, original)) in slice.char_indices().enumerate() {
            if step.is_multiple_of(4096) && cancelled() {
                return None;
            }
            let mut lower = original.to_lowercase();
            loop {
                let c = if self.sensitive {
                    original
                } else if let Some(c) = lower.next() {
                    c
                } else {
                    break;
                };
                positions[slot] = start + offset;
                slot += 1;
                if slot == positions.len() {
                    slot = 0;
                }
                if self.advance(&mut n, c) {
                    let range = positions[slot]..start + offset + original.len_utf8();
                    if self.accepts(text, &range) {
                        if !visit(range) {
                            return Some(());
                        }
                        n = 0;
                        break;
                    }
                    n = self.fallback[n - 1];
                }
                if self.sensitive {
                    break;
                }
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(doc: &DiffDocument, needle: &str, sensitive: bool, changes: bool) -> SearchIndex {
        SearchIndex::build(
            doc,
            DiffEncoding::Utf8,
            needle,
            SearchOptions {
                case_sensitive: sensitive,
                changes_only: changes,
                ..Default::default()
            },
            || false,
        )
        .unwrap()
    }

    #[test]
    fn matches_come_from_body_or_all_rows_and_respect_case() {
        let doc = DiffDocument::parse(
            "diff --git a/test b/test\n@@ -1,2 +1,2 @@\n-test Test\n+TEST\n test\n"
                .as_bytes()
                .to_vec(),
        );
        let all = find(&doc, "test", false, false);
        assert_eq!(all.len(), 6);
        assert_eq!(find(&doc, "test", true, true).len(), 1);
        assert_eq!(find(&doc, "test", false, true).len(), 3);
        assert_eq!(
            all.get(&doc, 3),
            Some(SearchMatch {
                index: 2,
                ordinal: 3,
                range: 5..9
            })
        );
        assert_eq!(all.in_range(2, "test Test", 3..6).len(), 2);
        assert!(all.get(&doc, 6).is_none());
        assert!(all.in_range(200, "", 0..1).is_empty());
        assert!(find(&doc, "", false, false).is_empty());
    }

    #[test]
    fn unicode_fold_expansions_and_overlapping_prefixes_keep_utf8_positions() {
        let doc = DiffDocument::parse("İx 世界 你好 AABAAAB\n".as_bytes().to_vec());
        let range = find(&doc, "i\u{307}x", false, false)
            .get(&doc, 0)
            .unwrap()
            .range;
        assert_eq!(&doc.line(0).unwrap().text[range], "İx");
        let chinese = find(&doc, "你好", false, false).get(&doc, 0).unwrap().range;
        assert_eq!(&doc.line(0).unwrap().text[chinese], "你好");
        let ascii = find(&doc, "aab", false, false);
        assert_eq!(ascii.len(), 2);
        assert_eq!(
            &doc.line(0).unwrap().text[ascii.get(&doc, 1).unwrap().range],
            "AAB"
        );
        assert!(!ascii.contains_line(1));
    }

    #[test]
    fn byte_path_and_unicode_path_keep_the_same_ordinals_across_checkpoints() {
        let source = format!("{}Kk key KEY 中文key\n", "KEY key kK ".repeat(90));
        let doc = DiffDocument::parse(source.into_bytes());
        let row = doc.line(0).unwrap();
        for (needle, case) in [("key", false), ("KEY", true), ("k", false), ("k", true)] {
            let hits = find(&doc, needle, case, false);
            let mut scalar = Pattern::new(needle, case, false);
            scalar.ascii = false;
            let mut expected = Vec::new();
            scalar
                .scan(
                    &row.text,
                    0..row.text.len(),
                    &mut vec![0; scalar.chars.len()],
                    &|| false,
                    |r| {
                        expected.push(r);
                        true
                    },
                )
                .unwrap();
            assert_eq!(hits.len(), expected.len());
            for (ordinal, range) in expected.into_iter().enumerate() {
                let hit = hits.get(&doc, ordinal).unwrap();
                assert_eq!(hit.range, range);
                assert_eq!(hits.in_range(0, &row.text, range), [hit]);
            }
        }
    }

    #[test]
    fn cached_mixed_long_lines_preserve_offsets_and_skip_mismatched_decoders() {
        let text = "通道\t测量 ADC 中文 ".repeat(700);
        let source = format!("@@ -0,0 +1 @@\n+{text}\n");
        let doc = DiffDocument::parse(encoding_rs::GB18030.encode(&source).0.into_owned());
        let metrics = TextMetrics::build(&doc, DiffEncoding::Gb18030, || false).unwrap();
        let utf8 = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
        let index =
            SearchIndex::build_measured(&doc, &metrics, "ADC", SearchOptions::default(), || false)
                .unwrap();
        assert_eq!(index.len(), 700);
        assert!(index.get_measured(&doc, &utf8, 0).is_none());
        for n in [0, 1, 63, 64, 65, 699, 700] {
            let cached = index.get_measured(&doc, &metrics, n);
            assert_eq!(cached, index.get(&doc, n));
            if let Some(hit) = cached {
                assert_eq!(&text[hit.range], "ADC");
            }
        }
        assert!(
            SearchIndex::build_measured(&doc, &metrics, "ADC", SearchOptions::default(), || true)
                .is_none()
        );
    }

    #[test]
    fn whole_words_use_source_neighbors_even_when_the_viewport_clips_them() {
        for (text, needle, expected) in [
            (
                "ADC _ADC ADC_24 子ADC ADC尾 7ADC [adc] ADC.",
                "ADC",
                vec!["ADC", "adc", "ADC"],
            ),
            (
                "温度值 温度。 [温度] 高温度 _温度 温度1",
                "温度",
                vec!["温度", "温度"],
            ),
            ("e\u{301} e e\u{302}", "e", vec!["e"]),
            ("i\u{307} İ I", "i\u{307}", vec!["i\u{307}", "İ"]),
            ("xA-A-A!", "a-a", vec!["A-A"]),
            ("测量甲-甲-甲!", "甲-甲", vec!["甲-甲"]),
            ("👩‍💻 👩", "👩", vec!["👩"]),
        ] {
            let doc = DiffDocument::parse(text.as_bytes().to_vec());
            let options = SearchOptions {
                whole_word: true,
                ..Default::default()
            };
            let index =
                SearchIndex::build(&doc, DiffEncoding::Utf8, needle, options, || false).unwrap();
            let all = index.in_range(0, text, 0..text.len());
            assert_eq!(all.len(), index.len());
            assert_eq!(
                all.iter()
                    .map(|m| &text[m.range.clone()])
                    .collect::<Vec<_>>(),
                expected
            );
            for (ordinal, hit) in all.iter().enumerate() {
                assert_eq!(index.get(&doc, ordinal).as_ref(), Some(hit));
            }
            for byte in 0..text.len() {
                let visible = index.in_range(0, text, byte..byte + 1);
                let want: Vec<_> = all
                    .iter()
                    .filter(|hit| hit.range.contains(&byte))
                    .cloned()
                    .collect();
                assert_eq!(visible, want, "{text:?} at byte {byte}");
            }
        }
    }

    #[test]
    fn whole_word_case_and_change_filters_use_stable_ordinals_on_long_rows() {
        let text = "ADC_24 ADC adc ADCx 子ADC ".repeat(150);
        let doc =
            DiffDocument::parse(format!("@@ -1,2 +1,2 @@\n ADC\n-ADC\n+{text}\n").into_bytes());
        let opts = SearchOptions {
            whole_word: true,
            changes_only: true,
            case_sensitive: true,
            ..Default::default()
        };
        let index = SearchIndex::build(&doc, DiffEncoding::Utf8, "ADC", opts, || false).unwrap();
        assert_eq!(index.len(), 151);
        assert_eq!(index.get(&doc, 0).unwrap().index, 2);
        assert!(!index.contains_line(1));
        let positions: Vec<_> = text.match_indices(" ADC ").map(|(i, _)| i + 1).collect();
        for (n, start) in positions.into_iter().enumerate() {
            let hit = index.get(&doc, n + 1).unwrap();
            assert_eq!(hit.range, start..start + 3);
            assert_eq!(index.in_range(3, &text, start + 2..start + 3), [hit]);
            assert!(index.in_range(3, &text, start + 4..start + 7).is_empty());
        }
    }

    #[test]
    fn a_late_match_on_a_long_row_needs_no_prefix_truncation() {
        let line = "a".repeat(1_000_000);
        let doc = DiffDocument::parse(line.as_bytes().to_vec());
        let results = find(&doc, "aa", true, false);
        assert_eq!(results.len(), 500_000);
        assert!(results.locations.checkpoints.len() < 8_000);
        assert_eq!(
            results.get(&doc, 499_999).unwrap().range,
            999_998..1_000_000
        );
        assert_eq!(results.in_range(0, &line, 999_997..1_000_000).len(), 2);
        assert!(
            SearchIndex::build(
                &doc,
                DiffEncoding::Utf8,
                "b",
                SearchOptions::default(),
                || true
            )
            .is_none()
        );
    }

    #[test]
    fn legacy_decoding_keeps_hits_anchored_to_the_source() {
        let doc = DiffDocument::parse(b"@@ -0,0 +1 @@\n+\xd6\xd0\xce\xc4\n".to_vec());
        let index = SearchIndex::build(
            &doc,
            DiffEncoding::Gb18030,
            "文",
            SearchOptions::default(),
            || false,
        )
        .unwrap();
        let hit = index.get(&doc, 0).unwrap();
        let raw = doc
            .raw_text_range(hit.index, DiffEncoding::Gb18030, hit.range)
            .unwrap();
        assert_eq!(&doc.raw()[raw], b"\xce\xc4");
    }
}
