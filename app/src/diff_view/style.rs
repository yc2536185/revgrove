//! Display options change the projection only. Keep Git options separate.
use super::*;

/// Shared between the Diff options bar and persistent user preferences.
/// Loading a missing field preserves the original reader defaults.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct ReadingStyle {
    pub font_size: u8,
    pub tab_width: u8,
    pub whitespace: bool,
    pub endings: bool,
    pub minimap: bool,
    pub inline: bool,
}

impl Default for ReadingStyle {
    fn default() -> Self {
        Self {
            font_size: 13,
            tab_width: 4,
            whitespace: false,
            endings: false,
            minimap: true,
            inline: true,
        }
    }
}

impl ReadingStyle {
    pub(crate) fn normalized(self) -> Self {
        Self {
            font_size: self.font_size.clamp(10, 24),
            tab_width: self.tab_width.clamp(1, 16),
            ..self
        }
    }

    // The toolbar and preference panel both dispatch operations. The
    // current style may have changed since those controls were painted.
    pub(crate) const FONT_DOWN: fn(&mut Self) = |s| s.font_size -= 1;
    pub(crate) const FONT_UP: fn(&mut Self) = |s| s.font_size += 1;
    pub(crate) const TAB_DOWN: fn(&mut Self) = |s| s.tab_width -= 1;
    pub(crate) const TAB_UP: fn(&mut Self) = |s| s.tab_width += 1;

    pub(crate) fn edited(self, edit: fn(&mut Self)) -> Self {
        // Also bound previously saved input before applying a numeric step.
        let mut current = self.normalized();
        edit(&mut current);
        current.normalized()
    }
}

impl Tab {
    pub(super) fn owns_style_controls(&self, owner: worker::Key) -> bool {
        self.key(Scope::File) == owner
            && self.diff.options_open
            && self.diff.panel == Panel::Closed
            && !self.showing_commit_details()
            && !self.history_only
            && !self.history_popup_open()
            && self.inspecting.is_none()
            && self.media.is_none()
            && self.paged.is_none()
            && (self.patch.is_some() || self.changing_context())
    }
}

impl Shell {
    pub(super) fn diff_style_options(&self, p: Colors, cx: &Context<Self>) -> Div {
        let owner = self.tabs[self.active].key(Scope::File);
        let style = self.settings.choices.reading.normalized();
        let click = |edit: fn(&mut ReadingStyle)| {
            cx.listener(move |s, _: &ClickEvent, _, cx| {
                if !s.overview
                    && s.can_open()
                    && s.tabs
                        .get(s.active)
                        .is_some_and(|tab| tab.owns_style_controls(owner))
                {
                    let next = s.settings.choices.reading.edited(edit);
                    s.change_diff_style(next, cx);
                }
            })
        };
        let mut options = row()
            .flex_shrink_0()
            .flex_wrap()
            .px_2()
            .py_1()
            .gap_1()
            .bg(rgb(p.panel))
            .border_b_1()
            .border_color(rgb(p.line))
            .text_size(px(12.));
        for (name, current, smaller, larger) in [
            (
                "字号",
                style.font_size,
                ("diff-font-down", ReadingStyle::FONT_DOWN),
                ("diff-font-up", ReadingStyle::FONT_UP),
            ),
            (
                "Tab",
                style.tab_width,
                ("diff-tab-down", ReadingStyle::TAB_DOWN),
                ("diff-tab-up", ReadingStyle::TAB_UP),
            ),
        ] {
            let adjust = |(id, edit): (&'static str, fn(&mut ReadingStyle)),
                          label: &'static str| {
                btn(id, p, false)
                    .px_1()
                    .child(label)
                    .tooltip(tip(format!("调整{name}"), p))
                    .on_click(click(edit))
            };
            options = options.child(
                row()
                    .gap_1()
                    .mr_1()
                    .child(div().text_color(rgb(p.dim)).child(name))
                    .child(adjust(smaller, "−"))
                    // Keep both targets fixed across the Tab width 9/10 boundary.
                    .child(div().w(px(18.)).text_center().child(current.to_string()))
                    .child(adjust(larger, "+")),
            );
        }
        options = options.child(div().flex_1());
        let toggle = |id: &'static str,
                      name: &'static str,
                      active: bool,
                      help: &'static str,
                      edit: fn(&mut ReadingStyle)| {
            btn(id, p, active)
                .px_1()
                .child(name)
                .tooltip(tip(help, p))
                .on_click(click(edit))
        };
        options
            .child(toggle(
                "diff-inline",
                "行内",
                style.inline,
                "突出增删配对行中修改的词",
                |s| s.inline = !s.inline,
            ))
            .child(toggle(
                "diff-spaces",
                "空白",
                style.whitespace,
                "显示空格和 Tab，不忽略差异",
                |s| s.whitespace = !s.whitespace,
            ))
            .child(toggle(
                "diff-endings",
                "行尾",
                style.endings,
                "标明 LF、CRLF 或末行没有换行。忽略空白或行尾 CR 时，共同上下文只标新版行尾。",
                |s| s.endings = !s.endings,
            ))
            .child(toggle(
                "diff-overview",
                "地图",
                style.minimap,
                "显示可点击的增删与搜索位置",
                |s| s.minimap = !s.minimap,
            ))
    }

