use super::*;
use revgrove_diff::{DiffEncoding, SearchIndex};

struct Reader {
    doc: DiffDocument,
    metrics: TextMetrics,
    rows: ViewRows,
    selected: TextSelection,
    goal: Option<usize>,
}

fn reader(raw: &str, side: Side, index: usize, byte: usize) -> Reader {
    let doc = DiffDocument::parse(raw.as_bytes().to_vec());
    assert!(doc.issues().is_empty());
    let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, side == Side::Unified, Some(3), None, || {
        false
    })
    .unwrap();
    let anchor = TextPoint { index, byte };
    let selected = TextSelection {
        side,
        anchor,
        head: anchor,
    };
    Reader {
        doc,
        metrics,
        rows,
        selected,
        goal: None,
    }
}

impl Reader {
    fn press(&mut self, key: Motion) -> Option<String> {
        (self.selected, self.goal) = key
            .apply(
                &self.doc,
                &self.metrics,
                &self.rows,
                self.selected,
                self.goal,
            )
            .unwrap();
        self.metrics
            .selected_text(&self.doc, self.selected, |index| {
                self.rows
                    .locate(&self.doc, TextPoint { index, byte: 0 })
                    .is_some()
            })
    }
}

#[test]
fn selection_keys_do_not_replace_plain_navigation_or_classic_git_commands() {
    use Motion::*;
    for (name, ctrl, shift, expected) in [
        ("a", true, false, Some(All)),
        ("a", true, true, None),
        ("left", false, false, None),
        ("right", false, true, Some(Right)),
        ("down", true, true, None),
        ("up", true, true, None),
        ("down", false, true, Some(Down)),
        ("up", false, true, Some(Up)),
        ("left", true, true, Some(WordLeft)),
        ("right", true, true, Some(WordRight)),
        ("home", true, false, None),
        ("home", true, true, Some(First)),
        ("end", true, true, Some(Last)),
        ("end", false, true, Some(End)),
    ] {
        assert_eq!(Motion::shortcut(name, ctrl, shift), expected);
    }
}

#[test]
fn reverse_and_repeated_horizontal_selection_keeps_graphemes_and_tabs_whole() {
    use Motion::*;
    let mut t = reader("@@ -0,0 +1 @@\n+甲e\u{301}👩‍💻\t🇨🇳Z\n", Side::Right, 1, 3);
    let expected = ["e\u{301}", "e\u{301}👩‍💻", "e\u{301}👩‍💻\t", "e\u{301}👩‍💻\t🇨🇳"];
    for selected in expected {
        assert_eq!(t.press(Right).as_deref(), Some(selected));
    }
    for selected in expected[..3].iter().rev() {
        assert_eq!(t.press(Left).as_deref(), Some(*selected));
    }
    assert_eq!(t.press(Left), None);
    assert_eq!(t.press(Left).as_deref(), Some("甲"));
    assert_eq!(t.press(Left).as_deref(), Some("甲"));
    assert_eq!(t.press(End).as_deref(), Some("e\u{301}👩‍💻\t🇨🇳Z"));
    assert_eq!(t.press(Home).as_deref(), Some("甲"));
    let mut mid = reader("@@ -0,0 +1 @@\n+e\u{301}f\n", Side::Unified, 1, 1);
    assert_eq!(mid.press(Right).as_deref(), Some("e\u{301}"));
}

#[test]
fn a_long_gb18030_row_uses_decoded_positions_through_the_last_grapheme() {
    let mut raw = b"@@ -0,0 +1 @@\n+".to_vec();
    raw.extend(b"\xd6\xd0".repeat(20_000));
    raw.extend_from_slice(b"\xce\xc4\n");
    let doc = DiffDocument::parse(raw);
    let metrics = TextMetrics::build(&doc, DiffEncoding::Gb18030, || false).unwrap();
    let rows = ViewRows::build(&doc, &metrics, false, Some(40), None, || false).unwrap();
    let anchor = TextPoint {
        index: 1,
        byte: 60_000,
    };
    let mut t = Reader {
        doc,
        metrics,
        rows,
        selected: TextSelection {
            side: Side::Right,
            anchor,
            head: anchor,
        },
        goal: None,
    };
    assert_eq!(t.press(Motion::Right).as_deref(), Some("文"));
    assert_eq!(t.press(Motion::Right).as_deref(), Some("文"));
    assert_eq!(t.press(Motion::Left), None);
    assert_eq!(t.press(Motion::Left).as_deref(), Some("中"));
}

