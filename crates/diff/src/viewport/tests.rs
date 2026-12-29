use super::*;
use crate::{SearchOptions, Side, TextSelection};

#[test]
fn split_extents_distinguish_preamble_spanning_rows_context_and_side_eof() {
    let (_, metrics) = read(
        "diff --git a/long-old-file b/long-new-file\n@@ -1,2 +1,2 @@\n 共同文字\n-\told\n+new\n\\ No newline at end of file\n",
    );
    assert_eq!(
        metrics.split_columns(Side::Unified, false),
        metrics.max_columns()
    );
    assert_eq!(
        metrics.split_columns(Side::Unified, true),
        "@@ -1,2 +1,2 @@".len()
    );
    assert_eq!(metrics.split_columns(Side::Left, false), 8);
    assert_eq!(
        metrics.split_columns(Side::Right, false),
        "\\ No newline at end of file".len()
    );
    assert_eq!(
        metrics.body_columns(),
        metrics.split_columns(Side::Right, true)
    );
    let (_, metrics) = read("@@ -1 +1 @@\n-old\n\\ No newline at end of file\n+new\n");
    assert_eq!(metrics.split_columns(Side::Right, false), 3);
    assert_eq!(
        metrics.split_columns(Side::Left, false),
        "\\ No newline at end of file".len()
    );
}

#[test]
fn adjacent_sources_stay_in_their_pane_skip_padding_and_stop_at_both_edges() {
    let (doc, metrics) = read(
        "diff --git a/a b/a\n@@ -1,3 +1,4 @@\n first\n-old\n+new wrapped\n+extra\n last\n@@ -9 +10 @@\n-tail\n\\ No newline at end of file\n+end\n\\ No newline at end of file\n",
    );
    assert!(doc.issues().is_empty());
    for (side, expected) in [
        (Side::Unified, &[2, 3, 4, 5, 6, 8, 10][..]),
        (Side::Left, &[2, 3, 6, 8]),
        (Side::Right, &[2, 4, 5, 6, 10]),
    ] {
        for wrap in [None, Some(3)] {
            let rows = ViewRows::build(&doc, &metrics, side == Side::Unified, wrap, None, || false)
                .unwrap()
                .fold_preamble(&doc);
            let seek = |from, back| rows.adjacent_source(&doc, side, from, back);
            assert_eq!(seek(None, false), expected.first().copied());
            assert_eq!(seek(None, true), expected.last().copied());
            for (pos, &index) in expected.iter().enumerate() {
                assert_eq!(
                    seek(Some(index), true),
                    pos.checked_sub(1).map(|i| expected[i])
                );
                assert_eq!(seek(Some(index), false), expected.get(pos + 1).copied());
            }
            for index in (0..doc.len()).filter(|i| !expected.contains(i)) {
                assert_eq!(seek(Some(index), true), None);
                assert_eq!(seek(Some(index), false), None);
            }
            let wrong = if side == Side::Unified {
                Side::Left
            } else {
                Side::Unified
            };
            assert_eq!(rows.adjacent_source(&doc, wrong, None, false), None);
            assert_eq!(seek(Some(usize::MAX), true), None);
        }
    }
}

#[test]
fn adjacent_sources_skip_folded_context_and_filter_gaps_in_both_directions() {
    let (doc, metrics) =
        read("@@ -1,6 +1,7 @@\n hitA\n hidden\n hidden\n hidden\n hitB\n+extra\n hitC\n");
    let folds = ContextIndex::build(&doc, || false).unwrap().select(&[0]);
    let hits = SearchIndex::build(&doc, DiffEncoding::Utf8, "hit", Default::default(), || {
        false
    })
    .unwrap();
    for side in [Side::Unified, Side::Left, Side::Right] {
        for filter in [None, Some(&hits)] {
            let rows = ViewRows::project(
                &doc,
                &metrics,
                side == Side::Unified,
                Some(2),
                filter,
                &folds,
                || false,
            )
            .unwrap();
            let seek = |from, back| rows.adjacent_source(&doc, side, Some(from), back);
            assert_eq!(seek(1, false), Some(5));
            assert_eq!(seek(5, true), Some(1));
            assert_eq!(seek(3, true), None);
            let extra = filter.is_none() && side != Side::Left;
            assert_eq!(seek(5, false), Some(if extra { 6 } else { 7 }));
            assert_eq!(seek(7, true), Some(if extra { 6 } else { 5 }));
        }
    }
}

