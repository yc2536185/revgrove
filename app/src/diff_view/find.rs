//! Keep keyboard and button navigation attached to the exact query while a
//! worker is still preparing matches. An edit can briefly have the same hit
//! count as a different query. Neither that count nor a row number identifies it.
use super::{
    Context, DiffDocument, DiffEncoding, Focusable, Panel, Plan, Scope, SearchOptions, Shell, Tab,
    TextInput, TextSelection, Window, worker,
};
use revgrove_diff::SearchIssue;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy)]
pub(super) enum Toggle {
    Case,
    Word,
    Regex,
    Changes,
    Filter,
}

pub(super) fn explain(issue: &SearchIssue) -> (&'static str, String) {
    match issue {
        SearchIssue::Invalid(reason) => {
            let detail = match reason.strip_prefix("error: ").unwrap_or(reason) {
                "unclosed character class" => "字符组缺少右方括号 ]。",
                "unclosed group" => "分组缺少右括号 )。",
                "unopened group" => "右括号 ) 缺少对应的左括号。",
                "backreferences are not supported" => "此处不支持反向引用。",
                message if message.contains("look-around") => "此处不支持前后查找断言。",
                message => message,
            };
            (
                "正则无效",
                format!("{detail}\n若要按原文查找，请关闭“正则”。"),
            )
        }
        SearchIssue::PatternTooLarge => (
            "正则过大",
            "请缩短表达式或减小重复次数。表达式最长 16 KiB，编译上限 2 MiB。".into(),
        ),
        SearchIssue::IndexTooLarge => (
            "命中过多",
            "正则查找最多保留 4,194,304 处命中。请缩小查找范围或开启“仅改动”。".into(),
        ),
        SearchIssue::TimedOut => (
            "查找超时",
            "正则查找超过 5 秒。请简化表达式或开启“仅改动”。".into(),
        ),
        SearchIssue::OnlyEmpty => (
            "仅空匹配",
            "已跳过所有零宽匹配。请在表达式中加入要高亮的文字。".into(),
        ),
    }
}

pub(super) struct Deferred {
    source: Weak<DiffDocument>,
    file: worker::Key,
    query: String,
    encoding: DiffEncoding,
    options: SearchOptions,
    origin: Option<TextSelection>,
    target: i64,
}

impl Deferred {
    fn matches(&self, tab: &Tab) -> bool {
        tab.diff.panel == Panel::Find
            && self.file == tab.key(Scope::File)
            // A newer gesture takes precedence over automatic positioning.
            && (self.origin.is_none() || (tab.diff.cursor.is_none() && tab.diff.selection.is_none()))
            && self.query == tab.diff.query
            && self.encoding == tab.encoding
            && self.options == tab.diff.options
            && tab
                .patch
                .as_ref()
                .is_some_and(|doc| std::ptr::eq(self.source.as_ptr(), doc.as_ref()))
    }
}

impl Tab {
    /// The query follows the tab across ordinary file changes. Input events
    /// and undo history belong only to the file that created the editor.
    pub(crate) fn bind_diff_find(&mut self, w: &mut Window, cx: &mut Context<Shell>) {
        if self.diff.panel != Panel::Find || self.patch.is_none() || self.inspecting.is_some() {
            return;
        }
        let key = self.key(Scope::File);
        if self
            .diff
            .find_input
            .as_ref()
            .is_some_and(|(owner, _)| *owner == key)
        {
            return;
        }
        let focused = self
            .diff
            .input()
            .is_some_and(|i| i.focus_handle(cx).is_focused(w));
        let field = TextInput::prefilled(
            "在差异中查找   Enter / Shift+Enter",
            &self.diff.query,
            1,
            cx,
        );
        cx.observe(&field, move |shell, input, cx| {
            let Some(t) = shell.tabs.get_mut(shell.active) else {
                return;
            };
            if t.key(Scope::File) != key || t.diff.input() != Some(&input) {
                return;
            }
            let value = input.read(cx).content.as_ref();
            if t.diff.query != value {
                t.diff.query = value.to_owned();
                t.clear_reading_selection();
                cx.notify();
            }
        })
        .detach();
        if focused {
            field.focus_handle(cx).focus(w, cx);
        }
        self.diff.find_input = Some((key, field));
    }

