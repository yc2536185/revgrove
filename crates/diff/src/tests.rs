use super::*;

fn parse(text: &str) -> DiffDocument {
    DiffDocument::parse(text.as_bytes().to_vec())
}

fn check_indexes(doc: &DiffDocument) {
    let mut reconstructed = vec![];
    for index in 0..doc.len() {
        reconstructed.extend_from_slice(doc.raw_line(index).unwrap());
        let row = doc.split_index(index).unwrap();
        let split = doc.split_line(row).unwrap();
        assert!(
            split
                .left
                .iter()
                .chain(&split.right)
                .any(|l| l.index == index)
        );
        let line = doc.line(index).unwrap();
        for range in doc.highlights(index) {
            assert!(range.start < range.end);
            assert!(line.text.get(range).is_some());
        }
    }
    assert_eq!(reconstructed, doc.raw());
    assert!(doc.raw_line(doc.len()).is_none());
    assert!(doc.line(usize::MAX).is_none());
    assert!(doc.split_line(doc.split_len()).is_none());
    assert!(doc.split_index(doc.len()).is_none());
    assert!(doc.highlights(usize::MAX).is_empty());
}

#[test]
fn empty_and_unterminated_input() {
    let empty = parse("");
    assert!(empty.is_empty());
    check_indexes(&empty);
    let doc = parse("\n@@ -0,0 +1 @@\n+x\r");
    assert_eq!(doc.line(0).unwrap().kind, LineKind::Other);
    assert_eq!(doc.line(2).unwrap().text, "x\r");
    assert_eq!(doc.hunks()[0].end, 3);
    check_indexes(&doc);
}

#[test]
fn multiple_files_hunks_and_header_like_content() {
    let doc = parse(
        "diff --git a/a b/a\nindex 000..fff 100644\n--- a/a\n+++ b/a\n\
         @@ -4,3 +4,2 @@ foo\n--- old\n--- bar\n+++ new\n end\n\
         @@ -12 +11 @@\n-end\n+changed\n\
         diff --git a/b b/b\n--- /dev/null\n+++ b/b\n@@ -0,0 +1 @@\n+new\n",
    );
    assert!(doc.issues().is_empty());
    assert_eq!(doc.hunks().len(), 3);
    assert_eq!(doc.hunks()[0].header, 4);
    assert_eq!(doc.hunks()[0].end, 9);
    assert_eq!(doc.hunks()[1].end, 12);
    assert_eq!(doc.hunks()[2].old_count, 0);
    assert_eq!(doc.additions(), 3);
    assert_eq!(doc.deletions(), 3);
    assert_eq!(doc.kind(2), Some(LineKind::Header));
    assert_eq!(doc.kind(5), Some(LineKind::Deletion));
    assert_eq!(doc.line(5).unwrap().text, "-- old");
    assert_eq!(doc.line(7).unwrap().text, "++ new");
    assert_eq!(doc.line(8).unwrap().old_lineno, Some(6));
    assert_eq!(doc.line(8).unwrap().new_lineno, Some(5));
    assert_eq!(doc.line(11).unwrap().new_lineno, Some(11));
    assert_eq!(doc.line(16).unwrap().old_lineno, None);
    assert_eq!(doc.line(16).unwrap().new_lineno, Some(1));
    assert_eq!(doc.change_pair(7), Some((5, 7)));
    assert!(doc.split_line(6).unwrap().right.is_none());
    check_indexes(&doc);
}