#[test]
fn a_pane_with_only_padding_has_no_keyboard_selection_endpoints() {
    let (doc, metrics) = read("@@ -0,0 +1 @@\n+only a new line\n");
    let rows = ViewRows::build(&doc, &metrics, false, Some(1), None, || false).unwrap();
    for back in [false, true] {
        assert_eq!(rows.adjacent_source(&doc, Side::Left, None, back), None);
        assert_eq!(rows.adjacent_source(&doc, Side::Right, None, back), Some(1));
        assert_eq!(rows.adjacent_source(&doc, Side::Right, Some(1), back), None);
    }
}

#[test]
fn visibility_checks_compare_only_selected_source_rows_in_either_direction() {
    let (doc, metrics) = read("@@ -1,4 +1,5 @@\n hitA\n hitB\n+new_only\n hidden\n hitC\n");
    let hits = SearchIndex::build(&doc, DiffEncoding::Utf8, "hit", Default::default(), || {
        false
    })
    .unwrap();
    for side in [Side::Unified, Side::Left, Side::Right] {
        let unified = side == Side::Unified;
        let plain = ViewRows::plain(&doc, unified);
        let filtered =
            ViewRows::build(&doc, &metrics, unified, Some(3), Some(&hits), || false).unwrap();
        let wrapped = ViewRows::build(&doc, &metrics, unified, Some(3), None, || false).unwrap();
        for (from, to, unchanged) in [
            (1, 2, true),
            (2, 1, true),
            (1, 5, false),
            (5, 1, false),
            (1, 1, true),
            (4, 4, false),
        ] {
            let sel = TextSelection {
                side,
                anchor: TextPoint {
                    index: from,
                    byte: 0,
                },
                head: TextPoint { index: to, byte: 3 },
            };
            assert_eq!(filtered.same_selected_rows(&plain, &doc, sel), unchanged);
            assert_eq!(plain.same_selected_rows(&filtered, &doc, sel), unchanged);
            assert!(wrapped.same_selected_rows(&plain, &doc, sel));
            let copy = |view: &ViewRows| {
                doc.selected_text(DiffEncoding::Utf8, sel, |index| {
                    view.locate(&doc, TextPoint { index, byte: 0 }).is_some()
                })
            };
            assert_eq!(copy(&plain) == copy(&filtered), unchanged);
            assert_eq!(copy(&wrapped), copy(&plain));
            if from == 1 && to == 5 {
                assert_eq!(copy(&filtered).as_deref(), Some("hitA\r\nhitB\r\nhit"));
                assert!(copy(&plain).unwrap().contains("hidden"));
            }
        }
    }
}

#[test]
fn hidden_opposite_side_edits_do_not_invalidate_a_contiguous_pane_selection() {
    let (doc, metrics) = read("@@ -1,2 +1,3 @@\n hitA\n+extra\n hitB\n");
    let hits = SearchIndex::build(&doc, DiffEncoding::Utf8, "hit", Default::default(), || {
        false
    })
    .unwrap();
    let all = ViewRows::plain(&doc, false);
    let filtered = ViewRows::build(&doc, &metrics, false, None, Some(&hits), || false).unwrap();
    for side in [Side::Left, Side::Right] {
        let selection = TextSelection {
            side,
            anchor: TextPoint { index: 1, byte: 1 },
            head: TextPoint { index: 3, byte: 2 },
        };
        assert_eq!(
            filtered.same_selected_rows(&all, &doc, selection),
            side == Side::Left
        );
    }
}