#[test]
fn arrows_cross_only_real_boundaries_on_the_clicked_side() {
    use Motion::*;
    let raw = "@@ -1,2 +1,3 @@\n-old row\n+new row\n+added\n tail\n@@ -7 +8 @@\n-last\n\\ No newline at end of file\n+next\n\\ No newline at end of file\n";
    for (side, index, all) in [
        (Side::Left, 1, "old row\r\ntail\r\nlast"),
        (Side::Right, 2, "new row\r\nadded\r\ntail\r\nnext"),
        (
            Side::Unified,
            1,
            "old row\r\nnew row\r\nadded\r\ntail\r\nlast\r\nnext",
        ),
    ] {
        let mut t = reader(raw, side, index, 4);
        assert_eq!(t.press(WordRight).as_deref(), Some("row"));
        assert_eq!(t.press(Right).as_deref(), Some("row\r\n"));
        assert_eq!(t.press(Left).as_deref(), Some("row"));
        assert_eq!(t.press(WordLeft), None);
        assert_eq!(t.press(First).as_deref(), Some(&all[..4]));
        assert_eq!(t.press(Last).as_deref(), Some(&all[4..]));
        assert_eq!(t.press(All).as_deref(), Some(all));
        assert_eq!(t.press(Right).as_deref(), Some(all));
    }
}

#[test]
fn vertical_selection_recovers_the_display_column_after_short_and_empty_lines() {
    use Motion::*;
    let mut t = reader(
        "@@ -1,5 +1,5 @@\n a\t中F\n x\n \n 1234567\n 👩‍💻abcd!\n",
        Side::Left,
        1,
        5,
    );
    for (key, index, byte) in [
        (Down, 2, 1),
        (Down, 3, 0),
        (Down, 4, 6),
        (Down, 5, "👩‍💻abcd".len()),
        (Up, 4, 6),
        (Up, 3, 0),
        (Up, 2, 1),
        (Up, 1, 5),
    ] {
        t.press(key);
        assert_eq!(t.selected.head, TextPoint { index, byte });
        assert_eq!(t.goal, Some(6));
    }
    t.press(Left);
    assert_eq!(t.goal, None);
    t.press(Down);
    assert_eq!(t.goal, Some(4));
}

#[test]
fn filtered_selection_excludes_hidden_source_and_rejects_stale_coordinates() {
    let mut t = reader(
        "@@ -1,3 +1,3 @@\n hitA\n hidden\n hitB\n",
        Side::Right,
        1,
        3,
    );
    let hits = SearchIndex::build(
        &t.doc,
        DiffEncoding::Utf8,
        "hit",
        Default::default(),
        || false,
    )
    .unwrap();
    t.rows = ViewRows::build(&t.doc, &t.metrics, false, Some(2), Some(&hits), || false).unwrap();
    assert_eq!(t.press(Motion::Down).as_deref(), Some("A\r\nhit"));
    assert_eq!(t.press(Motion::All).as_deref(), Some("hitA\r\nhitB"));
    for (side, index, byte) in [
        (Side::Unified, 1, 0),
        (Side::Right, 2, 0),
        (Side::Right, 3, usize::MAX),
    ] {
        let selected = TextSelection {
            side,
            anchor: TextPoint { index, byte },
            ..t.selected
        };
        assert_eq!(
            Motion::All.apply(&t.doc, &t.metrics, &t.rows, selected, None),
            None
        );
    }
}