    pub(super) fn selection_query(&self, unified: bool) -> Option<String> {
        let d = &self.diff;
        let selection = d.selection?;
        let view = d.ready.as_ref()?;
        if self.inspecting.is_some()
            || self.changing_context()
            || d.pending.is_some()
            || d.selection_invalidated
            || d.panel == Panel::Jump
            || d.reader_dragging()
            || d.cursor != Some(selection.head)
            || self.plan(unified) != view.plan
        {
            return None;
        }
        d.options
            .selection_query(self.patch.as_ref()?, &view.metrics, &view.rows, selection)
    }

    fn deferred_find(&self, target: i64, origin: Option<TextSelection>) -> Option<Deferred> {
        Some(Deferred {
            file: self.key(Scope::File),
            source: Arc::downgrade(self.patch.as_ref()?),
            query: self.diff.query.clone(),
            encoding: self.encoding,
            options: self.diff.options,
            origin,
            target,
        })
    }

    pub(super) fn find_selection(&mut self, unified: bool) -> bool {
        let Some(query) = self.selection_query(unified) else {
            return false;
        };
        let origin = self.diff.selection;
        self.clear_reading_selection();
        self.diff.panel = Panel::Find;
        self.diff.query = query;
        self.diff.match_steps = self.deferred_find(0, origin);
        // Repeating the same search does not schedule a layout.
        if self
            .diff
            .ready
            .as_ref()
            .is_some_and(|v| self.is_live_search(&v.plan))
        {
            self.finish_match_steps();
        }
        true
    }

    /// Selection searches start at the exact occurrence under the pointer.
    /// The active options may exclude it, in which case start at hit one.
    fn selected_ordinal(&self, selected: TextSelection) -> Option<usize> {
        let (a, b) = selected.ordered();
        let line = self.reading_line(a.index)?;
        let results = self.diff.ready.as_ref()?.results.as_ref()?;
        results
            .in_range(a.index, &line.text, a.byte..b.byte)
            .into_iter()
            .find(|m| m.range == (a.byte..b.byte))
            .map(|m| m.ordinal)
    }

    pub(super) fn toggle_find(&mut self, toggle: Toggle) {
        let d = &mut self.diff;
        match toggle {
            Toggle::Case => d.options.case_sensitive = !d.options.case_sensitive,
            Toggle::Word => d.options.whole_word = !d.options.whole_word,
            Toggle::Regex => d.options.regex = !d.options.regex,
            Toggle::Changes => d.options.changes_only = !d.options.changes_only,
            Toggle::Filter => {
                // A projection-only change keeps the current occurrence. Let
                // clear_if_new_rows validate any real drag against the new view.
                d.filter = !d.filter;
                self.line = None;
                self.anchor = None;
                if d.selection.is_some_and(|s| s.anchor == s.head) {
                    d.selection = None;
                }
                return;
            }
        }
        // Clear the old copy target and queued F3 before the next prepaint.
        self.clear_reading_selection();
    }

    pub(super) fn find_issue(&self) -> Option<&SearchIssue> {
        let view = self.diff.ready.as_ref()?;
        if !self.is_live_search(&view.plan) {
            return None;
        }
        view.results.as_ref()?.issue()
    }

    pub(super) fn is_live_search(&self, plan: &Plan) -> bool {
        let d = &self.diff;
        let expected = if d.showing_find() {
            d.query.as_str()
        } else {
            ""
        };
        plan.query == expected && plan.encoding == self.encoding && plan.options == d.options
    }

    fn present_match(&mut self, target: i64) -> Option<usize> {
        let count = self.diff.count();
        if count == 0 {
            return None;
        }
        let ordinal = target.rem_euclid(count as i64) as usize;
        self.show_hit(ordinal);
        self.diff
            .hit
            .as_ref()
            .filter(|hit| hit.ordinal == ordinal)
            .map(|_| ordinal + 1)
    }