#[test]
fn unwrapped_origin_keeps_leading_marks_for_regex_highlights_and_selection() {
    for prefix in ["\u{301}", "\u{200b}\u{200c}"] {
        let text = format!("{prefix}通道{}", "A".repeat(LONG));
        let (doc, metrics) = read(&format!("@@ -0,0 +1 @@\n+{text}\n"));
        let opts = SearchOptions {
            regex: true,
            ..Default::default()
        };
        let hits = SearchIndex::build_measured(&doc, &metrics, r"^[\p{M}\p{Cf}]+", opts, || false)
            .unwrap();
        let hit = hits.get_measured(&doc, &metrics, 0).unwrap();
        assert_eq!(hit.range, 0..prefix.len());
        let first = metrics.window(1, &text, 0..4);
        assert_eq!(
            hits.in_range(1, &text, first.bytes.clone()),
            std::slice::from_ref(&hit)
        );
        let rendered = RenderedText::new(&text, &first).unwrap();
        assert_eq!(rendered.text, format!("{prefix}通道"));
        assert_eq!(rendered.local_range(hit.range), Some(0..prefix.len()));
        assert_eq!(rendered.source_byte(0), 0);
        assert_eq!(metrics.window(1, &text, 0..0).bytes, 0..0);
        assert_eq!(metrics.window(1, &text, 2..4).bytes.start, prefix.len() + 3);
    }
}

#[test]
fn a_wide_tab_cannot_force_visible_letters_beyond_a_narrow_pane() {
    let (doc, _) = read("@@ -0,0 +1 @@\n+\tABCDEFGHIJK\n");
    let metrics = TextMetrics::with_tabs(&doc, DiffEncoding::Utf8, 16, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, true, Some(4), None, || false).unwrap();
    let first = rows.locate(&doc, TextPoint { index: 1, byte: 0 }).unwrap();
    let text = doc.line(1).unwrap().text;
    let parts = (first..rows.len())
        .map(|i| &text[rows.fragment(i, false, text.len()).unwrap().bytes])
        .collect::<Vec<_>>();
    assert_eq!(parts, ["\t", "ABCD", "EFGH", "IJK"]);
}

#[test]
fn folding_existing_context_keeps_anchors_search_and_write_indices_independent() {
    let (doc, metrics) = read(
        "diff --git a/a b/a\n@@ -1,8 +1,8 @@\n zero\n one\n two\n three\n four\n five\n-before\n+after\n tail\n@@ -20,6 +20,6 @@\n-x\n+y\n x1\n x2\n x3\n x4\n x5\n",
    );
    assert!(doc.issues().is_empty());
    assert!(ContextIndex::build(&doc, || true).is_none());
    let index = ContextIndex::build(&doc, || false).unwrap();
    let h = doc.hunks()[0].header;
    let other = doc.hunks()[1].header;
    assert_eq!(index.hidden_count(h), 4);
    assert_eq!(index.hidden_count(other), 3);
    let folds = index.select(&[usize::MAX, h, h]);
    assert_eq!(folds.after(h + 1), Some((h, 4)));
    assert_eq!(folds.after(usize::MAX), None);
    assert_eq!(folds.enclosing_header(h + 1), None);
    assert_eq!(folds.enclosing_header(h + 2), Some(h));
    let matches = SearchIndex::build(
        &doc,
        DiffEncoding::Utf8,
        "three",
        SearchOptions::default(),
        || false,
    )
    .unwrap();
    for unified in [true, false] {
        for wrap in [None, Some(4)] {
            let rows = ViewRows::project(&doc, &metrics, unified, wrap, None, &folds, || false)
                .unwrap()
                .fold_preamble(&doc);
            assert!(rows.has_folds());
            assert!(!rows.is_filtered());
            assert!(rows.hidden_prefix() > 0);
            for i in h..doc.len() {
                assert_eq!(
                    rows.locate(&doc, TextPoint { index: i, byte: 0 }).is_some(),
                    !(h + 2..h + 6).contains(&i)
                );
            }
            let lookup = ViewRows::project(
                &doc,
                &metrics,
                unified,
                wrap,
                Some(&matches),
                &folds,
                || false,
            )
            .unwrap();
            assert!(lookup.is_filtered());
            assert!(!lookup.has_folds());
            assert_eq!(
                lookup.locate(
                    &doc,
                    TextPoint {
                        index: h + 4,
                        byte: 0
                    }
                ),
                Some(0)
            );
            let map = ChangeMap::build(&doc, &rows, None, || false).unwrap();
            assert_eq!(map.rows(), rows.len());
            let a = rows
                .locate(
                    &doc,
                    TextPoint {
                        index: h + 7,
                        byte: 0,
                    },
                )
                .unwrap();
            assert!(map.bands(MapKind::Deletion).iter().any(|r| r.contains(&a)));
        }
    }
}

