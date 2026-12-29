use super::{Arc, Change, DiffDocument, DiffTarget, Direction, Scope, Tab};
use gpui::{KeyDownEvent, Keystroke, Modifiers};

fn tab(target: DiffTarget) -> Tab {
    let mut tab = Tab {
        id: 8,
        selected: Some(0),
        files: ["c", "a", "b"]
            .map(|path| Change {
                path: path.into(),
                old_path: None,
                index: 'M',
                worktree: 'M',
            })
            .into(),
        file: Some(2),
        staged: target == DiffTarget::Staged,
        show_local: matches!(target, DiffTarget::Staged | DiffTarget::Worktree),
        target: Some(target),
        ..Default::default()
    };
    tab.status = Some(tab.files.clone().into());
    tab.change_list.reset(&tab.files);
    tab.change_list.focus_file(2);
    tab
}

#[test]
fn one_commit_comparison_and_both_local_sides_use_the_same_preview_order() {
    for target in [
        DiffTarget::Commit("right".into()),
        DiffTarget::Range("left".into(), "right".into()),
        DiffTarget::Worktree,
        DiffTarget::Staged,
    ] {
        let mut t = tab(target);
        let shown = t.browse_files().unwrap();
        let files = shown.visible;
        assert_eq!(Direction::Previous.destination(files), Ok(1));
        assert_eq!(Direction::Next.destination(files), Ok(0));
        // Pending, empty and nonempty patches have the same file neighbours.
        for patch in [Vec::new(), b"@@ -1 +1 @@\n-a\n+b\n".to_vec()] {
            t.patch = Some(Arc::new(DiffDocument::parse(patch)));
            assert_eq!(t.browse_files().unwrap(), shown);
        }
        t.change_list.model.select_all();
        assert!(t.browse_files().is_err());
        assert_eq!(t.change_list.selected_count(), 3);
        assert_eq!(t.file, Some(2));
    }
}

#[test]
fn an_old_button_cannot_follow_a_new_visit_request_projection_or_side() {
    let mut t = tab(DiffTarget::Worktree);
    let first = t.browse_files().unwrap();
    t.id += 1;
    assert_ne!(first, t.browse_files().unwrap());
    t.id -= 1;
    t.visited += 1;
    assert_ne!(first, t.browse_files().unwrap());
    for scope in [Scope::Load, Scope::Detail, Scope::File, Scope::Status] {
        let visible = t.browse_files().unwrap();
        t.requests[scope as usize].next();
        assert_ne!(visible, t.browse_files().unwrap());
    }
    let before = t.browse_files().unwrap();
    t.change_list.model.switch_view();
    let flat = t.browse_files().unwrap();
    assert_ne!(before, flat);
    t.staged = true;
    assert!(t.browse_files().is_err());
    t.target = Some(DiffTarget::Staged);
    assert_ne!(flat, t.browse_files().unwrap());
    t.status_pending = true;
    assert!(t.browse_files().is_err());
    t.status_pending = false;
    t.files[0].index = ' ';
    t.change_list.reset(&t.files);
    assert!(t.browse_files().is_err());
    t.files[0].index = '?';
    t.files[0].worktree = '?';
    t.change_list.reset(&t.files);
    assert!(t.browse_files().is_err());
    t.staged = false;
    t.target = Some(DiffTarget::Worktree);
    assert_eq!(t.browse_files().unwrap().visible.next, Some(0));
}

#[test]
fn replacing_a_list_invalidates_the_buttons_even_with_identical_neighbours() {
    // The visible positions can be identical, but not the rendered generation.
    let positions = |v: super::Neighbours| (v.current, v.position, v.count, v.previous, v.next);
    for target in [DiffTarget::Commit("rev".into()), DiffTarget::Staged] {
        let mut t = tab(target);
        let first = t.browse_files().unwrap();
        t.change_list.reset(&t.files);
        t.change_list.focus_file(2);
        let second = t.browse_files().unwrap();
        assert_eq!(positions(first.visible), positions(second.visible));
        assert_ne!(first.visible, second.visible);
        assert_ne!(first, second);

        t.change_list.model.switch_view();
        t.change_list.model.switch_view();
        let restored = t.browse_files().unwrap();
        assert_eq!(positions(restored.visible), positions(second.visible));
        assert_ne!(restored.visible, second.visible);
        assert_ne!(restored, second);

        // Unloading a cold tab replaces the model, resetting any local counter.
        t.change_list = Default::default();
        t.change_list.reset(&t.files);
        t.change_list.focus_file(2);
        let reloaded = t.browse_files().unwrap();
        assert_eq!(positions(first.visible), positions(reloaded.visible));
        assert_ne!(first, reloaded);
    }
}

#[test]
fn hidden_reader_inspection_and_interrupted_loads_cannot_switch_files() {
    let mut t = tab(DiffTarget::Commit("head".into()));
    assert!(t.browse_files().is_ok());
    for state in [Some(true), Some(false)] {
        t.inspecting = state;
        assert!(t.browse_files().is_err());
    }
    t.inspecting = None;
    t.detail_open = true;
    assert!(t.browse_files().is_err());
    t.detail_open = false;
    t.history_only = true;
    assert!(t.browse_files().is_err());
    t.history_only = false;
    t.loading = true;
    assert!(t.browse_files().is_err());
    t.loading = false;
    t.stale = true;
    assert!(t.browse_files().is_err());
    t.stale = false;
    t.file = None;
    assert!(t.browse_files().is_err());
    t.file = Some(2);
    t.patch = Some(Arc::new(DiffDocument::parse(Vec::new())));
    for jump in [false, true] {
        let _pending = t.diff.pending_revision_field(jump);
        assert!(t.browse_files().is_err());
        t.diff.close_revision_fields();
        assert!(t.browse_files().is_ok());
    }
}

#[test]
fn only_an_initial_focused_ctrl_alt_page_press_browses_files() {
    for (key, expected) in [
        ("pageup", Direction::Previous),
        ("pagedown", Direction::Next),
    ] {
        let mut ev = KeyDownEvent {
            keystroke: Keystroke {
                key: key.into(),
                key_char: None,
                modifiers: Modifiers {
                    control: true,
                    alt: true,
                    ..Default::default()
                },
            },
            is_held: false,
            prefer_character_input: false,
        };
        let direction = |e: &KeyDownEvent| Direction::shortcut(e, || true);
        assert_eq!(direction(&ev), Some(expected));
        assert_eq!(Direction::shortcut(&ev, || false), None);
        ev.is_held = true;
        assert_eq!(direction(&ev), None);
        ev.is_held = false;
        ev.prefer_character_input = true;
        assert_eq!(direction(&ev), None);
        ev.prefer_character_input = false;
        ev.keystroke.key_char = Some("€".into());
        assert_eq!(direction(&ev), None);
        ev.keystroke.key_char = None;
        let m = ev.keystroke.modifiers;
        for modifiers in [
            Modifiers {
                control: false,
                ..m
            },
            Modifiers { alt: false, ..m },
            Modifiers { shift: true, ..m },
            Modifiers {
                platform: true,
                ..m
            },
            Modifiers {
                function: true,
                ..m
            },
        ] {
            ev.keystroke.modifiers = modifiers;
            assert_eq!(direction(&ev), None);
        }
        ev.keystroke.modifiers = m;
        for other in ["up", "down", "home", "end", "tab", "enter", "f3"] {
            ev.keystroke.key = other.into();
            assert_eq!(direction(&ev), None);
        }
    }
}
