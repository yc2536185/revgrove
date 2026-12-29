use super::{
    Anchor, Arc, ContextAction, DiffDocument, DiffOptions, HIDDEN, Instant, MAX_PATCH_ROWS, Plan,
    PreparedView, Scope, Side, Tab, TextPoint,
};

const SEPARATE: &str = "@@ -2 +2 @@\n-b\n+B\n@@ -6 +6 @@\n-f\n+F\n";
const MERGED: &str = "@@ -1,7 +1,7 @@\n a\n-b\n+B\n c\n d\n e\n-f\n+F\n g\n";

fn parse(text: &str) -> DiffDocument {
    let doc = DiffDocument::parse(text.as_bytes().to_vec());
    assert!(doc.issues().is_empty());
    doc
}

fn layout(tab: &mut Tab, text: &str) -> Option<&'static str> {
    let doc = Arc::new(parse(text));
    tab.install_local_patch(doc.clone(), false, Instant::now());
    tab.diff.ready = Some(Arc::new(
        PreparedView::build(&doc, tab.plan(false), None, || false).unwrap(),
    ));
    tab.restore_context(Instant::now())
}

// Model select_file's request change and teardown without launching Git.
fn request(tab: &mut Tab, action: ContextAction) {
    let next = action.apply(tab.options, tab.diff.before_full);
    tab.reload_context(next, |t| {
        t.requests[Scope::File as usize].next();
        t.clear_patch();
        t.file = Some(0);
    });
}

#[test]
fn original_reading_is_an_explicit_preset_and_only_reset_restores_the_raw_baseline() {
    let baseline = DiffOptions::default();
    assert_eq!(
        baseline,
        DiffOptions {
            unified: 3,
            ignore_whitespace: false,
            ignore_cr_at_eol: false
        }
    );
    let mut t = Tab::default();
    request(&mut t, ContextAction::Whitespace);
    request(&mut t, ContextAction::Original);
    assert_eq!(
        t.options,
        DiffOptions {
            unified: 4,
            ignore_whitespace: false,
            ignore_cr_at_eol: true
        }
    );
    request(&mut t, ContextAction::Less);
    assert_eq!(t.options.unified, 3);
    assert_ne!(t.options, baseline);
    request(&mut t, ContextAction::More);
    request(&mut t, ContextAction::More);
    request(&mut t, ContextAction::Full);
    assert!(t.full_context());
    assert_eq!(t.diff.before_full, Some(5));
    for action in [ContextAction::More, ContextAction::Less] {
        assert_eq!(action.apply(t.options, t.diff.before_full), t.options);
    }
    request(&mut t, ContextAction::Full);
    assert_eq!(t.options.unified, 5);
    assert!(t.options.ignore_cr_at_eol);
    request(&mut t, ContextAction::Reset);
    assert_eq!(t.options, baseline);
    assert_eq!(t.diff.before_full, None);
    for (unified, action) in [
        (0, ContextAction::Less),
        (MAX_PATCH_ROWS - 1, ContextAction::More),
    ] {
        let opts = DiffOptions {
            unified,
            ..baseline
        };
        assert_eq!(action.apply(opts, None), opts);
    }
}

#[test]
fn merging_hunks_keeps_each_side_and_the_actual_edit_line() {
    let old = parse(SEPARATE);
    let new = parse(MERGED);
    for unified in [true, false] {
        let plan = Plan {
            unified,
            wrap: Some(4),
            ..Default::default()
        };
        let view = PreparedView::build(&new, plan, None, || false).unwrap();
        for (row, side, expected) in [(3, Side::Left, 7), (4, Side::Left, 7), (5, Side::Right, 8)] {
            let anchor = Anchor::capture(&old, row, None).unwrap();
            assert_eq!((anchor.side, anchor.number), (side, 6));
            assert_eq!(anchor.resolve(&new, &view).unwrap().0.index, expected);
        }
    }
    for (raw, side) in [
        ("@@ -8,0 +9,2 @@\n+start\n+last\n", Side::Right),
        ("@@ -9,2 +8,0 @@\n-start\n-last\n", Side::Left),
    ] {
        let doc = parse(raw);
        let anchor = Anchor::capture(&doc, 2, None).unwrap();
        let view = PreparedView::build(&doc, Plan::default(), None, || false).unwrap();
        assert_eq!((anchor.side, anchor.number), (side, 10));
        assert_eq!(anchor.resolve(&doc, &view).unwrap().0.index, 2);
    }
}