#[test]
fn preserve_non_utf8_crlf_and_custom_display_decoder() {
    let raw = b"@@ -1 +1 @@ \xff\n-\xd6\xd0\xce\xc4\r\n+\xe4\xb8\xad\xe6\x96\x87\r\n";
    let doc = DiffDocument::parse(raw.to_vec());
    assert!(doc.issues().is_empty());
    assert_eq!(doc.raw(), raw);
    assert_eq!(doc.raw_line(1).unwrap(), b"-\xd6\xd0\xce\xc4\r\n");
    assert!(matches!(doc.line(1).unwrap().text, Cow::Owned(_)));
    let decoded = doc
        .line_with(1, |bytes| {
            assert_eq!(bytes, b"\xd6\xd0\xce\xc4");
            Cow::Borrowed("中文")
        })
        .unwrap();
    assert_eq!(decoded.text, "中文");
    assert!(matches!(doc.line(2).unwrap().text, Cow::Borrowed("中文")));
    check_indexes(&doc);
}

#[test]
fn eof_markers_align_without_consuming_data_rows() {
    let doc =
        parse("@@ -8 +8,2 @@\n-a\n\\ No newline at end of file\n+b\n+c\n\\ 文件末尾没有换行符\n");
    assert!(doc.issues().is_empty());
    assert_eq!(doc.split_len(), 4);
    assert_eq!(doc.change_pair(1), Some((1, 3)));
    assert_eq!(doc.split_line(2).unwrap().left, None);
    assert_eq!(doc.split_line(2).unwrap().right.unwrap().index, 4);
    assert_eq!(doc.split_index(2), Some(3));
    assert_eq!(doc.split_index(5), Some(3));
    assert_eq!(doc.hunks()[0].end, 6);
    check_indexes(&doc);

    let shared = parse("@@ -1,2 +1,2 @@\n-a\n+b\n end\n\\ No newline at end of file\n");
    assert!(shared.issues().is_empty());
    let last = shared.split_line(3).unwrap();
    assert_eq!(last.left, last.right);
    assert_eq!(last.left.unwrap().kind, LineKind::NoNewline);
    check_indexes(&shared);
}

#[test]
fn filtered_context_endings_belong_only_to_the_new_side_even_at_a_shared_hunk_end() {
    let bytes = b"@@ -1,5 +1,5 @@\n one\n-before\r\n+after\n two\r\n-old\n+new\r\n last\n\\ No newline at end of file\n";
    let filtered = DiffDocument::parse_for_display(bytes.to_vec());
    let exact = DiffDocument::parse(bytes.to_vec());
    for doc in [&filtered, &exact] {
        assert!(doc.issues().is_empty());
        assert_eq!(doc.raw(), bytes);
        check_indexes(doc);
        for (i, ending) in [
            (1, LineEnding::Lf),
            (4, LineEnding::Crlf),
            (7, LineEnding::Missing),
        ] {
            assert_eq!(doc.kind(i), Some(LineKind::Context));
            assert_eq!(
                doc.split_indices(doc.split_index(i).unwrap()),
                Some([Some(i), Some(i)])
            );
            assert_eq!(
                doc.line_ending_on(i, Side::Left),
                (!doc.is_display_only()).then_some(ending)
            );
            assert_eq!(doc.line_ending_on(i, Side::Right), Some(ending));
            assert_eq!(doc.line_ending_on(i, Side::Unified), Some(ending));
        }
        assert_eq!(doc.line_ending_on(2, Side::Left), Some(LineEnding::Crlf));
        assert_eq!(doc.line_ending_on(3, Side::Right), Some(LineEnding::Lf));
        assert_eq!(doc.source_index(Side::Left, 5), Some(7));
        assert_eq!(doc.source_index(Side::Right, 5), Some(7));
    }
    assert_eq!(
        filtered.split_indices(filtered.split_index(8).unwrap()),
        Some([None, Some(8)])
    );
    assert_eq!(
        exact.split_indices(exact.split_index(8).unwrap()),
        Some([Some(8), Some(8)])
    );
}

