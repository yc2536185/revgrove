use super::*;
use crate::{TextMetrics, TextPoint, ViewRows};
use std::cell::Cell;

fn options() -> SearchOptions {
    SearchOptions {
        regex: true,
        ..Default::default()
    }
}

fn search(doc: &DiffDocument, needle: &str, opts: SearchOptions) -> SearchIndex {
    SearchIndex::build(doc, DiffEncoding::Utf8, needle, opts, || false).unwrap()
}

#[test]
fn regex_is_opt_in_and_syntax_errors_are_not_cancellation_or_literal_fallback() {
    let doc = DiffDocument::parse(b"[ABC] z9 z[0-9]\n".to_vec());
    let literal = search(&doc, "z[0-9]", SearchOptions::default());
    let regex = search(&doc, "z[0-9]", options());
    assert_eq!(literal.get(&doc, 0).unwrap().range, 9..15);
    assert_eq!(regex.get(&doc, 0).unwrap().range, 6..8);
    for invalid in ["[", "(?=z)", r"(ABC)\1"] {
        let hits = search(&doc, invalid, options());
        assert!(matches!(hits.issue(), Some(SearchIssue::Invalid(s)) if !s.is_empty()));
        assert!(hits.is_empty() && hits.get(&doc, 0).is_none() && !hits.contains_line(0));
        assert!(hits.in_range(0, "[ABC] z9 z[0-9]", 0..15).is_empty());
    }
    for needle in ["x".repeat(MAX_PATTERN_BYTES + 1), r"\p{L}{10000}".into()] {
        assert_eq!(
            search(&doc, &needle, options()).issue(),
            Some(&SearchIssue::PatternTooLarge)
        );
    }
    for valid in ["", "missing", r"ABC\n"] {
        let hits = search(&doc, valid, options());
        assert!(hits.issue().is_none() && hits.is_empty());
    }
}

#[test]
fn regex_combines_with_case_change_and_whole_word_filters_on_the_original_neighbors() {
    let text = "@@ -1,2 +1,2 @@\n 原样 ADC\\d+ ADC0\n-ADC1 adc2 _ADC3 子ADC4\n+ADC6 [adc7] ADC8x xA-A-A! 👩‍💻 👩 e\u{301} e\n";
    let doc = DiffDocument::parse(text.as_bytes().to_vec());
    let query = r"ADC\d+";
    assert_eq!(search(&doc, query, SearchOptions::default()).len(), 1);
    let mut opts = options();
    assert_eq!(search(&doc, query, opts).len(), 8);
    opts.whole_word = true;
    assert_eq!(search(&doc, query, opts).len(), 5);
    opts.case_sensitive = true;
    assert_eq!(search(&doc, query, opts).len(), 3);
    opts.changes_only = true;
    let changed = search(&doc, query, opts);
    assert_eq!(changed.len(), 2);
    assert_eq!(changed.get(&doc, 0).unwrap().index, 2);
    assert_eq!(changed.get(&doc, 1).unwrap().index, 3);
    assert!(!changed.contains_line(1));
    let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, false, None, Some(&changed), || false).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows.indices(&doc, 0), Some([Some(2), Some(3)]));
    let line = doc.line(3).unwrap();
    for (query, expected) in [(r"A[-]A", "A-A"), ("👩", "👩"), ("e", "e")] {
        let hits = search(&doc, query, opts);
        assert_eq!(hits.len(), 1);
        let hit = hits.get(&doc, 0).unwrap();
        assert_eq!(hit.range.start, line.text.rfind(expected).unwrap());
        assert_eq!(&line.text[hit.range], expected);
    }
}

#[test]
fn zero_width_positions_are_skipped_without_splitting_scalars_or_losing_later_text() {
    let text = "你aa💡a世界";
    let doc = DiffDocument::parse(text.as_bytes().to_vec());
    for needle in ["^", "$", r"\b", "(?:)", "^|$"] {
        let hits = search(&doc, needle, options());
        assert!(hits.is_empty());
        assert_eq!(hits.issue(), Some(&SearchIssue::OnlyEmpty));
    }
    let hits = search(&doc, "a*", options());
    assert_eq!(hits.issue(), None);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits.get(&doc, 0).unwrap().range, 3..5);
    assert_eq!(hits.get(&doc, 1).unwrap().range, 9..10);
    assert_eq!(hits.in_range(0, text, 4..10).len(), 2);
    let anchors = search(&doc, r"^.|.$", options());
    assert_eq!(anchors.len(), 2);
    assert_eq!(&text[anchors.get(&doc, 1).unwrap().range], "界");
}