    /// A typed query starts at the first result. A selection query starts
    /// at that occurrence. Early navigation is relative to the same start.
    /// Only the net offset is needed, even during a long key repeat.
    pub(super) fn step_match(&mut self, backwards: bool) -> Option<usize> {
        self.patch.as_ref()?;
        let d = &self.diff;
        if d.panel != Panel::Find || d.query.is_empty() {
            return None;
        }
        let same = d
            .ready
            .as_ref()
            .is_some_and(|view| self.is_live_search(&view.plan));
        let delta = if backwards { -1 } else { 1 };
        if !same || d.pending.is_some() {
            let base = d
                .hit
                .as_ref()
                .filter(|_| same)
                .map_or(0, |hit| hit.ordinal as i64);
            if !d
                .match_steps
                .as_ref()
                .is_some_and(|steps| steps.matches(self))
            {
                self.diff.match_steps = self.deferred_find(base, None);
            }
            let queued = self.diff.match_steps.as_mut()?;
            queued.target = queued.target.saturating_add(delta);
            return None;
        }
        let next = match &d.hit {
            Some(hit) => hit.ordinal as i64 + delta,
            None if backwards => -1,
            None => 0,
        };
        self.present_match(next)
    }

    pub(super) fn finish_match_steps(&mut self) -> Option<usize> {
        let step = self.diff.match_steps.take()?;
        if !step.matches(self)
            || self.diff.pending.is_some()
            || !self
                .diff
                .ready
                .as_ref()
                .is_some_and(|view| self.is_live_search(&view.plan))
        {
            return None;
        }
        let base = step
            .origin
            .and_then(|s| self.selected_ordinal(s))
            .unwrap_or_default();
        self.present_match(step.target.saturating_add(base as i64))
    }
}

#[cfg(test)]
mod tests {
    use super::super::PreparedView;
    use super::{Arc, DiffDocument, Panel, SearchIssue, Tab, Toggle};
    use std::sync::atomic::AtomicBool;
    fn pending() -> Tab {
        let mut tab = Tab {
            patch: Some(Arc::new(DiffDocument::parse(
                b"@@ -1 +1 @@\n-old\n+hit hit hit\n".to_vec(),
            ))),
            ..Default::default()
        };
        tab.diff.panel = Panel::Find;
        tab.diff.query = "hit".to_owned();
        tab.diff.pending = Some(Arc::new(AtomicBool::new(false)));
        tab
    }
    fn install(tab: &mut Tab) -> Option<usize> {
        install_layout(tab, false)
    }
    fn install_layout(tab: &mut Tab, unified: bool) -> Option<usize> {
        let prepared = PreparedView::build(
            tab.patch.as_ref().unwrap(),
            tab.plan(unified),
            tab.diff.ready.clone(),
            || false,
        )
        .unwrap();
        tab.diff.pending = None;
        tab.diff.ready = Some(Arc::new(prepared));
        tab.finish_match_steps()
    }
    #[test]
    fn selection_find_starts_at_the_chosen_occurrence_and_early_f3_is_relative() {
        use super::super::{Side, TextPoint, TextSelection};
        for unified in [false, true] {
            let side = if unified { Side::Unified } else { Side::Right };
            for (press, expected) in [(None, 2), (Some(false), 3), (Some(true), 1)] {
                let mut t = pending();
                t.diff.panel = Panel::Closed;
                t.diff.query = "previous".into();
                install_layout(&mut t, unified);
                let selected = TextSelection {
                    side,
                    anchor: TextPoint { index: 2, byte: 7 },
                    head: TextPoint { index: 2, byte: 4 },
                };
                t.set_readonly_text(selected);
                let menu = t.reader_menu(None).unwrap();
                assert!(menu.can_find && menu.valid(&t));
                assert!(t.find_selection(unified));
                assert!(!menu.valid(&t));
                assert_eq!(t.diff.query, "hit");
                assert!(t.diff.hit.is_none() && t.diff.selection.is_none());
                assert_eq!(t.clipboard_text(), None);
                if let Some(backwards) = press {
                    assert_eq!(t.step_match(backwards), None);
                }
                assert_eq!(install_layout(&mut t, unified), Some(expected));
                assert_eq!(t.clipboard_text().as_deref(), Some("hit"));
                assert_eq!(t.partial_choices(), Default::default());
                t.set_readonly_text(selected);
                assert!(t.find_selection(unified));
                assert!(t.diff.match_steps.is_none());
                assert_eq!(t.diff.hit.as_ref().unwrap().ordinal, 1);
                assert_eq!(t.step_match(false), Some(3));
                assert!(!t.find_selection(unified)); // a hit is not a gesture
            }
        }
    }