#[test]
fn filtered_context_eof_on_new_side_retains_the_following_old_deletion() {
    let bytes = b"--- a/f\n+++ b/f\n@@ -1,3 +1,2 @@\n-before\n+after\n last\n\\ No newline at end of file\n-\n";
    let strict = DiffDocument::parse(bytes.to_vec());
    assert!(!strict.issues().is_empty());
    assert_eq!(
        PatchBuilder::new(&strict).build([7], PatchDirection::Forward),
        Err(PatchError::Malformed)
    );

    let d = DiffDocument::parse_for_display(bytes.to_vec());
    assert!(d.is_display_only() && d.issues().is_empty());
    assert_eq!(d.raw(), bytes);
    assert_eq!((d.additions(), d.deletions(), d.hunks()[0].end), (1, 2, 8));
    assert_eq!(d.kind(6), Some(LineKind::NoNewline));
    assert_eq!(
        d.split_indices(d.split_index(6).unwrap()),
        Some([None, Some(6)])
    );
    assert_eq!(
        d.split_indices(d.split_index(7).unwrap()),
        Some([Some(7), None])
    );
    assert_eq!(d.change_pair(7), None);
    assert_eq!(d.line_ending_on(5, Side::Right), Some(LineEnding::Missing));
    assert_eq!(
        d.line_ending_on(5, Side::Unified),
        Some(LineEnding::Missing)
    );
    assert_eq!(d.line_ending_on(5, Side::Left), None);
    assert_eq!(d.line_ending_on(7, Side::Left), Some(LineEnding::Lf));
    assert_eq!(d.line_ending_on(7, Side::Right), None);
    assert_eq!(d.source_index(Side::Left, 3), Some(7));
    assert_eq!(d.source_index(Side::Right, 2), Some(5));
    assert_eq!(d.line(7).unwrap().old_lineno, Some(3));
    assert_eq!(d.line(7).unwrap().text, "");
    check_indexes(&d);
}

#[test]
fn display_parser_preserves_localized_marker_bytes_and_hunk_boundaries() {
    let d = DiffDocument::parse_for_display(
        "@@ -32,3 +41 @@\n }\r\n\\ 文件末尾无换行符\n-\r\n-old\n\\ old EOF\ndiff --git a/y b/y\n@@ -2 +2 @@\n-a\n+b\n".as_bytes().to_vec()
    );
    assert!(d.issues().is_empty(), "{:?}", d.issues());
    assert_eq!(d.line(1).unwrap().text, "}\r");
    assert_eq!(d.line(3).unwrap().text, "");
    assert_eq!(d.line_ending_on(3, Side::Left), Some(LineEnding::Crlf));
    assert_eq!(d.line_ending_on(4, Side::Left), Some(LineEnding::Missing));
    assert_eq!(
        d.split_indices(d.split_index(5).unwrap()),
        Some([Some(5), None])
    );
    assert_eq!(d.hunks()[0].end, 6);
    assert_eq!(d.hunks()[1].header, 7);
    assert_eq!(d.source_index(Side::Right, 41), Some(1));
    assert_eq!(d.source_index(Side::Left, 34), Some(4));
    assert_eq!(d.change_pair(8), Some((8, 9)));
    assert_eq!(d.line_ending_on(usize::MAX, Side::Left), None);
    check_indexes(&d);
}

#[test]
fn display_only_does_not_allow_repeated_premature_or_wrong_side_eof() {
    for bytes in [
        "@@ -1,2 +1,2 @@\n line\n\\ premature\n-a\n+b\n",
        "@@ -1 +1,2 @@\n line\n\\ wrong side\n+b\n",
        "@@ -1,2 +1 @@\n line\n\\ end\n\\ repeated\n-\n",
        "@@ -1,2 +1 @@\n line\n\\ end\n",
        "@@ -1,2 +1 @@\n line\n\\ end\n+unexpected\n",
        "@@ -1,2 +1 @@\n-a\n\\ marker\n-b\n+c\n",
    ] {
        let doc = DiffDocument::parse_for_display(bytes.as_bytes().to_vec());
        assert!(!doc.issues().is_empty(), "{bytes}");
        check_indexes(&doc);
    }
    let reverse = DiffDocument::parse_for_display(b"@@ -41 +32,2 @@\n }\n+\n".to_vec());
    assert!(reverse.issues().is_empty());
    assert_eq!(reverse.kind(2), Some(LineKind::Addition));
    assert_eq!(reverse.line(2).unwrap().new_lineno, Some(33));
    assert_eq!(reverse.line_ending_on(1, Side::Right), Some(LineEnding::Lf));
    assert_eq!(reverse.line_ending_on(1, Side::Left), None);
    check_indexes(&reverse);
}

