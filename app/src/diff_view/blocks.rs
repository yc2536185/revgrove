//! Navigation in unified patch coordinates. An edit is a sequence of added
//! and deleted rows, independent of context, paired blanks and soft wraps.
use super::*;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Step {
    First,
    Previous,
    Next,
    Last,
}

impl Step {
    pub(super) fn shortcut(event: &KeyDownEvent) -> Option<Self> {
        let key = &event.keystroke;
        let m = key.modifiers;
        if !m.control
            || !m.alt
            || m.shift
            || m.platform
            || m.function
            || event.prefer_character_input
            || key.key_char.is_some()
        {
            return None;
        }
        match key.key.as_str() {
            "home" => Some(Self::First),
            "up" => Some(Self::Previous),
            "down" => Some(Self::Next),
            "end" => Some(Self::Last),
            _ => None,
        }
    }

    fn target(self, starts: &[usize], position: Option<usize>) -> Option<(usize, usize)> {
        let last = starts.len().checked_sub(1)?;
        let n = ordinal(starts, position);
        let next = match self {
            Step::First => 0,
            Step::Previous => n.saturating_sub(2),
            Step::Next => n.min(last),
            Step::Last => last,
        };
        Some((next + 1, starts[next]))
    }
}

fn ordinal(starts: &[usize], position: Option<usize>) -> usize {
    position.map_or(0, |index| starts.partition_point(|&at| at <= index))
}

impl Tab {
    pub(super) fn change_shortcut(
        &self,
        ev: &KeyDownEvent,
        reader_focused: impl FnOnce() -> bool,
    ) -> Option<Step> {
        let step = Step::shortcut(ev)?;
        (reader_focused()
            && !self.showing_commit_details()
            && !self.history_popup_open()
            && self.patch.is_some()
            && self.paged.is_none()
            && self.media.is_none()
            && self.inspecting.is_none()
            && !self.diff.reader_dragging())
        .then_some(step)
    }
}

impl Shell {
    pub(super) fn navigate_change(&mut self, step: Step, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(doc) = t.patch.as_ref() else { return };
        let starts = doc.change_starts();
        let count = starts.len();
        let Some((n, index)) = step.target(starts, t.reading_position()) else {
            return;
        };
        t.reveal_location(index);
        self.focus.focus(w, cx);
        trace(
            self.startup,
            &format!("diff-change {n}/{count} source={index}"),
        );
        cx.notify();
    }

