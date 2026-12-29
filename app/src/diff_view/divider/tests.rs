use super::{Arc, DiffDocument, Divider, MIN_PANE, Panel, PreparedView, Side, Tab};

fn reader(text: &str, query: &str) -> Tab {
    let doc = Arc::new(DiffDocument::parse(text.as_bytes().to_vec()));
    assert!(doc.issues().is_empty());
    let mut tab = Tab {
        patch: Some(doc.clone()),
        ..Default::default()
    };
    tab.diff.width = 800.;
    tab.diff.advance = 8.;
    tab.diff.measured_size = tab.diff.style.font_size;
    tab.diff.columns = tab.diff.content_columns(400., false, false);
    if !query.is_empty() {
        tab.diff.query = query.into();
        tab.diff.panel = Panel::Find;
    }
    let view = PreparedView::build(&doc, tab.plan(false), None, || false).unwrap();
    tab.diff.ready = Some(Arc::new(view));
    tab
}

#[test]
fn split_limits_are_temporary_and_the_preference_belongs_to_one_tab() {
    let mut t = reader("@@ -1 +1 @@\n-old\n+new\n", "");
    assert!(t.diff.can_resize());
    assert_eq!(t.diff.split_fraction(), 0.5);
    assert_eq!(Divider::bounded(800., -1.) * 800., MIN_PANE);
    assert_eq!(Divider::bounded(800., 2.), 1. - MIN_PANE / 800.);
    t.resize_split(Some(0.75));
    t.diff.width = 480.;
    assert_eq!(t.diff.split_fraction(), 1. - MIN_PANE / 480.);
    t.diff.width = 300.;
    assert!(!t.diff.can_resize());
    assert_eq!(t.diff.split_fraction(), 0.5);
    t.diff.width = 800.;
    t.diff.panel = Panel::Jump;
    assert!(!t.diff.can_resize());
    assert_eq!(t.diff.split_fraction(), 0.75);
    t.diff.panel = Panel::Closed;
    t.diff.wrap = true;
    assert_eq!(t.diff.split_fraction(), 0.5);
    assert!(!t.diff.can_resize());
    let doc = t.patch.clone().unwrap();
    t.diff.ready = Some(Arc::new(
        PreparedView::build(&doc, t.plan(false), None, || false).unwrap(),
    ));
    t.diff.wrap = false;
    assert_eq!(t.diff.split_fraction(), 0.5);
    t.diff.ready = Some(Arc::new(
        PreparedView::build(&doc, t.plan(true), None, || false).unwrap(),
    ));
    assert!(!t.diff.can_resize());
    t.diff.reset();
    assert_eq!(t.diff.split_fraction(), 0.75);
    assert_eq!(
        reader("@@ -1 +1 @@\n-x\n+y\n", "").diff.split_fraction(),
        0.5
    );
    t.resize_split(None);
    assert_eq!(t.diff.split_fraction(), 0.5);
}

#[test]
fn linked_scroll_uses_the_actual_long_side_and_clamps_after_widening() {
    for (old, new, fraction, side) in [
        ("x".repeat(100), "new".into(), 0.25, Side::Left),
        ("old".into(), "y".repeat(100), 0.75, Side::Right),
    ] {
        let mut t = reader(&format!("@@ -1 +1 @@\n-{old}\n+{new}\n"), "");
        t.resize_split(Some(fraction));
        assert_eq!(t.diff.pane_columns(side), 15);
        assert_eq!(t.diff.horizontal_span(), (87. * 8., 15. * 8.));
        t.offset = t.diff.max_offset();
        t.resize_split(Some(1. - fraction));
        assert_eq!(t.diff.pane_columns(side), 65);
        assert_eq!(t.diff.horizontal_span(), (37. * 8., 65. * 8.));
        assert_eq!(t.offset, 37. * 8.);
        t.diff.style.endings = true;
        assert_eq!(t.diff.pane_columns(side), 61);
        assert_eq!(t.diff.pane_columns(Side::Unified), 79);
    }
}