#[test]
fn a_filtered_document_cannot_authorize_any_partial_write_even_when_bytes_match() {
    for text in [
        "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-before\n+after\n",
        "--- a/a\n+++ b/a\n@@ -1,2 +1 @@\n last\n\\ end\n-\n",
        "--- a/a\n+++ b/a\n@@ -33 +41,0 @@\n-\n",
    ] {
        let d = DiffDocument::parse_for_display(text.as_bytes().to_vec());
        assert!(d.issues().is_empty());
        assert_eq!(
            PatchBuilder::new(&d).choices(2, d.len() - 1),
            PatchChoices::default()
        );
        for direction in [PatchDirection::Forward, PatchDirection::Reverse] {
            assert_eq!(
                PatchBuilder::new(&d).build(0..d.len(), direction),
                Err(PatchError::Unsupported)
            );
        }
    }
    let d = parse("--- a/a\n+++ b/a\n@@ -1 +1 @@\n-before\n+after\n");
    assert!(!d.is_display_only());
    assert!(
        PatchBuilder::new(&d)
            .build(3..5, PatchDirection::Forward)
            .is_ok()
    );
}

#[test]
fn binary_payload_and_following_text_are_distinct() {
    let doc = parse(
        "diff --git a/b b/b\nGIT binary patch\nliteral 4\n+++ payload\n@@ invalid\n\n\
         diff --git a/t b/t\n@@ -1 +1 @@\n-x\n+y\n",
    );
    assert!(doc.is_binary());
    assert!(doc.issues().is_empty());
    assert_eq!(doc.hunks().len(), 1);
    assert_eq!(doc.kind(4), Some(LineKind::Binary));
    assert_eq!(doc.kind(9), Some(LineKind::Addition));
    assert!(parse("Binary files a/a and b/a differ\n").is_binary());
    assert!(parse("raw\0bytes").is_binary());
    check_indexes(&doc);
}

#[test]
fn malformed_ranges_do_not_panic_or_misnumber_following_hunks() {
    for header in [
        "@@ -0 +1 @@",
        "@@ -1, +1 @@",
        "@@ -1 +2z @@",
        "@@ -1 +1 @@@",
        "@@ -0,0 +0,0 @@",
        "@@ -1 +4294967295,2 @@",
        "@@ -99999999999999999999999 +1 @@",
        "@@ -1,3 +1,3 @@\n-a\n+b",
        "@@@ -1 -1 +1 @@@",
        "\\ No newline at end of file",
        "@@ -1,2 +1 @@\n-a\n\\ No newline at end of file\n-b\n+c",
    ] {
        let doc = parse(&format!("{header}\n@@ -4294967295 +1,0 @@\n-last\n"));
        assert!(!doc.issues().is_empty(), "{header}");
        assert_eq!(doc.line(doc.len() - 1).unwrap().old_lineno, Some(u32::MAX));
        check_indexes(&doc);
    }
}

#[test]
fn inline_spans_use_utf8_byte_offsets() {
    let doc = parse("@@ -1 +1 @@\n-你好 A🦀 B 1\n+您好 A🌲 B 2\n");
    assert_eq!(doc.highlights(1), vec![0..3, 8..12, 15..16]);
    assert_eq!(doc.highlights(2), vec![0..3, 8..12, 15..16]);
    assert_eq!(
        inline_changes("a", "a文"),
        (vec![], std::iter::once(1..4).collect())
    );
    assert_eq!(
        inline_changes("文", ""),
        (std::iter::once(0..3).collect(), vec![])
    );
    assert_eq!(inline_changes("same", "same"), Default::default());
    check_indexes(&doc);
}

