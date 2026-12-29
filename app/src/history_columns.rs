//! The saved width is the user's preferred width in logical pixels. Work
//! with a copy for each paint so a narrow window cannot overwrite it.
use super::*;

#[path = "history_author_icon.rs"]
mod author_icon;

const DEFAULT_AUTHOR: u16 = 134;
const MIN_AUTHOR: u16 = 80;
const ICON_GAP: u16 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TimeField {
    Author,
    Committer,
}

impl TimeField {
    fn caption(self, relative: bool) -> &'static str {
        match (self, relative) {
            (Self::Author, false) => "作者日期",
            (Self::Author, true) => "作者时间 · 相对",
            (Self::Committer, false) => "提交者日期",
            (Self::Committer, true) => "提交者 · 相对",
        }
    }

    fn value(self, entry: &Commit) -> (i64, &'static str) {
        match self {
            Self::Author => (entry.timestamp, "作者时间"),
            Self::Committer => (entry.committer_timestamp, "提交者时间"),
        }
    }

    pub(super) fn cell(
        self,
        entry: &Commit,
        index: usize,
        columns: Columns,
        allow_hints: bool,
        p: Colors,
    ) -> Stateful<Div> {
        let key = match self {
            Self::Author => "author-time",
            Self::Committer => "committer-time",
        };
        let (stamp, role) = self.value(entry);
        let (date, full) = columns.display_time(stamp, role);
        let id: ElementId = (key, index).into();
        probe::instrument(field(columns.date_width()).id(id.clone()), &id)
            .when(allow_hints, |d| d.tooltip(tip(full, p)))
            .text_color(rgb(p.dim))
            .text_size(p.font(12.))
            .child(date)
    }
}

impl Columns {
    pub(super) fn times(self) -> impl Iterator<Item = TimeField> {
        [
            (!self.hide_date).then_some(TimeField::Author),
            self.show_committer_date.then_some(TimeField::Committer),
        ]
        .into_iter()
        .flatten()
    }

    pub(super) fn has_metadata(self) -> bool {
        !self.hide_author || !self.hide_sha || !self.hide_date || self.show_committer_date
    }

    // Choose the two scroll captions from the actual fitted columns. Even a
    // large window can have a narrow subject after dragging the author grip.
    pub(super) fn compact_scroll_buttons(
        self,
        text_space: f32,
        graph: bool,
        filtered: bool,
        more: bool,
    ) -> bool {
        let mut room = text_space - 16.;
        if graph {
            room -= 8.;
        }
        if self.has_metadata() {
            room -= 11.;
        }
        if !self.hide_author {
            room -= f32::from(self.author_width) + 8.;
        }
        if !self.hide_sha {
            room -= SHA_WIDTH + 8.;
        }
        room -= self.times().count() as f32 * (self.date_width() + 8.);
        // Leave space for multi-select, relations and a readable count.
        room < 274. + if filtered { 68. } else { 0. } + if more { 76. } else { 0. }
    }

    fn preferred_author(self) -> u16 {
        match self.author_width {
            0 => DEFAULT_AUTHOR,
            n => n.max(MIN_AUTHOR),
        }
    }

    fn author_icon(self, author: &str, email: &str) -> Option<author_icon::Pattern> {
        // Reserve the entire normal minimum for the name, even when the
        // preferred width has been clipped for this particular viewport.
        if !self.show_author_icon
            || self.hide_author
            || self.author_width < MIN_AUTHOR + author_icon::SIDE + ICON_GAP
        {
            return None;
        }
        author_icon::Pattern::for_author(author, email)
    }

    fn author_ceiling(self, text_space: f32) -> u16 {
        // Keep the subject, selection and navigation controls usable. Each
        // visible metadata column also consumes one gap in the row.
        let sha = if self.hide_sha { 0. } else { SHA_WIDTH + 8. };
        let date = self.times().count() as f32 * (self.date_width() + 8.);
        ((text_space - sha - date - 280.).floor() as u16).max(DEFAULT_AUTHOR)
    }

