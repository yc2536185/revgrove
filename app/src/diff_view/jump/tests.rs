use super::{
    Arc, DiffDocument, Feedback, Flash, Owner, Panel, PreparedView, Scope, Side, Tab, Target,
    TextPoint, TextSelection,
};
use std::rc::Rc;

// Raw rows 0..3 metadata, 4 hunk, 5..10 context, 11 deletion, 12 addition.
fn prepared(unified: bool, wrapped: bool) -> Tab {
    let doc = DiffDocument::parse(
        b"diff --git a/f b/f\nindex abc..def 100644\n--- a/f\n+++ b/f\n@@ -1,7 +1,7 @@\n first\n second\n third\n fourth\n fifth\n sixth\n-old value\n+new value\n".to_vec(),
    );
    assert!(doc.issues().is_empty());
    let mut t = Tab {
        id: 19,
        patch: Some(Arc::new(doc)),
        ..Default::default()
    };
    t.diff.columns = 5;
    t.diff.wrap = wrapped;
    t.offset = 23.;
    rebuild(&mut t, unified);
    t
}

fn rebuild(tab: &mut Tab, unified: bool) {
    let plan = tab.plan(unified);
    let view = PreparedView::build(
        tab.patch.as_ref().unwrap(),
        plan.clone(),
        tab.diff.ready.clone(),
        || false,
    )
    .unwrap();
    tab.diff.ready = Some(Arc::new(view));
    tab.diff.requested = Some(plan);
}

fn feedback(t: &Tab) -> Feedback {
    t.diff.jump.as_ref().unwrap().feedback
}

#[test]
fn bare_numbers_remember_the_matched_side_on_shifted_context_lines() {
    // +20 is outside both new-side hunks. Old 20 and new 25 share the same
    // physical row, while bare 3 exists on both sides at different indexes.
    let raw = "@@ -1,3 +1,8 @@\n+a\n+b\n+c\n+d\n+e\n one\n two\n three\n@@ -20,3 +25,3 @@\n before\n-old\n+new\n after\n";
    for tail in [
        String::new(),
        format!("@@ -50,140 +55,140 @@\n{}", " same\n".repeat(140)),
        format!(
            "diff --git a/g b/g\n@@ -1,140 +1,140 @@\n{}",
            " same\n".repeat(140)
        ),
    ] {
        let doc = DiffDocument::parse(format!("{raw}{tail}").into_bytes());
        assert!(doc.issues().is_empty());
        let parse = |input| Target::parse(input, &doc);
        let left = parse("L:20").unwrap();
        let right = parse("+25").unwrap();
        assert_eq!(left.index, right.index);
        assert!(left.paints(right.index, Side::Left) && !left.paints(right.index, Side::Right));
        assert_eq!(parse("25"), Some(right));
        assert_eq!(parse("3"), parse("R:3"));
        assert_ne!(parse("3"), parse("-3"));
        if tail.starts_with("diff ") {
            // New-side precedence spans files even if the earlier file has
            // a left-side hit. Explicit left keeps the first matching hunk.
            assert_eq!(parse("20"), parse("+20"));
            assert_ne!(parse("20"), Some(left));
        } else {
            assert!(parse("+20").is_none());
            assert_eq!(parse("20"), Some(left));
        }
        let patch = parse("#11").unwrap();
        assert!(patch.paints(left.index, Side::Left) && patch.paints(right.index, Side::Right));
    }
}

