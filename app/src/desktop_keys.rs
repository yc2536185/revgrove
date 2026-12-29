//! Desktop shortcuts and the one binding that may switch an open palette.
//! Keep the default bindings and let existing SourceGit users opt in.
use super::Command;
use gpui::KeyDownEvent;

/// Ctrl+P and Ctrl+Shift+P must not steal text, dead keys or AltGr input.
pub(super) fn palette_chord(event: &KeyDownEvent) -> bool {
    let key = &event.keystroke;
    let m = key.modifiers;
    key.key == "p"
        && m.control
        && !m.alt
        && !m.platform
        && !m.function
        && !event.is_held
        && !event.prefer_character_input
        && key.key_char.is_none()
}

pub(super) fn palette_commands(event: &KeyDownEvent) -> bool {
    event.keystroke.modifiers.shift && palette_chord(event)
}

// This runs after shortcut resolution. List focus is legitimate even when
// the root focus handle is inactive. Input fields keep character events.
pub(super) fn focused_press(event: &KeyDownEvent, root: bool, list: bool) -> bool {
    (root || list)
        && !event.is_held
        && !event.prefer_character_input
        && !event.keystroke.modifiers.function
        && event.keystroke.key_char.is_none()
}

pub(super) fn resolve(
    key: &str,
    classic: bool,
    in_repo: bool,
    control: bool,
    alt: bool,
    shift: bool,
) -> Option<Command> {
    use Command::*;
    if alt {
        return match (in_repo && control && !shift, key) {
            (true, "left") => Some(MoveTabLeft),
            (true, "right") => Some(MoveTabRight),
            _ => None,
        };
    }
    if !control {
        return (classic && !shift && key == "f1").then_some(Shortcuts);
    }
    Some(match (shift, key) {
        (false, "t") => NewTab,
        (false, "k") if in_repo => RecentTab,
        (false, "l") => Open,
        (false, "r") => CloneRepo,
        (false, "e") if in_repo => Explorer,
        (true, "e") if in_repo => FolderEditor,
        (false, "q") => QuitWindow,
        (false, "n") if classic && in_repo => OpenSnapshot,
        (true, "n") if classic => Space,
        (false, "b") if classic && in_repo => Branch,
        (false, "j") if classic && in_repo => HistoryFocus,
        (true, "j") if classic => Activity,
        (false, "down") if classic && in_repo => Fetch,
        (true, "down") if classic && in_repo => Pull,
        (true, "up") if classic && in_repo => Push,
        (false, "1") if classic && in_repo => History,
        (false, "2") if classic && in_repo => Changes,
        (false, "3") if classic && in_repo => Stashes,
        (true, "f") if classic && in_repo => Find,
        (true, "b") if classic && in_repo => BranchHere,
        (true, "t") if classic && in_repo => TagHere,
        (false, "f") if classic && in_repo => FindDiff,
        _ => return None,
    })
}