#[test]
fn greedy_and_anchored_hits_survive_decoding_wrapping_and_narrow_clips() {
    let middle = "通道123，".repeat(30_000);
    let text = format!("起点\t{middle}终点");
    let patch = format!("@@ -1 +1 @@\n-对照\n+{text}\n");
    for encoding in [DiffEncoding::Utf8, DiffEncoding::Gb18030] {
        let raw = if encoding == DiffEncoding::Gb18030 {
            encoding_rs::GB18030.encode(&patch).0.into_owned()
        } else {
            patch.as_bytes().to_vec()
        };
        let doc = DiffDocument::parse(raw);
        let metrics = TextMetrics::build(&doc, encoding, || false).unwrap();
        let hits =
            SearchIndex::build_measured(&doc, &metrics, r"^起点\t.*终点$", options(), || false)
                .unwrap();
        assert_eq!(hits.len(), 1);
        let hit = hits.get_measured(&doc, &metrics, 0).unwrap();
        assert_eq!(hit.index, 2);
        assert_eq!(hit.range, 0..text.len());
        for byte in [0, 4096, text.len() / 2, text.len() - 1] {
            assert_eq!(
                hits.in_range(2, &text, byte..byte + 1),
                std::slice::from_ref(&hit)
            );
        }
        let rows = ViewRows::build(&doc, &metrics, false, Some(36), Some(&hits), || false).unwrap();
        assert_eq!(rows.indices(&doc, 0), Some([Some(1), Some(2)]));
        let tail = TextPoint {
            index: 2,
            byte: text.len() - "终点".len(),
        };
        assert!(rows.locate(&doc, tail).unwrap() > 1000);
        let end = SearchIndex::build_measured(&doc, &metrics, r"终\p{Han}$", options(), || false)
            .unwrap();
        assert_eq!(
            end.get_measured(&doc, &metrics, 0).unwrap().range,
            tail.byte..text.len()
        );
    }
}

#[test]
fn dense_variable_spans_keep_global_ordinals_across_rows_and_sparse_checkpoints() {
    let text = format!(
        "{}{}{}",
        "甲 ADC1 adc123 ".repeat(80),
        "-".repeat(6000),
        "尾 ADC88 ".repeat(70)
    );
    let doc = DiffDocument::parse(format!("{text}\n{text}\n").into_bytes());
    let hits = search(&doc, r"ADC\d+", options());
    assert_eq!(hits.len(), 460);
    for index in [0, 1] {
        let row = hits.in_range(index, &text, 0..usize::MAX);
        assert_eq!(row.len(), 230);
        for (i, hit) in row.iter().enumerate() {
            assert_eq!(hit.ordinal, 230 * index + i);
            assert_eq!(hits.get(&doc, hit.ordinal).as_ref(), Some(hit));
            let end = hit.range.end;
            assert_eq!(
                hits.in_range(index, &text, end - 1..end),
                std::slice::from_ref(hit)
            );
            assert!(hits.in_range(index, &text, end..end + 1).is_empty());
        }
    }
}

#[test]
fn cancelled_search_discards_errors_partial_matches_and_zero_width_walks() {
    let doc = DiffDocument::parse("你".repeat(200_000).into_bytes());
    assert!(SearchIndex::build(&doc, DiffEncoding::Utf8, "[", options(), || true).is_none());
    for query in [".", "(?:)"] {
        let calls = Cell::new(0);
        let hits = SearchIndex::build(&doc, DiffEncoding::Utf8, query, options(), || {
            calls.set(calls.get() + 1);
            calls.get() == 100
        });
        assert!(hits.is_none());
        assert_eq!(calls.get(), 100);
    }
}

#[test]
fn resource_limits_discard_partial_indexes_and_do_not_look_like_cancellation() {
    let doc = DiffDocument::parse(b"ab\ncd\n".to_vec());
    for (limits, expected) in [
        (
            Limits {
                max_spans: 3,
                ..LIMITS
            },
            SearchIssue::IndexTooLarge,
        ),
        (
            Limits {
                timeout: Duration::ZERO,
                ..LIMITS
            },
            SearchIssue::TimedOut,
        ),
    ] {
        let hits = SearchIndex::build_regex(
            &doc,
            DiffEncoding::Utf8,
            ".",
            options(),
            || false,
            |i| doc.line(i),
            limits,
        )
        .unwrap();
        assert_eq!(hits.issue(), Some(&expected));
        assert!(hits.is_empty() && hits.groups().next().is_none());
        assert!(hits.in_range(0, "ab", 0..2).is_empty());
    }
}

#[test]
fn a_greedy_rejected_identifier_skips_invalid_starts_and_still_finds_the_tail() {
    let prefix = format!("x{} ", "a".repeat(800_000));
    let doc = DiffDocument::parse(format!("{prefix}aaa").into_bytes());
    let hits = search(
        &doc,
        "a+",
        SearchOptions {
            whole_word: true,
            ..options()
        },
    );
    assert_eq!(hits.issue(), None);
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits.get(&doc, 0).unwrap().range,
        prefix.len()..prefix.len() + 3
    );
}
