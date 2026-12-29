use std::{
    collections::{HashMap, HashSet, VecDeque},
    ops::Range,
    sync::Mutex,
};

use crate::{DiffDocument, DiffEncoding};

const MAX_CHARS: usize = 1024;
const MAX_CELLS: usize = 65_536;
const MAX_RANGES: usize = 16;
const MAX_CACHED_PAIRS: usize = 256;
type Ranges = Vec<Range<usize>>;
type Key = (usize, DiffEncoding, bool);
type Pair = [Box<[Range<usize>]>; 2];

/// A repaint asks for both sides of the same row. Retain the last 256
/// distinct pairs, evicting one at a time as the viewport moves. The ranges
/// themselves occupy at most 128 KiB on x64 (256 * 2 * 16 * 16).
#[derive(Debug, Default)]
struct RecentPairs {
    by_key: HashMap<Key, Pair>,
    order: VecDeque<Key>,
}

impl RecentPairs {
    fn insert(&mut self, key: Key, pair: [Ranges; 2]) {
        // Two views can compute the same result concurrently outside the lock.
        if self.by_key.contains_key(&key) {
            return;
        }
        if self.order.len() == MAX_CACHED_PAIRS {
            let oldest = self.order.pop_front().unwrap();
            self.by_key.remove(&oldest);
        }
        self.order.push_back(key);
        self.by_key.insert(key, pair.map(Vec::into_boxed_slice));
    }
}

#[derive(Debug, Default)]
pub(super) struct HighlightCache(Mutex<RecentPairs>);

impl DiffDocument {
    /// UTF-8 byte ranges into `line(index).text`. For a custom decoder use
    /// `inline_changes` on the decoded pair instead. Unpaired rows and very
    /// long lines have no inline highlights.
    pub fn highlights(&self, index: usize) -> Vec<Range<usize>> {
        self.highlights_encoded(index, DiffEncoding::Utf8)
    }

    /// UTF-8 byte ranges in the selected decoder's display string, never
    /// offsets into the original multibyte input.
    pub fn highlights_encoded(&self, index: usize, encoding: DiffEncoding) -> Vec<Range<usize>> {
        self.pair_highlights(index, encoding, false)
    }

    /// Group edits to identifiers and words. Suppress ambiguous pairing for
    /// unbalanced change blocks even when both visible cells have content.
    pub fn word_highlights(&self, index: usize, encoding: DiffEncoding) -> Vec<Range<usize>> {
        self.pair_highlights(index, encoding, true)
    }

    fn pair_highlights(&self, index: usize, encoding: DiffEncoding, word: bool) -> Ranges {
        let pair = if word {
            self.inline_pair(index)
        } else {
            self.change_pair(index)
        };
        let Some((left, right)) = pair else {
            return vec![];
        };
        let side = usize::from(index == right);
        // A split viewport usually requests both halves on every repaint.
        // Keep only a bounded working set and compute outside the lock.
        let key = (left, encoding, word);
        let cache = || self.highlights.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pair) = cache().by_key.get(&key) {
            return pair[side].to_vec();
        }
        // Avoid even decoding oversized lines containing invalid UTF-8.
        if [left, right].iter().any(|&i| {
            self.display_bytes(i)
                .is_none_or(|b| b.len() > MAX_CHARS * 4)
        }) {
            return vec![];
        }
        let old = self
            .line_encoded(left, encoding)
            .expect("paired row exists");
        let new = self
            .line_encoded(right, encoding)
            .expect("paired row exists");
        let (deletions, additions) = compare(&old.text, &new.text, word);
        let pair = [deletions, additions];
        let result = pair[side].clone();
        cache().insert(key, pair);
        result
    }
}

/// Compare visible Unicode scalar values. Common ends are trimmed before
/// computing a bounded longest common subsequence. For large changed middles
/// use one range per side instead of allocating a quadratic table.
pub fn inline_changes(old: &str, new: &str) -> (Ranges, Ranges) {
    compare(old, new, false)
}

#[derive(Clone, Copy)]
struct Token<'a> {
    start: usize,
    value: &'a str,
}

fn tokenize(text: &str, words: bool) -> Option<Vec<Token<'_>>> {
    let mut result = Vec::new();
    let mut from = 0;
    let mut previous = 0;
    let mut join = false;
    for (count, (i, c)) in text.char_indices().enumerate() {
        if count >= MAX_CHARS {
            return None;
        }
        let category = if c.is_lowercase() || c.is_uppercase() || c.is_numeric() {
            1
        } else if c.is_alphabetic() {
            2
        } else {
            0
        };
        let continuation = matches!(c, '\u{0300}'..='\u{036f}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}');
        if i > 0 && (!words || (!join && !continuation && (category == 0 || category != previous)))
        {
            result.push(Token {
                start: from,
                value: &text[from..i],
            });
            from = i;
        }
        if !continuation {
            previous = category;
        }
        join = c == '\u{200d}';
    }
    if from < text.len() {
        result.push(Token {
            start: from,
            value: &text[from..],
        });
    }
    Some(result)
}