#[test]
fn disappearing_edits_never_land_on_context_or_the_opposite_side() {
    let anchor = Anchor::capture(&parse(SEPARATE), 4, None).unwrap();
    for raw in [
        "",
        "@@ -5,0 +6 @@\n+other\n",
        "@@ -5,3 +5,3 @@\n e\n f\n-g\n+G\n",
    ] {
        let doc = DiffDocument::parse_for_display(raw.as_bytes().to_vec());
        let view = PreparedView::build(&doc, Plan::default(), None, || false).unwrap();
        assert!(anchor.resolve(&doc, &view).is_none());
    }
    let mut t = Tab::default();
    assert_eq!(layout(&mut t, SEPARATE), None);
    request(&mut t, ContextAction::Whitespace);
    assert_eq!(layout(&mut t, ""), Some(HIDDEN));
    assert!(t.diff.cursor.is_none() && t.selection().is_none());
    request(&mut t, ContextAction::Reset);
    assert_eq!(layout(&mut t, MERGED), None);
    assert_eq!(t.diff.cursor.unwrap().index, 2);
    assert_eq!(t.selection(), None);
}

#[test]
fn filtered_hits_are_resolved_by_source_byte_in_the_new_index() {
    let doc = parse("@@ -1 +1 @@\n-hit\n+hit hidden\n@@ -9 +9 @@\n-old\n+hit hit\n");
    let plan = Plan {
        query: "hit".into(),
        filter: true,
        ..Default::default()
    };
    let before = PreparedView::build(&doc, plan.clone(), None, || false).unwrap();
    let hit = before.results.as_ref().unwrap().get(&doc, 3).unwrap();
    let anchor = Anchor::capture(&doc, hit.index, Some(&hit)).unwrap();
    let after = parse("@@ -9 +9 @@\n-old\n+hit hit\n");
    let view = PreparedView::build(&after, plan, None, || false).unwrap();
    let (point, hit) = anchor.resolve(&after, &view).unwrap();
    assert_eq!(point, TextPoint { index: 2, byte: 4 });
    assert_eq!(hit.unwrap().ordinal, 1);
}

#[test]
fn rapid_switches_keep_one_owner_until_a_different_file_or_tab() {
    let mut t = Tab {
        id: 11,
        ..Default::default()
    };
    assert_eq!(layout(&mut t, SEPARATE), None);
    t.set_row_selection(1, Side::Left, false);
    assert_eq!(t.selection(), Some((1, 1)));
    let owner = t.context_owner();
    let anchor = t.context_anchor().unwrap();
    let mut previous = owner;
    for action in [
        ContextAction::Lines(5),
        ContextAction::Full,
        ContextAction::Cr,
        ContextAction::Whitespace,
        ContextAction::Full,
    ] {
        request(&mut t, action);
        assert_ne!(previous, t.key(Scope::File));
        previous = t.key(Scope::File);
        assert_eq!(t.context_owner(), owner);
        assert_eq!(t.context_anchor(), Some(anchor));
        assert!(t.changing_context() && t.diff.selection_invalidated);
        assert!(t.line.is_none() && t.anchor.is_none() && t.clipboard_text().is_none());
    }
    assert_eq!(
        t.options,
        DiffOptions {
            unified: 5,
            ignore_whitespace: true,
            ignore_cr_at_eol: true
        }
    );
    assert_eq!(layout(&mut t, MERGED), None);
    assert_eq!(t.diff.cursor.unwrap().index, 2);
    assert!(!t.changing_context());
    assert!(t.diff.selection_invalidated);
    t.set_row_selection(2, Side::Left, false);
    assert_eq!(t.selection(), None);
    request(&mut t, ContextAction::Reset);
    assert_eq!(t.options, DiffOptions::default());
    assert_eq!(layout(&mut t, SEPARATE), None);
    assert_eq!(t.selection(), None);
    let other = Tab {
        id: 12,
        ..Default::default()
    };
    assert_ne!(t.context_owner(), other.context_owner());
    request(&mut t, ContextAction::Cr);
    t.requests[Scope::File as usize].next();
    assert_ne!(t.context_owner(), owner);
    assert_eq!(layout(&mut t, SEPARATE), None);
    assert!(t.diff.cursor.is_none() && !t.changing_context());
}