#[test]
fn tab_stops_and_visible_marks_roundtrip_for_both_panes_and_clipped_text() {
    let text = "中 a\tb \tfoo\t👩‍💻";
    let body = format!("@@ -1 +1 @@\n-{text}\n+{text}\n");
    let (doc, _) = read(&body);
    for tab in [1, 2, 3, 4, 8, 16] {
        let metrics = TextMetrics::with_tabs(&doc, DiffEncoding::Utf8, tab, || false).unwrap();
        let end = metrics.column(1, text, text.len()).unwrap();
        let mut expected = 4;
        expected += tab - expected % tab + 2;
        expected += tab - expected % tab + 3;
        expected += tab - expected % tab + 2;
        assert_eq!(end, expected);
        for unified in [true, false] {
            let rows = ViewRows::build(&doc, &metrics, unified, Some(9), None, || false).unwrap();
            for (index, right) in [(1, false), (2, !unified)] {
                let mut rebuilt = String::new();
                for v in 0..rows.len() {
                    if rows.indices(&doc, v).unwrap()[usize::from(right)] != Some(index) {
                        continue;
                    }
                    let part = rows.fragment(v, right, text.len()).unwrap();
                    let ink = RenderedText::with_tabs(text, &part, tab, true).unwrap();
                    assert!(!ink.text.contains('\t'));
                    let start = part.bytes.start;
                    for (byte, c) in text[part.bytes.clone()].char_indices() {
                        let raw = start + byte..start + byte + c.len_utf8();
                        let position = ink.local_range(raw.clone()).unwrap();
                        assert_eq!(ink.source_byte(position.start), raw.start);
                        assert_eq!(ink.source_byte(position.end), raw.end);
                        if c == ' ' {
                            assert_eq!(&ink.text[position.clone()], "·");
                        }
                        if c == '\t' {
                            assert!(ink.text[position].starts_with('→'));
                        }
                    }
                    rebuilt.push_str(&text[part.bytes.clone()]);
                }
                assert_eq!(rebuilt, text);
            }
        }
        let window = metrics.window(1, text, 3..end);
        let ink = RenderedText::with_tabs(text, &window, tab, true).unwrap();
        for mark in ink.markers() {
            assert!(matches!(&text[mark.clone()], " " | "\t"));
            assert!(ink.local_range(mark).is_some());
        }
    }
}

#[test]
fn ending_labels_follow_git_markers_and_keep_literal_cr_bytes() {
    use crate::LineEnding::*;
    let raw=b"@@ -1,3 +1,3 @@\n one\r\n two\n-old\r\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n";
    let (doc, _) = read(std::str::from_utf8(raw).unwrap());
    let endings: Vec<_> = (0..doc.len()).map(|i| doc.line_ending(i)).collect();
    assert_eq!(
        endings,
        [
            None,
            Some(Crlf),
            Some(Lf),
            Some(Missing),
            None,
            Some(Missing),
            None
        ]
    );
    assert_eq!(doc.line(3).unwrap().text, "old\r");
    assert_eq!(doc.raw_line(3).unwrap(), b"-old\r\n");
    assert_eq!(doc.raw(), raw);
}

fn read(data: &str) -> (DiffDocument, TextMetrics) {
    let doc = DiffDocument::parse(data.as_bytes().to_vec());
    let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
    (doc, metrics)
}

#[test]
fn aligned_split_wrap_uses_padding_and_picks_up_the_next_row() {
    let (doc, metrics) = read("@@ -1,2 +1,2 @@\n-abc\n+1234567890\n end\n");
    let rows = ViewRows::build(&doc, &metrics, false, Some(4), None, || false).unwrap();
    let top = rows.locate(&doc, TextPoint { index: 1, byte: 0 }).unwrap();
    assert_eq!(rows.indices(&doc, top), Some([Some(1), Some(2)]));
    assert_eq!(rows.indices(&doc, top + 1), Some([None, Some(2)]));
    assert_eq!(rows.indices(&doc, top + 2), Some([None, Some(2)]));
    assert_eq!(rows.indices(&doc, top + 3), Some([Some(3), Some(3)]));
    assert_eq!(
        rows.locate(&doc, TextPoint { index: 2, byte: 5 }),
        Some(top + 1)
    );
    assert_eq!(rows.fragment(top + 2, true, 10).unwrap().bytes, 8..10);
    assert!(rows.fragment(top + 1, false, 3).is_none());
    assert!(rows.indices(&doc, rows.len()).is_none());
}