#[test]
fn work_is_bounded_for_long_and_fragmented_changes() {
    let long = "文".repeat(1025);
    assert_eq!(inline_changes(&long, "a"), Default::default());
    let a = "a".repeat(512);
    let b = "b".repeat(512);
    assert_eq!(
        inline_changes(&a, &b),
        (
            std::iter::once(0..512).collect(),
            std::iter::once(0..512).collect()
        )
    );
    assert_eq!(
        inline_changes(&"ab".repeat(20), &"ac".repeat(20)),
        Default::default()
    );
}

#[test]
fn large_diff_decodes_only_requested_rows() {
    let doc = parse(&format!(
        "@@ -0,0 +1,100000 @@\n{}",
        "+行\n".repeat(100_000)
    ));
    assert_eq!(doc.len(), 100_001);
    assert_eq!(doc.additions(), 100_000);
    assert!(doc.issues().is_empty());
    assert_eq!(doc.line(100_000).unwrap().new_lineno, Some(100_000));
    assert!(doc.split.get().is_none());
    assert_eq!(doc.split_len(), 100_001);
    assert_eq!(doc.split_line(100_000).unwrap().right.unwrap().text, "行");
}

#[test]
fn selected_hunks_recount_against_source_and_preserve_bytes() {
    let header = b"--- a/file\n+++ b/file\n";
    let doc = DiffDocument::parse(
        [
            header.as_slice(),
            b"@@ -1 +1,3 @@\n-x\n+y\n+z\n+extra\n",
            b"@@ -10 +12,2 @@\n-a\xff\r\n+b\xfe\r\n+c\r\n",
        ]
        .concat(),
    );
    let builder = PatchBuilder::new(&doc);
    // Ignore the first hunk and the last insertion. The second hunk must
    // still target line 10 of the source and retain the original bytes.
    let forward = builder.build([8, 9, 9], PatchDirection::Forward).unwrap();
    assert_eq!(
        forward,
        [
            header.as_slice(),
            b"@@ -10,1 +10,1 @@\n-a\xff\r\n+b\xfe\r\n"
        ]
        .concat()
    );
    let both = builder
        .build([3, 4, 5, 8, 9], PatchDirection::Forward)
        .unwrap();
    assert_eq!(
        both,
        [
            header.as_slice(),
            b"@@ -1,1 +1,2 @@\n-x\n+y\n+z\n",
            b"@@ -10,1 +11,1 @@\n-a\xff\r\n+b\xfe\r\n",
        ]
        .concat()
    );
    let undo = builder.build(8..11, PatchDirection::Reverse).unwrap();
    assert_eq!(
        undo,
        [
            header.as_slice(),
            b"@@ -12,2 +12,1 @@\n+a\xff\r\n-b\xfe\r\n-c\r\n"
        ]
        .concat()
    );
}

#[test]
fn zero_length_ranges_keep_insertion_anchor_and_quoted_paths() {
    let doc = parse(
        "--- \"a/\\344\\270\\255\"\n+++ \"b/\\344\\270\\255\"\n@@ -0,0 +1,2 @@\n+first\n+second\n",
    );
    let patch = PatchBuilder::new(&doc)
        .build([4], PatchDirection::Forward)
        .unwrap();
    assert_eq!(
        patch,
        b"--- \"a/\\344\\270\\255\"\n+++ \"b/\\344\\270\\255\"\n@@ -0,0 +1,1 @@\n+second\n"
    );
    let undo = PatchBuilder::new(&doc)
        .build(0..doc.len(), PatchDirection::Reverse)
        .unwrap();
    assert!(undo.ends_with(b"@@ -1,2 +0,0 @@\n-first\n-second\n"));
}