fn compare(old: &str, new: &str, word: bool) -> (Ranges, Ranges) {
    if old.len().max(new.len()) > MAX_CHARS * 4 || old == new {
        return Default::default();
    }
    let (Some(a), Some(b)) = (tokenize(old, word), tokenize(new, word)) else {
        return Default::default();
    };
    let mut start = 0;
    while start < a.len().min(b.len()) && a[start].value == b[start].value {
        start += 1;
    }
    let (mut m, mut n) = (a.len(), b.len());
    while m > start && n > start && a[m - 1].value == b[n - 1].value {
        m -= 1;
        n -= 1;
    }
    let (a, b) = (&a[start..m], &b[start..n]);
    let (m, n) = (a.len(), b.len());
    let mut removed = vec![];
    let mut added = vec![];
    let width = n + 1;
    let cells = (m + 1) * width;
    // For long, completely disjoint middles the exact LCS is empty. Avoid
    // allocating its matrix. Keep short edits on the ordinary linear setup.
    if cells > MAX_CELLS || m == 0 || n == 0 || (cells >= 8192 && disjoint(a, b)) {
        extend(&mut removed, a);
        extend(&mut added, b);
        return (removed, added);
    }

    // LCS lengths fit in u16 because both strings are capped at 1024 scalars.
    let mut table = vec![0u16; cells];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            let p = i * width + j;
            table[p] = if a[i].value == b[j].value {
                table[p + width + 1] + 1
            } else {
                table[p + width].max(table[p + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut chunks = 0;
    let mut previous_pair = false;
    while i < m || j < n {
        if i < m && j < n && a[i].value == b[j].value {
            i += 1;
            j += 1;
            continue;
        }
        let (left, right) = (i, j);
        while i < m || j < n {
            if i < m && j < n && a[i].value == b[j].value {
                break;
            }
            let p = i * width + j;
            if j == n || (i < m && table[p + width] >= table[p + 1]) {
                i += 1;
            } else {
                j += 1;
            }
        }
        let both = i > left && j > right;
        // A single separator between two substitutions is easier to read
        // as part of the substitution (e.g. old.path -> new.route).
        if word
            && previous_pair
            && both
            && let (Some(old_span), Some(new_span)) = (removed.last_mut(), added.last_mut())
            && old[old_span.end..a[left].start].chars().count() == 1
            && new[new_span.end..b[right].start].chars().count() == 1
        {
            old_span.end = a[i - 1].end();
            new_span.end = b[j - 1].end();
            continue;
        }
        chunks += 1;
        if word && chunks > MAX_RANGES {
            return Default::default();
        }
        extend(&mut removed, &a[left..i]);
        extend(&mut added, &b[right..j]);
        previous_pair = both;
        if removed.len().max(added.len()) > MAX_RANGES {
            return Default::default();
        }
    }
    (removed, added)
}

fn disjoint(a: &[Token<'_>], b: &[Token<'_>]) -> bool {
    let (small, large) = if a.len() < b.len() { (a, b) } else { (b, a) };
    let values = small.iter().map(|t| t.value).collect::<HashSet<_>>();
    !large.iter().any(|t| values.contains(t.value))
}

impl Token<'_> {
    fn end(self) -> usize {
        self.start + self.value.len()
    }
}

fn extend(ranges: &mut Ranges, chars: &[Token<'_>]) {
    if let (Some(first), Some(last)) = (chars.first(), chars.last()) {
        let start = first.start;
        let end = last.end();
        match ranges.last_mut() {
            Some(last) if last.end == start => last.end = end,
            _ => ranges.push(start..end),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked<'a>(line: &'a str, changes: &[Range<usize>]) -> Vec<&'a str> {
        changes.iter().map(|span| &line[span.clone()]).collect()
    }

    #[test]
    fn words_and_multibyte_names_are_compared_as_units() {
        for (old, new, deleted, added) in [
            (
                "let total = scale12(x)",
                "let total = scale13(x)",
                "scale12",
                "scale13",
            ),
            ("fn old.path(a)", "fn new.route(a)", "old.path", "new.route"),
            ("let 变量甲 = 1;", "let 变量乙 = 1;", "变量甲", "变量乙"),
            ("A = 👩‍💻", "A = 👨‍💻", "👩‍💻", "👨‍💻"),
            (
                "index = e\u{301}",
                "index = e\u{302}",
                "e\u{301}",
                "e\u{302}",
            ),
        ] {
            let (a, b) = compare(old, new, true);
            assert_eq!(marked(old, &a), [deleted]);
            assert_eq!(marked(new, &b), [added]);
        }
        let (a, b) = compare("if (left)", "if (!left)", true);
        assert!(a.is_empty());
        assert_eq!(marked("if (!left)", &b), ["!"]);
    }

    #[test]
    fn balanced_pair_cache_is_separate_from_scalar_highlights() {
        let doc = DiffDocument::parse(
            b"@@ -1 +1 @@\n-alpha1\n\\ No newline at end of file\n+alpha2\n".to_vec(),
        );
        assert_eq!(doc.highlights(1), std::iter::once(5..6).collect::<Vec<_>>());
        for i in [1, 3] {
            assert_eq!(
                doc.word_highlights(i, DiffEncoding::Utf8),
                std::iter::once(0..6).collect::<Vec<_>>()
            );
            assert_eq!(doc.highlights(i), std::iter::once(5..6).collect::<Vec<_>>());
        }
        let mismatched =
            DiffDocument::parse(b"@@ -1,3 +1,2 @@\n-old\n-extra\n+new\n context\n".to_vec());
        assert!(matches!(mismatched.change_pair(1), Some((1, 3))));
        for i in 0..mismatched.len() {
            assert!(mismatched.word_highlights(i, DiffEncoding::Utf8).is_empty());
        }
    }

    #[test]
    fn too_many_word_changes_or_very_long_lines_are_not_decorated() {
        assert_eq!(
            compare(&"a :: ".repeat(17), &"b :: ".repeat(17), true),
            Default::default()
        );
        assert_eq!(compare("x", &"y".repeat(1025), true), Default::default());
    }

    fn changed_rows(left: &str, right: &str) -> DiffDocument {
        let patch = format!(
            "@@ -1,300 +1,300 @@\n{}{}",
            format!("-{left}\n").repeat(300),
            format!("+{right}\n").repeat(300)
        );
        let doc = DiffDocument::parse(patch.into_bytes());
        assert!(doc.issues().is_empty());
        assert_eq!(doc.split_len(), 301);
        doc
    }

    #[test]
    fn crossing_the_cache_limit_evicts_one_old_pair_without_discarding_the_viewport() {
        let doc = changed_rows("older", "newer");
        for i in 1..=257 {
            for row in [i, 300 + i] {
                let spans = doc.word_highlights(row, DiffEncoding::Utf8);
                assert_eq!(spans.len(), 1);
                assert_eq!(spans[0], 0..5);
            }
        }
        let mut entries = doc.highlights.0.lock().unwrap();
        let key = |i| (i, DiffEncoding::Utf8, true);
        entries.insert(key(257), [vec![], vec![]]);
        assert_eq!(entries.order.len(), MAX_CACHED_PAIRS);
        assert_eq!(entries.by_key.len(), MAX_CACHED_PAIRS);
        assert!(!entries.by_key.contains_key(&key(1)));
        for i in 2..=257 {
            assert_eq!(entries.by_key[&key(i)][0][0], 0..5);
        }
    }

    #[test]
    fn long_edits_keep_common_tokens_and_highlight_disjoint_middles_exactly() {
        let left = "!".repeat(120);
        let right = "(".repeat(120);
        for word in [false, true] {
            let (a, b) = compare(
                &format!("保留{left}末尾"),
                &format!("保留{right}末尾"),
                word,
            );
            assert_eq!(a.len(), 1);
            assert_eq!(a[0], 6..126);
            assert_eq!(a, b);
            let old = format!("{left}中文{left}");
            let new = format!("{right}中文{right}");
            let (a, b) = compare(&old, &new, word);
            assert_eq!(marked(&old, &a), [left.as_str(), left.as_str()]);
            assert_eq!(marked(&new, &b), [right.as_str(), right.as_str()]);
        }
    }

    #[test]
    #[ignore = "Manual Release timing for a 40-row split viewport."]
    fn measure_inline_viewport() {
        use std::{hint::black_box, time::Instant};
        let view = |doc: &DiffDocument, first: usize, count: usize| {
            let start = Instant::now();
            for i in first..first + count {
                black_box(doc.word_highlights(i, DiffEncoding::Utf8));
                black_box(doc.word_highlights(300 + i, DiffEncoding::Utf8));
            }
            start.elapsed().as_micros()
        };
        for (label, left, right) in [
            (
                "st",
                "OUT_WORD := DINT_TO_WORD(sample16 / 120); (* 输入 *)".to_owned(),
                "OUT_WORD := DINT_TO_WORD(sample32 / 128); (* 输入 *)".to_owned(),
            ),
            ("disjoint", "!".repeat(255), "(".repeat(255)),
            ("shared", "!.".repeat(127) + "!", "(.".repeat(127) + "("),
            ("over-budget", "!".repeat(256), "(".repeat(256)),
        ] {
            let mut times = [[0; 9]; 3];
            for i in 0..9 {
                let doc = changed_rows(&left, &right);
                times[0][i] = view(&doc, 1, 40);
                times[1][i] = view(&doc, 1, 40);
                view(&doc, 41, 216);
                view(&doc, 257, 1);
                times[2][i] = view(&doc, 217, 40);
            }
            let medians = times.map(|mut values| {
                values.sort_unstable();
                values[4]
            });
            eprintln!("{label} median_us cold/warm/after_257={medians:?}");
        }
    }
}