pub(super) fn hint(cmd: Command, normal: &'static str, classic: bool) -> &'static str {
    use Command::*;
    match (cmd, classic) {
        (Shortcuts, true) => "F1",
        (OpenSnapshot, true) => "Ctrl+N",
        (Space, true) => "Ctrl+Shift+N",
        (Sidebar, true) => "",
        (Branch, true) => "Ctrl+B",
        (Activity, true) => "Ctrl+Shift+J",
        (HistoryFocus, true) => "Ctrl+J",
        (Fetch, true) => "Ctrl+↓",
        (Pull, true) => "Ctrl+Shift+↓",
        (Push, true) => "Ctrl+Shift+↑",
        (History, true) => "Ctrl+1",
        (Changes, true) => "Ctrl+2",
        (Stashes, true) => "Ctrl+3",
        (Reopen, true) => "",
        (Find, true) => "Ctrl+Shift+F",
        (FindDiff, true) => "Ctrl+F",
        (BranchHere, true) => "Ctrl+Shift+B",
        (TagHere, true) => "Ctrl+Shift+T",
        _ => normal,
    }
}
#[cfg(test)]
mod tests {
    use super::{Command::*, hint, palette_chord, palette_commands, resolve};
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    #[test]
    fn command_switch_accepts_one_exact_non_text_chord() {
        let mut event = KeyDownEvent {
            keystroke: Keystroke {
                key: "p".into(),
                key_char: None,
                modifiers: Modifiers::default(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        for mask in 0..32 {
            event.keystroke.modifiers = Modifiers {
                control: mask & 1 != 0,
                shift: mask & 2 != 0,
                alt: mask & 4 != 0,
                platform: mask & 8 != 0,
                function: mask & 16 != 0,
            };
            assert_eq!(palette_chord(&event), matches!(mask, 1 | 3));
            assert_eq!(palette_commands(&event), mask == 3);
        }
        event.keystroke.modifiers = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        event.is_held = true;
        assert!(!palette_commands(&event));
        event.is_held = false;
        event.prefer_character_input = true;
        assert!(!palette_commands(&event));
        event.prefer_character_input = false;
        event.keystroke.key_char = Some("中".into());
        assert!(!palette_commands(&event));
        event.keystroke.key_char = None;
        event.keystroke.key = "b".into();
        assert!(!palette_commands(&event));
    }
    #[test]
    fn focused_commands_allow_lists_and_exclude_input_and_repeat_events() {
        let mut event = KeyDownEvent {
            keystroke: Keystroke {
                key: "e".into(),
                key_char: None,
                modifiers: Modifiers {
                    control: true,
                    shift: true,
                    ..Default::default()
                },
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(super::focused_press(&event, true, false));
        assert!(super::focused_press(&event, false, true));
        assert!(!super::focused_press(&event, false, false));
        event.is_held = true;
        assert!(!super::focused_press(&event, false, true));
        event.is_held = false;
        event.prefer_character_input = true;
        assert!(!super::focused_press(&event, true, false));
        event.prefer_character_input = false;
        event.keystroke.key_char = Some("字".into());
        assert!(!super::focused_press(&event, false, true));
        event.keystroke.key_char = None;
        event.keystroke.modifiers.function = true;
        assert!(!super::focused_press(&event, true, false));
    }

    #[test]
    fn move_tab_leaves_history_text_diff_and_tab_switching_chords_alone() {
        for classic in [false, true] {
            for (key, command, label) in [
                ("left", MoveTabLeft, "Ctrl+Alt+←"),
                ("right", MoveTabRight, "Ctrl+Alt+→"),
            ] {
                let (_, _, shortcut, _) = super::super::options()
                    .iter()
                    .find(|(cmd, ..)| *cmd == command)
                    .unwrap();
                assert_eq!(hint(command, shortcut, classic), label);
                for mask in 0..16 {
                    let resolved = resolve(
                        key,
                        classic,
                        mask & 1 != 0,
                        mask & 2 != 0,
                        mask & 4 != 0,
                        mask & 8 != 0,
                    );
                    assert_eq!(resolved, (mask == 7).then_some(command));
                }
            }
            for key in ["tab", "pageup", "pagedown"] {
                for shift in [false, true] {
                    assert_eq!(resolve(key, classic, true, true, false, shift), None);
                }
            }
        }
    }

    #[test]
    fn recent_tab_uses_ctrl_k_only_inside_a_checkout_in_both_profiles() {
        let (_, _, key, _) = super::super::options()
            .iter()
            .find(|(cmd, ..)| *cmd == RecentTab)
            .unwrap();
        for classic in [false, true] {
            assert_eq!(hint(RecentTab, key, classic), "Ctrl+K");
            assert_eq!(
                resolve("k", classic, true, true, false, false),
                Some(RecentTab)
            );
            assert_eq!(resolve("k", classic, false, true, false, false), None);
            assert_eq!(resolve("k", classic, true, true, true, false), None);
            assert_eq!(resolve("k", classic, true, true, false, true), None);
            assert_eq!(resolve("k", classic, true, false, false, false), None);
        }
    }

    #[test]
    fn published_profiles_have_unambiguous_overrides() {
        for (key, shift, expected) in [
            ("n", false, OpenSnapshot),
            ("b", false, Branch),
            ("j", false, HistoryFocus),
            ("down", false, Fetch),
            ("down", true, Pull),
            ("up", true, Push),
            ("1", false, History),
            ("2", false, Changes),
            ("3", false, Stashes),
            ("b", true, BranchHere),
            ("t", true, TagHere),
            ("f", false, FindDiff),
            ("f", true, Find),
        ] {
            assert_eq!(resolve(key, true, true, true, false, shift), Some(expected));
            assert!(!hint(expected, "", true).is_empty());
            assert_eq!(resolve(key, false, true, true, false, shift), None);
            assert_eq!(resolve(key, true, false, true, false, shift), None);
            assert_eq!(resolve(key, true, true, true, true, shift), None);
        }
        assert_eq!(
            resolve("f1", true, true, false, false, false),
            Some(Shortcuts)
        );
        assert_eq!(
            resolve("q", true, false, true, false, false),
            Some(QuitWindow)
        );
        assert_eq!(resolve("t", false, false, true, false, false), Some(NewTab));
        assert_eq!(
            resolve("r", false, false, true, false, false),
            Some(CloneRepo)
        );
        assert_eq!(resolve("l", false, false, true, false, false), Some(Open));
        assert_eq!(resolve("e", false, false, true, false, false), None);
        for classic in [false, true] {
            assert_eq!(
                resolve("e", classic, true, true, false, false),
                Some(Explorer)
            );
            assert_eq!(
                resolve("e", classic, true, true, false, true),
                Some(FolderEditor)
            );
            assert_eq!(resolve("e", classic, false, true, false, true), None);
            assert_eq!(resolve("e", classic, true, true, true, true), None);
        }
        for (key, cmd) in [("n", Space), ("j", Activity)] {
            for repo in [true, false] {
                assert_eq!(resolve(key, true, repo, true, false, true), Some(cmd));
                assert_eq!(resolve(key, false, repo, true, false, true), None);
            }
        }
        assert_eq!(resolve("up", true, true, true, false, false), None);
    }
}