#[test]
fn preview_uses_a_separate_handle_and_never_moves_or_authorizes_the_source_selection() {
    for unified in [true, false] {
        for wrapped in [true, false] {
            let mut t = prepared(unified, wrapped);
            let original = t.diff_scroll.clone();
            original.scroll_to_item_strict(1, gpui::ScrollStrategy::Top);
            t.set_row_selection(11, Side::Left, false);
            let selection = t.selection();
            assert_eq!(selection, Some((11, 11)));
            let before = t.diff.cursor;
            let key = t.key(Scope::File);
            assert!(t.new_jump());
            let target = t.preview_location("+7".into(), false).unwrap();
            assert_eq!(
                target,
                Target {
                    index: 12,
                    side: Side::Right
                }
            );
            let point = TextPoint { index: 12, byte: 0 };
            let expected = t
                .diff
                .ready
                .as_ref()
                .unwrap()
                .rows
                .locate(t.patch.as_ref().unwrap(), point)
                .unwrap();
            let shown = t.displayed_scroll();
            assert!(!Rc::ptr_eq(&original.0, &shown.0));
            assert_eq!(
                shown.0.borrow().deferred_scroll_to_item.unwrap().item_index,
                expected
            );
            assert_eq!(t.selection(), selection);
            assert_eq!(t.diff.cursor, before);
            assert_eq!(t.offset, 23.);
            t.dismiss_jump();
            assert!(Rc::ptr_eq(&original.0, &t.displayed_scroll().0));
            assert_eq!(
                original
                    .0
                    .borrow()
                    .deferred_scroll_to_item
                    .unwrap()
                    .item_index,
                1
            );
            assert_eq!(t.selection(), selection);
            assert_eq!(t.diff.cursor, before);
            assert_eq!(t.key(Scope::File), key);

            t.clear_reading_selection();
            t.new_jump();
            assert!(t.preview_location("-7".into(), false).is_some());
            assert!(t.selection().is_none());
            let accepted = t.accept_location("-7").unwrap();
            assert_eq!(
                accepted,
                Target {
                    index: 11,
                    side: Side::Left
                }
            );
            assert_eq!(t.diff.cursor.unwrap().index, 11);
            assert!(t.diff.panel == Panel::Closed && t.selection().is_none());
        }
    }
}

#[test]
fn key_repeat_and_character_events_do_not_toggle_jump() {
    let mut event = gpui::KeyDownEvent {
        keystroke: gpui::Keystroke {
            key: "g".into(),
            key_char: None,
            modifiers: gpui::Modifiers {
                control: true,
                ..Default::default()
            },
        },
        is_held: false,
        prefer_character_input: false,
    };
    assert!(super::initial_press(&event));
    event.is_held = true;
    assert!(!super::initial_press(&event));
    event.is_held = false;
    event.prefer_character_input = true;
    assert!(!super::initial_press(&event));
    event.prefer_character_input = false;
    event.keystroke.key_char = Some("字".into());
    assert!(!super::initial_press(&event));
}

#[test]
fn hidden_invalid_and_composing_targets_keep_the_entire_viewport_temporary() {
    use gpui::{ScrollStrategy, point, px};
    for unified in [true, false] {
        let mut tab = prepared(unified, false);
        tab.toggle_context(4);
        rebuild(&mut tab, unified);
        let original = tab.diff_scroll.clone();
        let start = point(px(0.), px(-27.25));
        original.0.borrow().base_handle.set_offset(start);
        original.scroll_to_item_strict(1, ScrollStrategy::Top);
        assert!(tab.new_jump());
        assert!(!Rc::ptr_eq(&original.0, &tab.displayed_scroll().0));
        for (query, composing, hint) in [
            ("", false, Feedback::Empty),
            ("#1", false, Feedback::Header),
            ("+3", false, Feedback::Folded),
            ("0", false, Feedback::Invalid),
            ("R:7", true, Feedback::Empty),
        ] {
            assert!(tab.preview_location(query.into(), composing).is_none());
            assert_eq!(feedback(&tab), hint);
            assert!(tab.preview_scroll().is_none());
            let shown = tab.displayed_scroll().clone();
            assert!(!Rc::ptr_eq(&original.0, &shown.0));
            assert_eq!(shown.0.borrow().base_handle.offset(), start);
            assert_eq!(
                shown
                    .0
                    .borrow_mut()
                    .deferred_scroll_to_item
                    .take()
                    .unwrap()
                    .item_index,
                1
            );
            shown
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), px(-78.)));
            tab.scroll_columns(200.);
            assert_eq!(original.0.borrow().base_handle.offset(), start);
            assert_eq!(tab.offset, 23.);
        }
        tab.dismiss_jump();
        assert!(Rc::ptr_eq(&original.0, &tab.displayed_scroll().0));
        assert_eq!(original.0.borrow().base_handle.offset(), start);
        assert_eq!(
            original
                .0
                .borrow()
                .deferred_scroll_to_item
                .unwrap()
                .item_index,
            1
        );
        assert_eq!(tab.diff.folded, [4]);
    }
}