#[test]
fn a_drag_in_one_long_pane_yields_to_wheel_wrap_and_tab_changes() {
    for (left, right, split) in [
        ("x".repeat(4000), "short".into(), 0.25),
        ("short".into(), "x".repeat(4000), 0.75),
    ] {
        let mut t = reader(&format!("@@ -1 +1 @@\n-{left}\n+{right}\n"), "");
        t.resize_split(Some(split));
        // Twenty pixels into the minimum 28 px thumb.
        t.press_thumb(100., 800., 120., None);
        assert!(t.diff.slider.is_some() && !t.diff.can_resize());
        assert_eq!(t.offset, 0.);
        t.scroll_columns(16.);
        assert_eq!(t.offset, 16.);
        assert!(t.diff.slider.is_none() && t.diff.can_resize());
        t.press_thumb(100., 800., 120., None);
        assert!(t.diff.slider.is_some());
        t.visited += 1;
        t.check_thumb();
        assert!(t.diff.slider.is_none());
        t.diff.wrap = true;
        t.press_thumb(100., 800., 670., None);
        assert!(t.diff.slider.is_none());
        assert_eq!(t.offset, 16.);
    }
}

#[test]
fn find_tracks_the_matching_side_and_keeps_a_visible_hit_during_resize() {
    let text = format!("@@ -1,2 +1,2 @@\n-{0}针\n+{0}针\n {0}针\n", "x".repeat(30));
    let mut t = reader(&text, "针");
    t.show_hit(0);
    assert_eq!(t.offset, 0.);
    t.resize_split(Some(0.25));
    assert!(t.offset > 0.);
    assert_eq!(t.clipboard_text().as_deref(), Some("针"));
    t.offset = 0.;
    t.show_hit(1);
    assert_eq!(t.offset, 0.);
    t.resize_split(Some(0.75));
    assert!(t.offset > 0.);
    t.offset = 0.;
    t.show_hit(2);
    assert!(t.offset > 0.);
    assert_eq!(t.diff.cursor.unwrap().index, 3);
    assert_eq!(t.clipboard_text().as_deref(), Some("针"));
}

#[test]
fn long_line_search_can_reach_the_end_without_forcing_a_manual_scroll_back() {
    let text = format!("@@ -1 +1 @@\n-short\n+{}终点\n", "甲\t乙".repeat(4_000));
    let mut t = reader(&text, "终点");
    t.resize_split(Some(0.75));
    t.show_hit(0);
    let target = t.horizontal_target(t.diff.cursor.unwrap()).unwrap();
    assert!(target.0 > 10_000);
    assert_eq!(target.1, 15);
    assert!(t.visible_column(target));
    assert_eq!(t.clipboard_text().as_deref(), Some("终点"));
    t.offset = 0.;
    t.resize_split(Some(0.25));
    assert_eq!(t.offset, 0.);
    t.show_hit(0);
    let wider = t.horizontal_target(t.diff.cursor.unwrap()).unwrap();
    assert_eq!(wider, (target.0, 65));
    assert!(t.visible_column(wider));
}

#[test]
fn dragging_and_reset_do_not_reproject_the_document_or_reassign_write_anchors() {
    let mut t = reader("@@ -1,2 +1,3 @@\n-旧\t行\n+新\t行\n+额外\n 尾\n", "");
    let prepared = t.diff.ready.clone().unwrap();
    t.set_row_selection(1, Side::Left, false);
    t.resize_split(Some(0.25));
    assert_eq!(t.selection(), Some((1, 1)));
    assert_eq!(t.clipboard_text().as_deref(), Some("旧\t行"));
    for (side, first, expected) in [
        (Side::Left, 1, "旧\t行\r\n尾"),
        (Side::Right, 2, "新\t行\r\n额外\r\n尾"),
    ] {
        t.set_readonly_text(t.full_lines(side, first, 4).unwrap());
        for fraction in [Some(0.75), Some(0.25), None] {
            t.resize_split(fraction);
            assert_eq!(t.selection(), None);
            assert_eq!(t.clipboard_text().as_deref(), Some(expected));
            assert_eq!(t.plan(false), prepared.plan);
            assert!(Arc::ptr_eq(t.diff.ready.as_ref().unwrap(), &prepared));
        }
    }
}