    #[test]
    fn selection_find_keeps_options_and_filter_and_skips_excluded_context() {
        use super::super::{SearchOptions, Side, TextPoint};
        let mut t = pending();
        t.patch = Some(Arc::new(DiffDocument::parse(
            b"@@ -1,2 +1,2 @@\n A[1]\n-A[1] a[1] _A[1]\n+A[1] A1\n".to_vec(),
        )));
        let options = SearchOptions {
            regex: true,
            case_sensitive: true,
            whole_word: true,
            changes_only: true,
        };
        t.diff.options = options;
        t.diff.panel = Panel::Closed;
        t.diff.filter = true;
        install(&mut t);
        let menu = t
            .reader_menu(Some((Side::Left, TextPoint { index: 1, byte: 1 })))
            .unwrap();
        assert!(menu.can_find);
        assert!(t.find_selection(false));
        assert_eq!(t.diff.query, r"A\[1\]");
        assert_eq!(t.diff.options, options);
        assert!(t.diff.filtered());
        assert_eq!(install(&mut t), Some(1));
        assert_eq!(t.diff.count(), 2);
        assert_eq!(t.diff.ready.as_ref().unwrap().rows.len(), 1);
        assert_eq!(t.diff.hit.as_ref().unwrap().index, 2);
        assert_eq!(t.step_match(false), Some(2));
        assert_eq!(t.clipboard_text().as_deref(), Some("A[1]"));
        assert_eq!(t.selection(), None);
        t.toggle_find(Toggle::Regex);
        assert_eq!(install(&mut t), None);
        assert_eq!(t.diff.count(), 0);
        assert!(t.diff.filtered() && t.diff.hit.is_none());
    }

    #[test]
    fn selection_find_refuses_stale_views_empty_drags_and_multiline_without_editing_find() {
        use super::super::{Side, TextPoint, TextSelection};
        let mut t = pending();
        t.diff.panel = Panel::Closed;
        t.diff.query = "keep me".into();
        install(&mut t);
        let point = TextPoint { index: 2, byte: 3 };
        t.begin_reading(point, Side::Right, false, false, 1);
        t.diff.dragging = None;
        assert!(!t.find_selection(false));
        assert_eq!(t.selection(), Some((2, 2)));
        let selected = TextSelection {
            side: Side::Right,
            anchor: TextPoint { index: 2, byte: 0 },
            head: point,
        };
        t.set_readonly_text(selected);
        assert!(!t.find_selection(true));
        t.diff.pending = Some(Arc::new(AtomicBool::new(false)));
        assert!(!t.find_selection(false));
        t.diff.pending = None;
        t.diff.selection_invalidated = true;
        assert!(!t.find_selection(false));
        t.diff.selection_invalidated = false;
        t.diff.wrap = true;
        assert!(!t.find_selection(false));
        install_layout(&mut t, true);
        t.set_readonly_text(TextSelection {
            side: Side::Unified,
            anchor: TextPoint { index: 1, byte: 0 },
            head: point,
        });
        assert!(!t.reader_menu(None).unwrap().can_find);
        assert!(!t.find_selection(true));
        assert_eq!(t.diff.query, "keep me");
        assert!(t.diff.panel == Panel::Closed);
        assert_eq!(t.selection(), None);
    }