#[test]
fn no_jump_during_a_drag_and_confirmation_clears_a_previous_write_selection() {
    let mut tab = prepared(false, false);
    tab.set_row_selection(11, Side::Left, false);
    tab.press_thumb(0., 300., 100., None);
    assert!(tab.diff.slider.is_some());
    assert!(!tab.new_jump());
    tab.diff.slider = None;
    tab.diff.map_drag = true;
    assert!(!tab.new_jump());
    tab.diff.map_drag = false;
    tab.diff.dragging = Some(super::Drag::Text);
    assert!(!tab.new_jump());
    assert!(tab.selection().is_none());
    tab.diff.dragging = None;
    assert!(tab.new_jump());
    tab.preview_location("+7".into(), false).unwrap();
    assert_eq!(tab.selection(), Some((11, 11)));
    tab.accept_location("+7").unwrap();
    assert!(tab.selection().is_none());
    assert!(tab.partial_choices().lines.is_none() && tab.partial_choices().hunk.is_none());
}

#[test]
fn concealed_targets_keep_folds_headers_search_and_copy_state_until_confirmation() {
    let mut t = prepared(false, false);
    t.toggle_context(4);
    rebuild(&mut t, false);
    assert_eq!(t.diff.folded, [4]);
    let text = TextSelection {
        side: Side::Left,
        anchor: TextPoint { index: 5, byte: 0 },
        head: TextPoint { index: 11, byte: 3 },
    };
    t.diff.selection = Some(text);
    let copy = t.clipboard_text();
    assert!(t.new_jump());
    assert!(t.preview_location("+3".into(), false).is_none());
    assert_eq!(feedback(&t), Feedback::Folded);
    assert_eq!(t.diff.jump.as_ref().unwrap().excerpt, "third");
    assert!(t.preview_location("#1".into(), false).is_none());
    assert_eq!(feedback(&t), Feedback::Header);
    assert!(!t.diff.show_header);
    t.dismiss_jump();
    assert_eq!(t.diff.folded, [4]);
    assert_eq!(t.diff.selection, Some(text));
    assert_eq!(t.clipboard_text(), copy);
    assert!(t.selection().is_none());

    t.diff.panel = Panel::Find;
    t.diff.query = "value".into();
    t.diff.filter = true;
    rebuild(&mut t, false);
    let original = t.plan(false);
    t.new_jump();
    assert_eq!(t.plan(false), original);
    assert!(t.preview_location("-4".into(), false).is_none());
    assert_eq!(feedback(&t), Feedback::Filtered);
    assert!(!Rc::ptr_eq(&t.diff_scroll.0, &t.displayed_scroll().0));
    t.dismiss_jump();
    assert!(t.diff.panel == Panel::Find);
    assert_eq!(t.plan(false), original);
    t.new_jump();
    t.accept_location("-4").unwrap();
    assert!(t.diff.folded.is_empty());
    rebuild(&mut t, false);
    assert_eq!(t.diff.cursor.unwrap().index, 8);
    assert!(!t.diff.filtered());
    assert!(t.selection().is_none());
    t.new_jump();
    t.accept_location("#1").unwrap();
    assert!(t.diff.show_header);
    assert_eq!(t.diff.cursor.unwrap().index, 0);
}

#[test]
fn only_the_first_visible_paint_starts_the_shared_highlight_interval() {
    use gpui::{px, size};
    let ticket = super::HighlightTicket::default();
    assert!(!super::start_highlight(&ticket, size(px(18.), px(0.))));
    assert!(!super::start_highlight(&ticket, size(px(0.), px(20.))));
    assert!(!ticket.get());
    let other_cell = ticket.clone();
    assert!(super::start_highlight(&ticket, size(px(18.), px(20.))));
    assert!(!super::start_highlight(&other_cell, size(px(18.), px(20.))));
    assert!(!super::start_highlight(&ticket, size(px(18.), px(20.))));
}