    pub(super) fn change_buttons(
        &self,
        mut bar: Div,
        p: Colors,
        slim: bool,
        cx: &Context<Self>,
    ) -> Div {
        let t = &self.tabs[self.active];
        let Some(doc) = &t.patch else { return bar };
        let starts = doc.change_starts();
        if starts.is_empty() {
            return bar;
        }
        let current = ordinal(starts, t.reading_position());
        let label = if current == 0 {
            format!("–/{}", starts.len())
        } else {
            format!("{current}/{}", starts.len())
        };
        for (step, id, full, compact, help) in [
            (
                Step::First,
                "diff-first-change",
                "首处",
                "首",
                "首处变化 · Ctrl+Alt+Home",
            ),
            (
                Step::Previous,
                "↑ 上一块",
                "↑ 上一处",
                "↑",
                "上一处变化 · Ctrl+Alt+↑",
            ),
            (
                Step::Next,
                "↓ 下一块",
                "↓ 下一处",
                "↓",
                "下一处变化 · Ctrl+Alt+↓",
            ),
            (
                Step::Last,
                "diff-last-change",
                "末处",
                "末",
                "末处变化 · Ctrl+Alt+End",
            ),
        ] {
            if step == Step::Next {
                bar = bar.child(
                    cut()
                        .text_color(rgb(p.dim))
                        .text_center()
                        .max_w(px(100.))
                        .id("diff-change-count")
                        .tooltip(tip(
                            format!(
                                "连续变化 {label} · 补丁块 {} 个\nCtrl+Alt+↑ / ↓ 定位上一处或下一处变化",
                                doc.hunks().len()
                            ),
                            p,
                        ))
                        .child(label.clone()),
                );
            }
            bar = bar.child(
                btn(id, p, false)
                    .when(slim, |d| d.px_1().min_w(px(23.)).justify_center())
                    .aria_label(full)
                    .tooltip(tip(help, p))
                    .child(if slim { compact } else { full })
                    .on_click(cx.listener(move |s, _, w, cx| s.navigate_change(step, w, cx))),
            );
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, DiffDocument, Shell, Step, Tab, ordinal};
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    #[test]
    fn multiple_edits_per_hunk_share_locations_across_split_padding_and_eof_markers() {
        let doc=DiffDocument::parse(b"@@ -1,6 +1,6 @@\n a\n-x\n-y\n+z\n b\n-c\n+d\n+e\n f\n@@ -20 +20 @@\n-end\n\\ No newline at end of file\n+tail\n\\ No newline at end of file\n".to_vec());
        assert!(doc.issues().is_empty());
        assert_eq!(doc.hunks().len(), 2);
        let starts = doc.change_starts();
        assert_eq!(starts, [2, 6, 11]);
        assert_eq!(ordinal(starts, Some(0)), 0);
        assert_eq!(ordinal(starts, Some(4)), 1);
        assert_eq!(ordinal(starts, Some(13)), 3);
        for (step, from, expected) in [
            (Step::Next, None, (1, 2)),
            (Step::Previous, Some(2), (1, 2)),
            (Step::Next, Some(4), (2, 6)),
            (Step::Next, Some(8), (3, 11)),
            (Step::Previous, Some(12), (2, 6)),
            (Step::Next, Some(14), (3, 11)),
            (Step::First, Some(14), (1, 2)),
            (Step::Last, Some(1), (3, 11)),
        ] {
            assert_eq!(step.target(starts, from), Some(expected));
            assert_eq!(step.target(&[], from), None);
        }
        assert_eq!(doc.split_index(2), doc.split_index(4));
        assert_eq!(doc.split_index(11), doc.split_index(13));
    }

    #[test]
    fn subsequent_navigation_uses_the_exact_pending_scroll_and_stops_at_the_last_edit() {
        let doc = Arc::new(DiffDocument::parse(
            b"@@ -1,5 +1,5 @@\n-a\n+A\n b\n-c\n+C\n d\n-e\n+E\n".to_vec(),
        ));
        let starts = doc.change_starts();
        assert_eq!(starts.len(), 3);
        for unified in [false, true] {
            let mut t = Tab {
                patch: Some(doc.clone()),
                ..Default::default()
            };
            t.diff.ready = Some(Arc::new(
                super::PreparedView::build(&doc, t.plan(unified), None, || false).unwrap(),
            ));
            for (step, number) in [
                (Step::First, 1),
                (Step::Next, 2),
                (Step::Next, 3),
                (Step::Next, 3),
                (Step::Previous, 2),
            ] {
                let (ordinal, index) = step.target(starts, t.reading_position()).unwrap();
                assert_eq!(ordinal, number);
                t.reveal_location(index);
                assert_eq!(t.reading_position(), Some(index));
            }
            // A request to show a different row must not make a stale
            // off-screen selection authoritative. No layout has been drawn.
            t.diff_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            assert_ne!(t.reading_position(), Some(starts[1]));
            t.diff_scroll.0.borrow_mut().deferred_scroll_to_item = None;
            assert_ne!(t.reading_position(), Some(starts[1]));
        }
    }

    #[test]
    fn history_yields_ctrl_alt_arrows_only_to_a_visible_focused_diff() {
        let mut tab = Tab {
            selected: Some(0),
            patch: Some(Arc::new(DiffDocument::parse(
                b"@@ -1 +1 @@\n-a\n+b\n".to_vec(),
            ))),
            ..Default::default()
        };
        for (name, expected) in [("up", Step::Previous), ("down", Step::Next)] {
            let mut e = KeyDownEvent {
                keystroke: Keystroke {
                    key: name.into(),
                    key_char: None,
                    modifiers: Modifiers {
                        alt: true,
                        ..Default::default()
                    },
                },
                is_held: false,
                prefer_character_input: false,
            };
            assert!(Shell::history_handles_arrow(&e.keystroke));
            assert_eq!(tab.change_shortcut(&e, || true), None);
            e.keystroke.modifiers.control = true;
            assert!(!Shell::history_handles_arrow(&e.keystroke));
            assert_eq!(tab.change_shortcut(&e, || true), Some(expected));
            assert_eq!(tab.change_shortcut(&e, || false), None);
            tab.detail_open = true;
            assert_eq!(tab.change_shortcut(&e, || true), None);
            tab.detail_open = false;
            tab.show_local = true;
            assert_eq!(tab.change_shortcut(&e, || true), Some(expected));
            for inspector in [false, true] {
                tab.inspecting = Some(inspector);
                assert_eq!(tab.change_shortcut(&e, || true), None);
            }
            tab.inspecting = None;
            tab.show_local = false;
            tab.diff.map_drag = true;
            assert_eq!(tab.change_shortcut(&e, || true), None);
            tab.diff.map_drag = false;
            e.keystroke.modifiers.shift = true;
            assert_eq!(tab.change_shortcut(&e, || true), None);
            e.keystroke.modifiers.shift = false;
            e.keystroke.modifiers.alt = false;
            assert!(!Shell::history_handles_arrow(&e.keystroke));
            assert_eq!(tab.change_shortcut(&e, || true), None);
        }
    }

    #[test]
    fn directional_shortcuts_never_consume_altgr_input() {
        for (name, expected) in [
            ("home", Step::First),
            ("up", Step::Previous),
            ("down", Step::Next),
            ("end", Step::Last),
        ] {
            let mut e = KeyDownEvent {
                keystroke: Keystroke {
                    key: name.into(),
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
            assert_eq!(Step::shortcut(&e), Some(expected));
            e.prefer_character_input = true;
            assert!(Step::shortcut(&e).is_none());
            e.prefer_character_input = false;
            e.keystroke.key_char = Some("€".into());
            assert!(Step::shortcut(&e).is_none());
            e.keystroke.key_char = None;
            e.keystroke.modifiers.control = false;
            assert!(Step::shortcut(&e).is_none());
        }
    }
}