#[test]
fn invalid_or_ambiguous_selections_are_rejected() {
    let doc =
        parse("--- a/path\n+++ b/path\n@@ -1 +1 @@\n-last\n\\ No newline at end of file\n+tail\n");
    let builder = PatchBuilder::new(&doc);
    assert_eq!(
        builder.build([0, 1, 2, 4], PatchDirection::Forward),
        Err(PatchError::NoChanges)
    );
    assert_eq!(
        builder.build([5], PatchDirection::Forward),
        Err(PatchError::NoNewlineBoundary)
    );
    assert_eq!(
        builder.build([6], PatchDirection::Forward),
        Err(PatchError::OutOfBounds)
    );
    assert!(builder.build([3, 5], PatchDirection::Forward).is_ok());
    for bad in [
        "--- /dev/null\n+++ b/b\n@@ -0,0 +1 @@\n+x\n",
        "--- a/a\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n",
        "--- a/a\n+++ b/b\n@@ -1 +1 @@\n-x\n+y\n",
        "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y",
        "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n",
        "--- a/a\n+++ b/a\n@@ -1 +2 @@\n-x\n+y\n",
        "--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-a\n+b\n",
        "index a..b 160000\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n",
        "old mode 100644\nnew mode 100755\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n",
    ] {
        let doc = parse(bad);
        let result = PatchBuilder::new(&doc).build(0..doc.len(), PatchDirection::Forward);
        assert!(result.is_err(), "{bad}");
    }
}

#[test]
fn bom_view_hides_only_the_initial_bom_and_keeps_independent_highlights() {
    let raw = "--- a/file\n+++ b/file\n@@ -1,2 +1,2 @@\n-\u{feff}A\n+\u{feff}B\n \u{feff}inner\n";
    let doc = parse(raw);
    let encoding = DiffEncoding::Utf8Bom;
    assert_eq!(doc.line(3).unwrap().text, "\u{feff}A");
    assert_eq!(doc.highlights(3), vec![3..4]);
    let pair = doc.split_line_encoded(3, encoding).unwrap();
    assert_eq!(pair.left.unwrap().text, "A");
    assert_eq!(pair.right.unwrap().text, "B");
    assert_eq!(doc.line_encoded(5, encoding).unwrap().text, "\u{feff}inner");
    assert_eq!(doc.highlights_encoded(3, encoding), vec![0..1]);
    assert_eq!(doc.highlights(4), vec![3..4]);
    assert_eq!(doc.raw(), raw.as_bytes());
}

#[test]
fn gbk_and_four_byte_gb18030_decode_only_the_file_text() {
    let raw = [
        "--- a/中文\n+++ b/中文\n".as_bytes(),
        b"@@ -1 +1 @@ \xb2\xe2\xca\xd4\n-\xd6\xd0\xce\xc4\x950\xd82\r\n+\xd6\xd0\xce\xe7\x950\xd82\r\n",
    ].concat();
    let doc = DiffDocument::parse(raw.clone());
    let encoding = DiffEncoding::Gb18030;
    assert_eq!(doc.line_encoded(0, encoding).unwrap().text, "--- a/中文");
    assert_eq!(
        doc.line_encoded(2, encoding).unwrap().text,
        "@@ -1 +1 @@ 测试"
    );
    let pair = doc.split_line_encoded(3, encoding).unwrap();
    assert_eq!(pair.left.unwrap().text, "中文🦀");
    assert_eq!(pair.right.unwrap().text, "中午🦀");
    assert_eq!(doc.highlights_encoded(3, encoding), vec![3..6]);
    assert_eq!(doc.highlights_encoded(4, encoding), vec![3..6]);
    assert!(doc.line(3).unwrap().text.contains('\u{fffd}'));
    assert_ne!(doc.highlights(3), doc.highlights_encoded(3, encoding));
    let patch = PatchBuilder::new(&doc)
        .build([3, 4], PatchDirection::Forward)
        .unwrap();
    assert!(patch.ends_with(&raw[raw.iter().position(|&b| b == b'\xd6').unwrap()..]));
    assert_eq!(doc.raw(), raw);
}