#[test]
fn expiry_of_the_previous_paint_cannot_clear_a_new_target() {
    let mut t = prepared(false, false);
    t.flash_location(Target {
        index: 11,
        side: Side::Left,
    });
    let old = t.diff.flash.as_ref().unwrap().ticket.clone();
    t.flash_location(Target {
        index: 12,
        side: Side::Right,
    });
    let current = t.diff.flash.as_ref().unwrap().ticket.clone();
    assert!(!t.finish_highlight(&old));
    assert!(t.jump_flash(12, Side::Right));
    assert!(t.finish_highlight(&current));
    assert!(!t.jump_flash(12, Side::Right));
    assert!(!t.finish_highlight(&current));
}

#[test]
fn rapid_edits_composition_and_invalid_locations_cannot_leave_a_ghost_target() {
    let mut t = prepared(false, false);
    t.new_jump();
    let old = t.preview_location("L:7".into(), false).unwrap();
    assert!(old.paints(11, Side::Left) && old.paints(11, Side::Unified));
    assert!(!old.paints(11, Side::Right));
    let new = t.preview_location("R:7".into(), false).unwrap();
    assert!(new.paints(12, Side::Right) && !new.paints(11, Side::Left));
    t.diff.flash = Some(Flash {
        owner: Owner::read(&t).unwrap(),
        target: new,
        ticket: Default::default(),
    });
    assert!(t.jump_flash(12, Side::Right));
    assert!(t.preview_location("R:7".into(), true).is_none());
    assert!(t.preview_scroll().is_none() && t.diff.flash.is_none());
    assert_eq!(feedback(&t), Feedback::Empty);
    assert_eq!(t.preview_location("R:7".into(), false), Some(new));
    for invalid in ["0", "#0", "+8", "4294967296", "x", "-9"] {
        assert!(t.preview_location(invalid.into(), false).is_none());
        assert!(t.preview_scroll().is_none());
        assert_eq!(feedback(&t), Feedback::Invalid);
        assert!(t.accept_location(invalid).is_none());
        assert!(t.diff.panel == Panel::Jump);
    }
    assert!(t.preview_location("".into(), false).is_none());
    assert_eq!(feedback(&t), Feedback::Empty);
    let on_left = t.preview_location("-1".into(), false).unwrap();
    assert!(on_left.paints(5, Side::Left) && !on_left.paints(5, Side::Right));
    let on_right = t.preview_location("1".into(), false).unwrap();
    assert!(on_right.paints(5, Side::Right) && !on_right.paints(5, Side::Left));
    let patch = t.preview_location("#6".into(), false).unwrap();
    assert!(patch.paints(5, Side::Left) && patch.paints(5, Side::Right));
}

#[test]
fn layout_retries_only_the_latest_query_and_a_new_visit_or_file_cancels_it() {
    for replaced in 0..3 {
        let mut t = prepared(false, false);
        t.diff.ready = None;
        t.new_jump();
        t.preview_location("+1".into(), false);
        t.preview_location("+7".into(), false);
        assert_eq!(feedback(&t), Feedback::Waiting);
        assert!(!Rc::ptr_eq(&t.diff_scroll.0, &t.displayed_scroll().0));
        rebuild(&mut t, false);
        assert_eq!(t.preview_location("+7".into(), false).unwrap().index, 12);
        match replaced {
            0 => t.visited += 1,
            1 => t.requests[Scope::File as usize].next(),
            _ => {
                t.patch = Some(Arc::new(DiffDocument::parse(
                    t.patch.as_ref().unwrap().raw().to_vec(),
                )))
            }
        }
        assert!(t.preview_scroll().is_none());
        assert!(t.accept_location("+7").is_none());
        assert!(t.discard_obsolete_jump());
        assert!(t.diff.panel == Panel::Closed && t.diff.jump.is_none());
    }
}