    pub(super) fn fitted(mut self, panel_width: f32, text_space: f32) -> Self {
        let date = self.date_width();
        let first_fits = panel_width >= 715. && text_space >= 444. + date;
        // If both are requested the original author date has priority.
        // With only the committer date enabled, it gets the same space.
        self.hide_date |= !first_fits;
        // Leave room for the row actions when a second time is shown.
        self.show_committer_date &=
            first_fits && (self.hide_date || text_space >= 500. + 2. * date + 8.);
        self.hide_author |= panel_width < 610. || text_space < 425.;
        self.hide_sha |= text_space < 285.;
        self.author_width = self.preferred_author().min(self.author_ceiling(text_space));
        self
    }
}

#[derive(Clone, Copy)]
pub(super) struct AuthorDrag {
    owner: HistoryFrame,
    panel_width: f32,
    start_x: f32,
    width: u16,
    ceiling: u16,
}

impl AuthorDrag {
    fn at(self, x: f32) -> u16 {
        // The resize handle sits on the left edge of the author column.
        ((f32::from(self.width) + self.start_x - x).round() as u16).clamp(MIN_AUTHOR, self.ceiling)
    }

    fn current(self, t: &Tab) -> bool {
        t.accepts_history_frame(self.owner)
            && t.panel.width == self.panel_width
            && t.panel.menu.is_none()
            && t.panel.selection.is_none()
    }
}

fn author_hint(author: &str, email: &str) -> String {
    match (author.is_empty(), email.is_empty()) {
        (_, true) => author.to_owned(),
        (true, _) => email.to_owned(),
        _ => format!("{author} <{email}>"),
    }
}

pub(super) fn author_cell(
    entry: &Arc<Commit>,
    index: usize,
    columns: Columns,
    allow_hints: bool,
    p: Colors,
) -> Stateful<Div> {
    let id: ElementId = ("history-author", index).into();
    let width = f32::from(columns.author_width);
    let content = if let Some(icon) = columns.author_icon(&entry.author, &entry.email) {
        let label: ElementId = ("history-author-name", index).into();
        row()
            .w(px(width))
            .flex_shrink_0()
            .overflow_hidden()
            .gap(px(f32::from(ICON_GAP)))
            .child(icon.element(index, p))
            .child(
                probe::instrument(cut().flex_1().id(label.clone()), &label)
                    .child(entry.author.clone()),
            )
    } else {
        field(width).child(entry.author.clone())
    };
    probe::instrument(content.id(id.clone()), &id)
        .text_color(rgb(p.dim))
        .when(allow_hints, |d| {
            let entry = entry.clone();
            d.tooltip(move |w, cx| tip(author_hint(&entry.author, &entry.email), p)(w, cx))
        })
}

impl Shell {
    pub(crate) fn resize_history_author(&mut self, x: f32) {
        let Some(drag) = self
            .tabs
            .get(self.active)
            .and_then(|t| t.panel.author_drag)
            .filter(|d| {
                self.accepts_history_frame(d.owner)
                    && d.current(&self.tabs[self.active])
                    && !self.settings.history_columns.hide_author
            })
        else {
            self.drag = 0;
            return;
        };
        self.settings.history_columns.author_width = drag.at(x);
    }