    pub(crate) fn change_diff_style(&mut self, style: ReadingStyle, cx: &mut Context<Self>) {
        let style = style.normalized();
        style.install(&mut self.settings.choices.reading, &mut self.tabs);
        self.save();
        trace(
            self.startup,
            &format!(
                "diff-style size={} tabs={} whitespace={} endings={} map={} inline={}",
                style.font_size,
                style.tab_width,
                style.whitespace,
                style.endings,
                style.minimap,
                style.inline
            ),
        );
        cx.notify();
    }
}

impl ReadingStyle {
    fn install(self, saved: &mut Self, tabs: &mut [Tab]) {
        *saved = self;
        for tab in tabs {
            let old = tab.diff.style;
            if old == self {
                continue;
            }
            let top = (old.font_size != self.font_size && tab.diff.ready.is_some()).then(|| {
                let scroll = tab.diff_scroll.0.borrow();
                (-f32::from(scroll.base_handle.offset().y) / tab.diff.row_height()) as usize
            });
            let cell = tab.diff.cell_width();
            tab.diff.style = self;
            tab.offset = if old.tab_width != self.tab_width {
                0.
            } else {
                tab.offset / cell * tab.diff.cell_width()
            };
            if let Some(row) = top {
                // Zoom preserves both axes. A navigation request for the
                // first glyph of a row would reset horizontal scrolling.
                tab.diff_scroll
                    .scroll_to_item_strict(row, ScrollStrategy::Top);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, DiffDocument, Panel, ReadingStyle, Scope, Tab};

    #[test]
    fn changes_from_one_frame_compose_on_the_latest_global_style() {
        let mut saved = ReadingStyle::default();
        let mut tabs = [Tab::default(), Tab::default()];
        tabs[1].diff.style.font_size = 21;
        for tab in &mut tabs {
            tab.offset = 35.;
        }
        // These operations all come from the original paint. The third
        // used to restore the original Tab width when enabling whitespace.
        let changes: [fn(&mut ReadingStyle); 7] = [
            ReadingStyle::FONT_UP,
            ReadingStyle::TAB_UP,
            |s| s.whitespace = !s.whitespace,
            ReadingStyle::TAB_UP,
            ReadingStyle::TAB_UP,
            |s| s.endings = true,
            |s| s.inline = false,
        ];
        for (n, change) in changes.into_iter().enumerate() {
            saved.edited(change).install(&mut saved, &mut tabs);
            assert_eq!(saved.font_size, 14);
            assert_eq!(saved.tab_width, [4, 5, 5, 6, 7, 7, 7][n]);
            assert_eq!(saved.whitespace, n >= 2);
            assert!(tabs.iter().all(|tab| tab.diff.style == saved));
            if n >= 1 {
                assert!(tabs.iter().all(|tab| tab.offset == 0.));
            }
        }
        assert!(saved.endings && saved.minimap && !saved.inline);
        let shown = saved.edited(|s| s.whitespace = true);
        assert_eq!(shown, saved);
        let toggle: fn(&mut ReadingStyle) = |s| s.minimap = !s.minimap;
        assert_eq!(saved.edited(toggle).edited(toggle), saved);
        saved
            .edited(|s| *s = ReadingStyle::default())
            .install(&mut saved, &mut tabs);
        assert_eq!(saved, ReadingStyle::default());
        assert!(tabs.iter().all(|tab| tab.diff.style == saved));
    }

    #[test]
    fn steps_clamp_invalid_saved_values_and_stop_at_both_boundaries() {
        let mut style = ReadingStyle {
            font_size: 0,
            tab_width: u8::MAX,
            ..Default::default()
        };
        for _ in 0..20 {
            style = style
                .edited(ReadingStyle::FONT_DOWN)
                .edited(ReadingStyle::TAB_UP);
        }
        assert_eq!((style.font_size, style.tab_width), (10, 16));
        for _ in 0..20 {
            style = style
                .edited(ReadingStyle::FONT_UP)
                .edited(ReadingStyle::TAB_DOWN);
        }
        assert_eq!((style.font_size, style.tab_width), (24, 1));
    }

    #[test]
    fn old_buttons_cannot_change_another_tab_file_or_hidden_panel() {
        let mut tab = Tab {
            id: 8,
            patch: Some(Arc::new(DiffDocument::default())),
            ..Default::default()
        };
        let owner = tab.key(Scope::File);
        assert!(!tab.owns_style_controls(owner));
        tab.diff.options_open = true;
        assert!(tab.owns_style_controls(owner));
        tab.id += 1;
        assert!(!tab.owns_style_controls(owner));
        tab.id -= 1;
        tab.diff.panel = Panel::Find;
        assert!(!tab.owns_style_controls(owner));
        tab.diff.panel = Panel::Closed;
        tab.requests[Scope::File as usize].next();
        assert!(!tab.owns_style_controls(owner));
        assert!(tab.owns_style_controls(tab.key(Scope::File)));
    }
}