    #[test]
    fn selection_find_does_not_replace_a_newer_source_gesture_when_the_worker_finishes() {
        use super::super::{Side, TextPoint};
        let mut t = pending();
        t.diff.panel = Panel::Closed;
        install(&mut t);
        t.begin_reading(
            TextPoint { index: 2, byte: 5 },
            Side::Right,
            false,
            false,
            2,
        );
        assert!(t.find_selection(false));
        t.begin_reading(TextPoint { index: 1, byte: 1 }, Side::Left, false, false, 2);
        assert_eq!(install(&mut t), None);
        assert!(t.diff.hit.is_none() && t.diff.match_steps.is_none());
        assert_eq!(t.clipboard_text().as_deref(), Some("old"));
        assert_eq!(t.selection(), None);
    }

    #[test]
    fn selection_find_late_navigation_checks_file_generation_even_with_the_same_document() {
        use super::super::{Scope, Side, TextPoint};
        let mut t = pending();
        t.diff.panel = Panel::Closed;
        install(&mut t);
        t.begin_reading(
            TextPoint { index: 2, byte: 5 },
            Side::Right,
            false,
            false,
            2,
        );
        assert!(t.find_selection(false));
        assert_eq!(t.step_match(false), None);
        t.requests[Scope::File as usize].next();
        assert_eq!(install(&mut t), None);
        assert!(t.diff.hit.is_none() && t.diff.match_steps.is_none());
        t.clear_patch();
        assert!(!t.find_selection(false));
        assert_eq!(t.diff.query, "hit");
        t.diff.close_revision_fields();
        assert!(t.diff.query.is_empty());
    }

    #[test]
    fn a_late_projection_cannot_consume_queued_navigation_after_a_filter_or_layout_change() {
        for (filter, unified) in [(true, false), (false, true)] {
            let mut t = pending();
            t.toggle_find(Toggle::Regex);
            let initial = t.plan(false);
            let token = t.diff.pending.clone().unwrap();
            t.diff.requested = Some(initial.clone());
            assert!(t.validate_projection(&initial, false));
            assert_eq!(t.step_match(false), None);
            if filter {
                t.toggle_find(Toggle::Filter);
            }
            assert!(t.is_live_search(&initial));
            assert!(!t.validate_projection(&initial, unified));
            assert!(token.load(std::sync::atomic::Ordering::Relaxed));
            assert!(t.diff.pending.is_none() && t.diff.requested.is_none());
            assert!(t.diff.match_steps.is_some());
            assert_eq!(install_layout(&mut t, unified), Some(2));
            assert!(t.diff.match_steps.is_none());
        }
    }

    #[test]
    fn repeated_early_navigation_wraps_and_runs_once() {
        for (commands, ordinal) in [
            (&[false][..], 2),
            (&[true][..], 3),
            (&[false, false][..], 3),
            (&[false, true][..], 1),
            (&[true, true, true, true][..], 3),
        ] {
            let mut t = pending();
            for &previous in commands {
                assert_eq!(t.step_match(previous), None);
                assert!(t.diff.hit.is_none());
            }
            assert_eq!(install(&mut t), Some(ordinal));
            assert_eq!(t.finish_match_steps(), None);
            assert_eq!(t.step_match(false), Some(ordinal % 3 + 1));
        }
    }
    #[test]
    fn late_navigation_does_not_follow_a_changed_query_file_or_option() {
        for mutate in 0..6 {
            let mut t = pending();
            t.step_match(false);
            match mutate {
                0 => t.diff.query = "hi".to_owned(), // also three hits
                1 => t.diff.options.case_sensitive = true,
                2 => {
                    t.patch = Some(Arc::new(DiffDocument::parse(
                        t.patch.as_ref().unwrap().raw().to_vec(),
                    )))
                }
                3 => t.diff.panel = Panel::Closed,
                4 => t.diff.options.regex = true,
                _ => t.diff.reset(),
            }
            assert_eq!(install(&mut t), None);
            assert!(t.diff.hit.is_none() && t.diff.match_steps.is_none());
        }
    }
    #[test]
    fn an_old_matching_count_cannot_consume_the_next_query_or_duplicate_a_step() {
        let mut t = pending();
        assert_eq!(install(&mut t), None);
        assert_eq!(t.step_match(false), Some(1));
        assert_eq!(t.step_match(false), Some(2));
        t.diff.query = "hi".into();
        assert_eq!(t.step_match(false), None);
        assert_eq!(install(&mut t), Some(2));
        t.diff.pending = Some(Arc::new(AtomicBool::new(false)));
        assert_eq!(t.step_match(false), None);
        assert_eq!(install(&mut t), Some(3));
        t.diff.query = "missing".into();
        t.diff.hit = None;
        t.step_match(true);
        assert_eq!(install(&mut t), None);
        assert!(t.diff.match_steps.is_none());
    }