    pub(super) fn metadata_header(
        &self,
        t: &Tab,
        columns: Columns,
        text_space: f32,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Div {
        // Match the vertical scrollbar reserved by scroll_list.
        let mut cells = row().gap_2().mr(px(11.)).flex_shrink_0();
        if !columns.hide_author {
            cells = cells.child(self.author_header(t, columns, text_space, p, cx));
        }
        for role in columns.times() {
            let key = match role {
                TimeField::Author => "author-time-header",
                TimeField::Committer => "committer-time-header",
            };
            cells = cells.child(
                probe::instrument(field(columns.date_width()).id(key), &key.into())
                    .child(role.caption(columns.date_mode == 2)),
            );
        }
        cells.when(!columns.hide_sha, |d| {
            d.child(field(SHA_WIDTH).child("SHA"))
        })
    }

    fn author_header(
        &self,
        t: &Tab,
        columns: Columns,
        text_space: f32,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        let drag = AuthorDrag {
            owner: t.history_frame(),
            panel_width: t.panel.width,
            start_x: 0.,
            width: columns.author_width,
            ceiling: columns.author_ceiling(text_space),
        };
        let grip = probe::instrument(div().id("author-resize"), &"author-resize".into())
            .absolute()
            .left(px(-7.))
            .w(px(6.))
            .h(px(22.))
            .cursor_col_resize()
            .rounded_sm()
            .bg(rgb(p.line))
            .hover(move |s| s.bg(rgb(p.accent)))
            .tooltip(tip("拖动调整作者列宽，双击恢复默认宽度", p))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if !s.accepts_history_frame(drag.owner)
                        || !drag.current(&s.tabs[s.active])
                        || s.settings.history_columns.hide_author
                    {
                        return;
                    }
                    if e.click_count >= 2 {
                        s.drag = 0;
                        s.tabs[s.active].panel.author_drag = None;
                        s.settings.history_columns.author_width = 0;
                        s.save();
                        cx.notify();
                    } else {
                        s.drag = 6;
                        s.tabs[s.active].panel.author_drag = Some(AuthorDrag {
                            start_x: e.position.x.into(),
                            ..drag
                        });
                    }
                }),
            );
        probe::instrument(
            row().id(drag.owner.element("history-author-header")),
            &"history-author-header".into(),
        )
        .relative()
        .w(px(f32::from(columns.author_width)))
        .h(px(23.))
        .flex_shrink_0()
        .child("作者")
        .child(grip)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AuthorDrag, Columns, DEFAULT_AUTHOR, ICON_GAP, MIN_AUTHOR, Tab, TimeField, author_hint,
        author_icon,
    };

    #[test]
    fn scroll_captions_yield_to_metadata_graph_and_existing_row_actions() {
        let normal = Columns::default();
        let room = |width, text| normal.fitted(width, text);
        assert!(room(444., 196.).compact_scroll_buttons(196., true, false, false));
        assert!(room(655., 485.).compact_scroll_buttons(485., true, false, false));
        assert!(!room(1100., 880.).compact_scroll_buttons(880., true, false, false));
        let filtered = room(720., 720.);
        assert!(!filtered.compact_scroll_buttons(720., false, true, false));
        assert!(filtered.compact_scroll_buttons(720., false, true, true));
        let wide_author = Columns {
            author_width: 490,
            ..normal
        }
        .fitted(1100., 880.);
        assert!(wide_author.compact_scroll_buttons(880., true, false, false));
    }

    #[test]
    fn author_icons_are_opt_in_for_old_profiles_and_preserve_the_saved_column_width() {
        let mut columns: Columns =
            serde_json::from_str(r#"{"author_width":210,"hide_author":false}"#).unwrap();
        let visible = |c: Columns| c.author_icon("开发者", "dev@example.invalid").is_some();
        assert!(!visible(columns.fitted(1240., 1080.)));
        columns.show_author_icon = true;
        let json = serde_json::to_string(&columns).unwrap();
        let restored: Columns = serde_json::from_str(&json).unwrap();
        assert!(visible(restored.fitted(1240., 1080.)));
        assert!(!visible(restored.fitted(600., 500.)));
        assert!(!visible(Columns {
            hide_author: true,
            ..restored
        }));
        assert!(visible(restored.fitted(1240., 1080.)));
        assert_eq!(restored.author_width, 210);
    }

    #[test]
    fn author_icons_yield_to_the_minimum_name_width_before_the_column_hides() {
        let threshold = MIN_AUTHOR + ICON_GAP + author_icon::SIDE;
        for (width, shown) in [
            (MIN_AUTHOR, false),
            (threshold - 1, false),
            (threshold, true),
            (DEFAULT_AUTHOR, true),
        ] {
            let columns = Columns {
                author_width: width,
                show_author_icon: true,
                ..Default::default()
            }
            .fitted(1200., 1000.);
            assert_eq!(columns.author_width, width);
            assert!(!columns.hide_author);
            assert_eq!(columns.author_icon("开发者", "").is_some(), shown);
            assert!(columns.author_icon("", "").is_none());
        }
    }

    #[test]
    fn saved_author_width_survives_temporary_clipping_and_defaults_for_old_profiles() {
        let mut saved: Columns = serde_json::from_str(r#"{"hide_date":false}"#).unwrap();
        assert_eq!(saved.fitted(1240., 1080.).author_width, DEFAULT_AUTHOR);
        saved.author_width = 420;
        let narrow = saved.fitted(740., 580.);
        assert!(narrow.author_width < saved.author_width && narrow.author_width >= MIN_AUTHOR);
        assert!(!narrow.hide_author);
        assert!(saved.fitted(600., 500.).hide_author);
        assert!(saved.fitted(900., 412.).hide_author);
        let restored: Columns =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(restored.fitted(1240., 1080.).author_width, 420);
        saved.author_width = u16::MAX;
        assert!(saved.fitted(900., 750.).author_width <= 750 - 280);
        saved.author_width = 1;
        assert_eq!(saved.fitted(1000., 900.).author_width, MIN_AUTHOR);
        saved.author_width = 0;
        assert_eq!(saved.fitted(1000., 900.).author_width, DEFAULT_AUTHOR);
    }

    #[test]
    fn each_time_column_uses_its_own_timestamp_and_visibility_choice() {
        use TimeField::{Author, Committer};
        let rows = crate::history::tests::history(&[("tip", &[])]);
        let c = &rows.commits[0];
        assert_eq!(Author.value(c), (0, "作者时间"));
        assert_eq!(Committer.value(c), (1, "提交者时间"));
        let visible =
            |columns: Columns, area: f32| columns.fitted(1200., area).times().collect::<Vec<_>>();
        let mut saved: Columns = serde_json::from_str(r#"{"date_mode":1,"clock12":true}"#).unwrap();
        assert_eq!(visible(saved, 1000.), [Author]);
        saved.show_committer_date = true;
        assert_eq!(visible(saved, 1000.), [Author, Committer]);
        assert_eq!(visible(saved, 675.), [Author]);
        assert!(visible(saved, 400.).is_empty());
        assert!(saved.fitted(600., 600.).times().next().is_none());
        let restored: Columns =
            serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
        assert_eq!(visible(restored, 1000.), [Author, Committer]);
        saved.hide_date = true;
        assert_eq!(visible(saved, 675.), [Committer]);
        saved.show_committer_date = false;
        assert!(visible(saved, 1000.).is_empty());
        let legacy: Columns = serde_json::from_str(r#"{"hide_date":true}"#).unwrap();
        assert!(visible(legacy, 1000.).is_empty());
    }

    #[test]
    fn left_edge_drag_is_bounded_and_not_reused_after_a_different_view() {
        let mut tab = Tab::new(1, "local".into(), false);
        tab.panel.width = 980.;
        let drag = AuthorDrag {
            owner: tab.history_frame(),
            panel_width: tab.panel.width,
            start_x: 540.,
            width: DEFAULT_AUTHOR,
            ceiling: 330,
        };
        assert!(drag.current(&tab));
        assert_eq!(drag.at(500.), 174);
        assert_eq!(drag.at(200.), 330);
        assert_eq!(drag.at(900.), MIN_AUTHOR);
        tab.panel.width -= 10.;
        assert!(!drag.current(&tab));
        tab.panel.width = drag.panel_width;
        tab.visited += 1;
        assert!(!drag.current(&tab));
        let next = AuthorDrag {
            owner: tab.history_frame(),
            ..drag
        };
        tab.panel.request.next();
        assert!(!next.current(&tab));
        assert_eq!(
            author_hint("测试作者", "u@example.invalid"),
            "测试作者 <u@example.invalid>"
        );
        assert_eq!(author_hint("测试作者", ""), "测试作者");
        assert_eq!(author_hint("", "u@example.invalid"), "u@example.invalid");
    }
}