#[test]
fn filters_include_the_matching_pair_without_renumbering_the_patch() {
    let (doc, metrics) = read("@@ -1,3 +1,3 @@\n visible\n-old\n+new\n tail\n");
    let matches = SearchIndex::build(
        &doc,
        DiffEncoding::Utf8,
        "new",
        SearchOptions::default(),
        || false,
    )
    .unwrap();
    for unified in [false, true] {
        let rows =
            ViewRows::build(&doc, &metrics, unified, None, Some(&matches), || false).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.locate(&doc, TextPoint { index: 3, byte: 0 }), Some(0));
        assert_eq!(
            rows.locate(&doc, TextPoint { index: 2, byte: 0 }),
            if unified { None } else { Some(0) }
        );
        assert!(rows.locate(&doc, TextPoint { index: 1, byte: 0 }).is_none());
    }
}

#[test]
fn wraps_reconstruct_cjk_emoji_tabs_and_combining_sequences() {
    let text = "a中👩‍💻\t🇨🇳e\u{301}尾\tabc";
    let (doc, metrics) = read(&format!("@@ -0,0 +1 @@\n+{text}\n"));
    let rows = ViewRows::build(&doc, &metrics, true, Some(4), None, || false).unwrap();
    let start = rows.locate(&doc, TextPoint { index: 1, byte: 0 }).unwrap();
    let mut rebuilt = String::new();
    for item in start..rows.len() {
        let fragment = rows.fragment(item, false, text.len()).unwrap();
        assert_eq!(
            rows.locate(
                &doc,
                TextPoint {
                    index: 1,
                    byte: fragment.bytes.start
                }
            ),
            Some(item)
        );
        let part = &text[fragment.bytes];
        assert!(!part.starts_with(['\u{301}', '\u{200d}', '💻', '🇳']));
        rebuilt.push_str(part);
    }
    assert_eq!(rebuilt, text);
    assert!(metrics.column(1, text, 2).is_none());
    assert_eq!(metrics.column(1, text, text.len()), Some(19));
}

#[test]
fn horizontal_slices_can_reach_the_final_character_of_generated_source() {
    let body = format!("{}你好!", "abcd".repeat(300_000));
    let (doc, metrics) = read(&format!("@@ -0,0 +1 @@\n+{body}\n"));
    assert_eq!(metrics.max_columns(), 1_200_005);
    assert_eq!(metrics.long.len(), 1);
    assert!(metrics.long[0].marks.len() < 5_000);
    let row = metrics.line(&doc, 1).unwrap();
    for (cols, expected) in [
        (0..4, "abcd"),
        (1_200_001..1_200_003, "你好"),
        (1_200_004..1_200_005, "!"),
    ] {
        let slice = metrics.window(1, &row.text, cols);
        assert_eq!(&row.text[slice.bytes], expected);
    }
    assert!(TextMetrics::build(&doc, DiffEncoding::Utf8, || true).is_none());
}

#[test]
fn sparse_tab_expansion_round_trips_and_copy_retains_source_bytes() {
    let (doc, _) = read("@@ -0,0 +1 @@\n+abc\tX\t中文\u{0001}\n");
    let data = doc.line(1).unwrap();
    let fragment = DisplaySlice {
        bytes: 3..data.text.len(),
        column: 3,
    };
    let rendered = RenderedText::new(&data.text, &fragment).unwrap();
    assert_eq!(rendered.text, " X   中文␁");
    assert_eq!(rendered.local_range(5..6), Some(2..5));
    assert_eq!(rendered.source_byte(3), 5);
    assert_eq!(rendered.source_byte(4), 6);
    assert_eq!(rendered.source_byte(usize::MAX), data.text.len());
    for (i, c) in data.text.char_indices().skip(3) {
        let position = rendered.local_range(i..i + c.len_utf8()).unwrap();
        assert_eq!(rendered.source_byte(position.start), i);
        assert_eq!(rendered.source_byte(position.end), i + c.len_utf8());
    }
    let selection = TextSelection {
        side: Side::Right,
        anchor: TextPoint {
            index: 1,
            byte: rendered.source_byte(2),
        },
        head: TextPoint {
            index: 1,
            byte: rendered.source_byte(11),
        },
    };
    assert_eq!(
        doc.selected_text(DiffEncoding::Utf8, selection, |_| true)
            .as_deref(),
        Some("\t中文")
    );
}