    #[test]
    fn regex_toggle_rebuilds_the_same_query_and_discards_old_copy_and_deferred_navigation() {
        let mut t = pending();
        t.diff.query = "h.t".into();
        assert_eq!(install(&mut t), None);
        let literal = t.diff.ready.clone().unwrap();
        assert_eq!(t.diff.count(), 0);
        t.toggle_find(Toggle::Regex);
        assert!(!t.is_live_search(&literal.plan));
        assert_eq!(t.step_match(false), None);
        assert_eq!(install(&mut t), Some(2));
        assert_eq!(t.diff.count(), 3);
        assert_eq!(t.clipboard_text().as_deref(), Some("hit"));
        assert!(t.selection().is_none());
        let regex = t.diff.ready.clone().unwrap();
        assert!(!Arc::ptr_eq(
            literal.results.as_ref().unwrap(),
            regex.results.as_ref().unwrap()
        ));
        t.toggle_find(Toggle::Filter);
        assert_eq!(install(&mut t), None);
        assert_eq!(t.diff.ready.as_ref().unwrap().rows.len(), 1);
        assert_eq!(t.step_match(true), Some(1));
        assert_eq!(t.step_match(true), Some(3));
        t.diff.pending = Some(Arc::new(AtomicBool::new(false)));
        assert_eq!(t.step_match(false), None);
        assert!(t.diff.match_steps.is_some());
        t.toggle_find(Toggle::Regex);
        assert!(t.diff.match_steps.is_none() && t.diff.hit.is_none());
        assert!(t.clipboard_text().is_none());
        assert!(!t.is_live_search(&regex.plan));
        assert_eq!(install(&mut t), None);
        assert_eq!(t.diff.count(), 0);
        assert!(t.diff.ready.as_ref().unwrap().rows.is_empty());
    }

    #[test]
    fn bad_or_empty_regex_never_reuses_a_match_or_enables_filtered_patch_writes() {
        let mut t = pending();
        t.toggle_find(Toggle::Regex);
        t.toggle_find(Toggle::Filter);
        t.diff.query = "[".into();
        assert_eq!(t.step_match(false), None);
        assert_eq!(install(&mut t), None);
        assert!(matches!(t.find_issue(), Some(SearchIssue::Invalid(_))));
        assert!(t.diff.hit.is_none() && t.diff.match_steps.is_none());
        assert_eq!(t.step_match(false), None);
        t.line = Some(2);
        t.anchor = Some(2);
        assert_eq!(t.selection(), None);
        t.diff.query = "^".into();
        assert!(t.find_issue().is_none());
        assert_eq!(install(&mut t), None);
        assert_eq!(t.find_issue(), Some(&SearchIssue::OnlyEmpty));
        assert_eq!(t.selection(), None);
        t.toggle_find(Toggle::Regex);
        assert!(t.find_issue().is_none());
        assert_eq!(install(&mut t), None);
        assert!(t.find_issue().is_none());
        assert_eq!(t.diff.count(), 0);
    }
}
