use super::*;
use crate::TextPoint;

fn range(side: Side, index: usize, from: usize, to: usize) -> TextSelection {
    TextSelection {
        side,
        anchor: TextPoint { index, byte: from },
        head: TextPoint { index, byte: to },
    }
}

#[test]
fn selection_query_reads_only_the_original_decoded_side_and_escapes_for_the_active_mode() {
    let token = " 编码\t👩‍💻[a-z]+(x).*\\d?$^|{2} ";
    let doc = DiffDocument::parse(
        format!("@@ -1,2 +1,2 @@\n-旧{token}左\n+新{token}右\n 末行\n").into_bytes(),
    );
    let metrics = TextMetrics::with_tabs(&doc, DiffEncoding::Utf8, 8, || false).unwrap();
    for (side, index) in [(Side::Left, 1), (Side::Right, 2), (Side::Unified, 2)] {
        let rows = ViewRows::build(&doc, &metrics, side == Side::Unified, Some(5), None, || {
            false
        })
        .unwrap();
        let selection = range(side, index, token.len() + 3, 3);
        assert!(rows.locate(&doc, selection.anchor) > rows.locate(&doc, selection.head));
        for regex in [false, true] {
            let options = SearchOptions {
                regex,
                ..Default::default()
            };
            let query = options
                .selection_query(&doc, &metrics, &rows, selection)
                .unwrap();
            assert_eq!(query == token, !regex);
            let hits =
                SearchIndex::build_measured(&doc, &metrics, &query, options, || false).unwrap();
            assert_eq!(hits.issue(), None);
            assert_eq!(hits.len(), 2);
            for ordinal in 0..2 {
                let hit = hits.get_measured(&doc, &metrics, ordinal).unwrap();
                assert_eq!(hit.index, ordinal + 1);
                assert_eq!(hit.range, 3..3 + token.len());
            }
        }
    }
}

#[test]
fn selection_query_rejects_non_source_hidden_wrong_side_and_invalid_ranges() {
    let doc = DiffDocument::parse("@@ -1,2 +1,2 @@\n-旧\n+新\n context\n".as_bytes().to_vec());
    let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
    let options = SearchOptions::default();
    let hits = SearchIndex::build_measured(&doc, &metrics, "新", options, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, false, None, Some(&hits), || false).unwrap();
    let query = |s| options.selection_query(&doc, &metrics, &rows, s);
    let left = range(Side::Left, 1, 0, 3);
    assert_eq!(query(left).as_deref(), Some("旧")); // paired side remains visible
    let mut multiline = left;
    multiline.head = TextPoint { index: 3, byte: 0 };
    for selection in [
        multiline,
        range(Side::Left, 3, 0, 4),
        range(Side::Left, 2, 0, 3),
        range(Side::Unified, 1, 0, 3),
        range(Side::Left, 1, 0, 0),
        range(Side::Left, 1, 0, 1),
        range(Side::Left, 1, 0, 4),
        range(Side::Left, 100, 0, 3),
    ] {
        assert_eq!(query(selection), None);
    }
    let all = ViewRows::build(&doc, &metrics, true, None, None, || false).unwrap();
    assert_eq!(
        options.selection_query(&doc, &metrics, &all, range(Side::Unified, 0, 0, 2)),
        None
    );
}

#[test]
fn selection_query_limits_decoded_utf8_bytes_and_never_normalizes_or_truncates() {
    let boundary = "😀".repeat(1024);
    let line = format!("{boundary}x");
    let doc = DiffDocument::parse(format!("@@ -1 +1 @@\n-old\n+{line}\n").into_bytes());
    let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, true, None, None, || false).unwrap();
    let query = |len| {
        SearchOptions::default().selection_query(
            &doc,
            &metrics,
            &rows,
            range(Side::Unified, 2, 0, len),
        )
    };
    assert_eq!(query(boundary.len()), Some(boundary));
    assert_eq!(query(line.len()), None);
    for sep in ["\0", "\r", "\u{85}", "\u{2028}", "\u{2029}"] {
        let text = format!("a{sep}b");
        let doc = DiffDocument::parse(format!("@@ -1 +1 @@\n-old\n+{text}\n").into_bytes());
        let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
        let rows = ViewRows::build(&doc, &metrics, true, None, None, || false).unwrap();
        assert_eq!(
            SearchOptions::default().selection_query(
                &doc,
                &metrics,
                &rows,
                range(Side::Unified, 2, 0, text.len()),
            ),
            None
        );
    }
}

#[test]
fn selection_query_uses_the_readers_gb18030_decoder() {
    let doc = DiffDocument::parse(b"@@ -1 +1 @@\n-old\n+\xd6\xd0\xce\xc4\tA\n".to_vec());
    let metrics = TextMetrics::build(&doc, DiffEncoding::Gb18030, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, true, None, None, || false).unwrap();
    assert_eq!(
        SearchOptions::default()
            .selection_query(&doc, &metrics, &rows, range(Side::Unified, 2, 3, 7),)
            .as_deref(),
        Some("文\t"),
    );
}