#[test]
fn rows_are_lossless_and_bijective_across_partial_split_and_wrap_patterns() {
    let mut source = "@@ -1,300 +1,300 @@\n".to_string();
    for i in 0..300 {
        source.push_str(&format!(
            "-{}\n+{}\n",
            "旧a ".repeat(i % 17),
            "新版".repeat(i % 19)
        ));
    }
    let (doc, metrics) = read(&source);
    for unified in [false, true] {
        for wrap in [None, Some(4), Some(12), Some(100)] {
            let rows = ViewRows::build(&doc, &metrics, unified, wrap, None, || false).unwrap();
            let mut joined = vec![String::new(); doc.len()];
            for row in 0..rows.len() {
                for (side, index) in rows.indices(&doc, row).unwrap().into_iter().enumerate() {
                    let Some(index) = index else {
                        continue;
                    };
                    let text = doc.line(index).unwrap().text;
                    let part = rows.fragment(row, side == 1, text.len()).unwrap();
                    assert_eq!(
                        rows.locate(
                            &doc,
                            TextPoint {
                                index,
                                byte: part.bytes.start
                            }
                        ),
                        Some(row)
                    );
                    if side == 1 && doc.kind(index) == Some(LineKind::Hunk) {
                        continue;
                    }
                    joined[index].push_str(&text[part.bytes]);
                }
            }
            for (i, joined) in joined.iter().enumerate() {
                assert_eq!(joined, &doc.line(i).unwrap().text);
            }
        }
    }
}

#[test]
fn folding_plain_and_wrapped_headers_retains_real_patch_locations() {
    let (doc, metrics) = read(
        "diff --git a/文档 b/文档\nindex abcdef0123456789..0fedcba987654321 100644\n--- a/文档\n+++ b/文档\n@@ -1,2 +1,2 @@\n-old\n+new text\tmore\n tail\n",
    );
    assert!(metrics.body_columns() < metrics.max_columns());
    for unified in [true, false] {
        for wrap in [None, Some(5)] {
            let rows = ViewRows::build(&doc, &metrics, unified, wrap, None, || false).unwrap();
            let all = rows.len();
            let visible = rows.fold_preamble(&doc);
            assert!(visible.hidden_prefix() >= 4);
            assert_eq!(all, visible.len() + visible.hidden_prefix());
            assert_eq!(visible.indices(&doc, 0).unwrap()[0], Some(4));
            assert!(
                visible
                    .locate(&doc, TextPoint { index: 1, byte: 0 })
                    .is_none()
            );
            assert!(visible.indices(&doc, usize::MAX).is_none());
            for i in 4..doc.len() {
                let n = visible
                    .locate(&doc, TextPoint { index: i, byte: 0 })
                    .unwrap();
                assert!(visible.indices(&doc, n).unwrap().contains(&Some(i)));
            }
        }
    }
}
#[test]
fn folding_cannot_hide_mode_changes_or_metadata_only_diffs() {
    for raw in [
        "diff --git a/name b/name\nold mode 100644\nnew mode 100755\n@@ -1 +1 @@\n-old\n+new\n",
        "diff --git a/name b/name\nold mode 100644\nnew mode 100755\n",
        "diff --git a/old b/new\nsimilarity index 90%\nrename from old\nrename to new\n@@ -1 +1 @@\n-a\n+b\n",
    ] {
        let (doc, _) = read(raw);
        assert_eq!(
            ViewRows::plain(&doc, true).fold_preamble(&doc).len(),
            doc.len()
        );
    }
}
