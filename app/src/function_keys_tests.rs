use super::{ACTIONS, Bindings, Command, Edit, KEYS, key_slot};
use crate::preferences::Choices;
use gpui::{KeyDownEvent, Keystroke, Modifiers};

fn key(value: &str) -> KeyDownEvent {
    KeyDownEvent {
        keystroke: Keystroke {
            key: value.into(),
            key_char: None,
            modifiers: Modifiers::default(),
        },
        is_held: false,
        prefer_character_input: false,
    }
}

#[test]
fn function_keys_have_no_defaults_and_never_take_an_existing_binding() {
    let empty = Bindings::default();
    assert!(empty.is_empty());
    let assigned = KEYS.iter().enumerate().fold(empty, |b, (i, k)| {
        let event = key(&k.to_lowercase());
        assert_eq!(key_slot(&event), Some(i));
        assert_eq!(b.route(&event), None);
        b.assigned(i, i + 1).unwrap()
    });
    for (i, k) in KEYS.iter().enumerate() {
        let command = assigned.route(&key(k)).unwrap();
        assert_eq!(Some(command), ACTIONS[i + 1].2);
        assert_eq!(assigned.key(command), Some(*k));
    }
    for k in [
        "f1", "f3", "f5", "f10", "f11", "f12", "f02", "g", "enter", "p", "escape", "home",
        "insert", "delete", "tab",
    ] {
        assert!(key_slot(&key(k)).is_none());
        assert_eq!(assigned.route(&key(k)), None)
    }
}

#[test]
fn function_keys_ignore_modified_chords_text_composition_and_auto_repeat() {
    let map = Bindings::default().assigned(3, 6).unwrap();
    let mut ev = key("f7");
    assert_eq!(map.route(&ev), Some(Command::Trees));
    for mask in 1..32 {
        ev.keystroke.modifiers = Modifiers {
            control: mask & 1 != 0,
            alt: mask & 2 != 0,
            shift: mask & 4 != 0,
            platform: mask & 8 != 0,
            function: mask & 16 != 0,
        };
        assert_eq!(map.route(&ev), None);
    }
    ev.keystroke.modifiers = Modifiers::default();
    ev.is_held = true;
    assert_eq!(map.route(&ev), None);
    ev.is_held = false;
    ev.prefer_character_input = true;
    assert_eq!(map.route(&ev), None);
    ev.prefer_character_input = false;
    ev.keystroke.key_char = Some("中".into());
    assert_eq!(map.route(&ev), None);
}

#[test]
fn stable_codes_round_trip_without_writes_paths_or_commands_from_other_versions() {
    let old: Choices = serde_json::from_str(r#"{"classic_keys":true}"#).unwrap();
    assert!(old.function_keys.is_empty());
    assert!(
        serde_json::to_value(&old)
            .unwrap()
            .get("function_keys")
            .is_none()
    );
    let raw = serde_json::json!({
        "classic_keys":true,
        "function_keys":{"F2":"worktrees","F4":"worktrees","F6":"go-line","F7":"commit","F9":["external-tool"],"F3":"overview","F8":"C:/unknown"}
    });
    let prefs: Choices = serde_json::from_value(raw).unwrap();
    assert!(prefs.classic_keys);
    assert_eq!(prefs.function_keys.route(&key("f2")), Some(Command::Trees));
    assert_eq!(prefs.function_keys.route(&key("f4")), None);
    assert_eq!(prefs.function_keys.route(&key("f6")), Some(Command::GoLine));
    for cmd in [
        Command::Commit,
        Command::Push,
        Command::Terminal,
        Command::Edit,
        Command::QuitWindow,
        Command::Close,
    ] {
        assert!(ACTIONS.iter().all(|x| x.2 != Some(cmd)));
    }
    let json = serde_json::to_value(&prefs).unwrap();
    assert_eq!(
        json["function_keys"],
        serde_json::json!({"F2":"worktrees","F6":"go-line"})
    );
    let again: Choices = serde_json::from_value(json).unwrap();
    assert_eq!(again.function_keys, prefs.function_keys);
    for invalid in [
        serde_json::json!(null),
        serde_json::json!([]),
        serde_json::json!("invalid"),
    ] {
        let next: Choices =
            serde_json::from_value(serde_json::json!({"function_keys":invalid})).unwrap();
        assert!(next.function_keys.is_empty());
    }
}

#[test]
fn function_key_edits_refuse_conflicts_and_move_within_the_painted_grid() {
    let base = Bindings::default().assigned(0, 2).unwrap();
    let edit = Edit::new(19, 0, base).unwrap();
    assert_eq!(edit.selected, 2);
    assert_eq!(edit.moved("right").unwrap().selected, 3);
    assert_eq!(edit.moved("left").unwrap().selected, 3);
    assert_eq!(edit.moved("up").unwrap().selected, 0);
    assert_eq!(edit.moved("delete").unwrap().selected, 0);
    assert_eq!(
        edit.moved("home").unwrap().moved("up").unwrap().selected,
        ACTIONS.len() - 2
    );
    assert!(edit.moved("a").is_none());
    assert_ne!(edit, Edit::new(20, 0, base).unwrap());
    assert_eq!(base.assigned(5, 2), Err("F2"));
    assert!(base.assigned(KEYS.len(), 0).is_err());
    assert!(base.assigned(1, ACTIONS.len()).is_err());
    assert!(Edit::new(0, KEYS.len(), base).is_none());
    let no_key = base.assigned(0, 0).unwrap();
    assert!(no_key.is_empty());
    let moved = no_key.assigned(1, 2).unwrap();
    assert_eq!(moved.key(Command::History), Some("F4"));
    assert_eq!(base.key(Command::History), Some("F2"));
}

#[test]
fn each_function_action_has_a_unique_public_name_and_round_trips_all_slots() {
    for (n, (stable, label, command)) in ACTIONS.iter().enumerate() {
        assert!(!label.is_empty());
        assert_eq!(command.is_some(), n != 0);
        assert_eq!(stable.is_empty(), n == 0);
        assert!(
            !ACTIONS[..n]
                .iter()
                .any(|v| v.0 == *stable || v.1 == *label || v.2 == *command)
        );
        for (slot, code) in KEYS.iter().enumerate() {
            let map = Bindings::default().assigned(slot, n).unwrap();
            let bytes = serde_json::to_vec(&map).unwrap();
            let restored: Bindings = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(map, restored);
            assert_eq!(restored.route(&key(code)), *command);
        }
    }
}
