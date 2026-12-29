//! Live local preferences. The selected Git binary is activated on the
//! next launch to avoid mixing executable paths inside an existing checkout.
use super::*;
use crate::{
    glyph::{Glyph, draw, glyph},
    ui::*,
};
use revgrove_git::{CancelToken, Git};
#[path = "function_keys.rs"]
mod function_keys;

#[derive(Default, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    Teal,
    Violet,
    #[default]
    #[serde(other)]
    Blue,
}
impl Accent {
    pub fn apply(self, mut p: Colors, light: bool) -> Colors {
        let (accent, sel, badge, primary, hover) = match (self, light) {
            (Self::Teal, false) => (0x5ed8c0, 0x163f3c, 0x22554e, 0x0b806d, 0x0c917d),
            (Self::Teal, true) => (0x086c60, 0xd5f4ed, 0xb0eadd, 0x08786a, 0x006a5d),
            (Self::Violet, false) => (0xb7a4ff, 0x38305a, 0x4d407a, 0x7452d4, 0x835fe4),
            (Self::Violet, true) => (0x6644bd, 0xede6ff, 0xded1ff, 0x6748c6, 0x5e3bb6),
            _ => return p,
        };
        p.accent = accent;
        p.sel = sel;
        p.badge = badge;
        p.primary = primary;
        p.primary_hover = hover;
        p
    }
}
#[derive(Default, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Density {
    Compact,
    Spacious,
    #[default]
    #[serde(other)]
    Normal,
}
impl Density {
    pub fn height(self) -> f32 {
        match self {
            Self::Compact => 24.,
            Self::Normal => 28.,
            Self::Spacious => 34.,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SideButtons {
    Tabs,
    #[default]
    #[serde(other)]
    History,
}
#[derive(Default, Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Choices {
    pub ui_font: UiFont,
    pub font_pixels: u8,
    pub horizontal_history: bool,
    pub timeline_percent: u8,
    pub high_contrast: bool,
    pub system_contrast: bool,
    pub system_theme: bool,
    pub classic_keys: bool,
    #[serde(skip_serializing_if = "function_keys::Bindings::is_empty")]
    pub(crate) function_keys: function_keys::Bindings,
    pub side_buttons: SideButtons,
    pub single_changes: bool,
    pub manual_summary: bool,
    pub accent: Accent,
    pub density: Density,
    pub wrap: bool,
    pub plain: bool,
    pub header: bool,
    pub reading: crate::diff_view::ReadingStyle,
    pub home: bool,
    pub open_added: bool,
    pub git: Option<PathBuf>,
    // Missing in older profiles. Follow the system unless explicitly overridden.
    pub windows_explorer: bool,
    pub programs: crate::programs::Programs,
    pub custom_actions: Vec<crate::custom_action::Definition>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiFont {
    Segoe,
    Deng,
    #[default]
    #[serde(other)]
    YaHei,
}
impl UiFont {
    pub fn family(self) -> &'static str {
        match self {
            Self::Segoe => "Segoe UI",
            Self::Deng => "DengXian",
            Self::YaHei => "Microsoft YaHei UI",
        }
    }
}
impl Choices {
    pub fn pixels(&self) -> u8 {
        if self.font_pixels == 0 {
            13
        } else {
            self.font_pixels.clamp(12, 15)
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Appearance,
    Legibility,
    Graph,
    Reading,
    Workspace,
    Git,
    Programs,
    Custom,
    Shortcuts,
    About,
}
pub struct Panel {
    page: Page,
    git_input: Entity<TextInput>,
    program_status: String,
    program_choices: std::collections::HashMap<crate::programs::Kind, u64>,
    custom: custom::Manager,
    key_edit: Option<function_keys::Edit>,
    key_error: String,
    version: String,
    testing: bool,
    failed: bool,
    ticket: u64,
    token: CancelToken,
}
impl Drop for Panel {
    fn drop(&mut self) {
        self.token.cancel()
    }
}
pub fn system_light(w: &Window) -> bool {
    matches!(
        w.appearance(),
        WindowAppearance::Light | WindowAppearance::VibrantLight
    )
}
#[derive(Clone, Copy)]
enum Choice {
    Theme(Option<bool>),
    Family(UiFont),
    Font(u8),
    Horizontal(bool),
    CompactRefs(bool),
    Tags(bool),
    DateMode(u8),
    DateFormat(u8),
    HalfDay(bool),
    Contrast(Option<bool>),
    Accent(Accent),
    Density(Density),
    Unified(bool),
    Wrap(bool),
    Syntax(bool),
    Header(bool),
    ClassicKeys(bool),
    Mouse(SideButtons),
    SingleChanges(bool),
    ManualSummary(bool),
    Home(bool),
    OpenAdded(bool),
    WindowsExplorer(bool),
    Budget(usize),
    Style(crate::diff_view::ReadingStyle),
    ResetPanes,
}
impl Choice {
    fn selected(self, prefs: &Settings) -> bool {
        use Choice::*;
        let cfg = &prefs.choices;
        match self {
            Family(value) => cfg.ui_font == value,
            Font(value) => cfg.pixels() == value,
            Horizontal(value) => cfg.horizontal_history == value,
            CompactRefs(v) => prefs.history_columns.compact_branches == v,
            Tags(v) => prefs.history_columns.hide_tags != v,
            DateMode(v) => prefs.history_columns.date_mode == v,
            DateFormat(v) => prefs.history_columns.date_format == v,
            HalfDay(v) => prefs.history_columns.clock12 == v,
            Contrast(None) => cfg.system_contrast,
            Contrast(Some(value)) => !cfg.system_contrast && cfg.high_contrast == value,
            Theme(None) => cfg.system_theme,
            Theme(Some(light)) => !cfg.system_theme && prefs.light == light,
            Accent(value) => cfg.accent == value,
            Density(value) => cfg.density == value,
            Unified(value) => prefs.unified == value,
            Wrap(value) => cfg.wrap == value,
            Syntax(value) => cfg.plain != value,
            Header(value) => cfg.header == value,
            ClassicKeys(value) => cfg.classic_keys == value,
            Mouse(value) => cfg.side_buttons == value,
            SingleChanges(value) => cfg.single_changes == value,
            ManualSummary(value) => cfg.manual_summary == value,
            Home(value) => cfg.home == value,
            OpenAdded(value) => cfg.open_added == value,
            WindowsExplorer(value) => cfg.windows_explorer == value,
            Budget(value) => prefs.tab_limit() == value,
            Style(style) => cfg.reading.normalized() == style.normalized(),
            ResetPanes => false,
        }
    }
}

impl Shell {
    pub fn preferences(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy {
            return;
        }
        if self.preferences.as_ref().is_some_and(|d| d.custom.locked()) {
            return;
        }
        self.menu = None;
        self.nav.tab_menu = None;
        self.nav.palette = None;
        if let Some(panel) = &mut self.preferences {
            if panel.page != page {
                panel.key_edit = None;
                panel.key_error.clear();
                panel.program_choices.clear();
                panel.program_status.clear();
            }
            panel.page = page;
        } else {
            let path = self
                .settings
                .choices
                .git
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            self.preferences = Some(Panel {
                page,
                program_status: String::new(),
                program_choices: Default::default(),
                custom: custom::Manager::default(),
                key_edit: None,
                key_error: String::new(),
                git_input: TextInput::prefilled(
                    "使用系统 Git 或指定 git.exe 绝对路径",
                    &path,
                    1,
                    cx,
                ),
                version: String::new(),
                testing: false,
                failed: false,
                ticket: 0,
                token: CancelToken::new(),
            });
        }
        if matches!(page, Page::Git | Page::About)
            && self
                .preferences
                .as_ref()
                .is_some_and(|q| !q.testing && q.version.is_empty())
        {
            self.verify_git(false, cx)
        }
        self.focus.focus(w, cx);
        cx.notify()
    }
    fn close_preferences(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.preferences
            && panel.key_edit.take().is_some()
        {
            panel.key_error.clear();
            cx.notify();
            return;
        }
        if self.custom_back(w, cx) {
            return;
        }
        self.preferences = None;
        self.focus.focus(w, cx);
        cx.notify()
    }
    pub fn preference_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = &self.preferences else {
            return false;
        };
        if panel.page == Page::Custom && self.custom_keys(e, w, cx) {
            return true;
        }
        if panel.git_input.read(cx).is_composing() {
            return true;
        }
        let git_field = (panel.page == Page::Git).then(|| panel.git_input.focus_handle(cx));
        if self.function_edit_keys(e, cx) {
            return true;
        }
        match e.keystroke.key.as_str() {
            "escape" if !e.is_held => self.close_preferences(w, cx),
            "tab" => {
                if let Some(field) = git_field {
                    field.focus(w, cx);
                }
            }
            _ => {}
        }
        true
    }
    fn use_choice(&mut self, choice: Choice, w: &mut Window, cx: &mut Context<Self>) {
        let cfg = &mut self.settings.choices;
        match choice {
            Choice::Family(value) => cfg.ui_font = value,
            Choice::Font(value) => cfg.font_pixels = value.clamp(12, 15),
            Choice::Horizontal(value) => cfg.horizontal_history = value,
            Choice::CompactRefs(v) => self.settings.history_columns.compact_branches = v,
            Choice::Tags(v) => self.settings.history_columns.hide_tags = !v,
            Choice::DateMode(v) => self.settings.history_columns.date_mode = v.min(2),
            Choice::DateFormat(v) => self.settings.history_columns.date_format = v.min(10),
            Choice::HalfDay(v) => self.settings.history_columns.clock12 = v,
            Choice::Contrast(value) => {
                cfg.system_contrast = value.is_none();
                if let Some(manual) = value {
                    cfg.high_contrast = manual;
                } else {
                    self.settings.windows_contrast = native::system_contrast();
                }
                self.frame_theme = None;
            }
            Choice::Theme(value) => {
                cfg.system_theme = value.is_none();
                self.settings.light = value.unwrap_or_else(|| system_light(w));
            }
            Choice::Accent(accent) => cfg.accent = accent,
            Choice::Density(density) => self.settings.choices.density = density,
            Choice::Unified(unified) => {
                self.settings.unified = unified;
                for t in &mut self.tabs {
                    t.diff.switch_layout()
                }
            }
            Choice::Wrap(value) => cfg.wrap = value,
            Choice::Syntax(value) => cfg.plain = !value,
            Choice::Header(value) => cfg.header = value,
            Choice::ClassicKeys(value) => cfg.classic_keys = value,
            Choice::Mouse(value) => cfg.side_buttons = value,
            Choice::SingleChanges(value) => cfg.single_changes = value,
            Choice::ManualSummary(value) => {
                if cfg.manual_summary != value {
                    cfg.manual_summary = value;
                    if self.overview || self.tabs.is_empty() {
                        self.reload_dashboard();
                    }
                }
            }
            Choice::Home(value) => cfg.home = value,
            Choice::OpenAdded(value) => cfg.open_added = value,
            Choice::WindowsExplorer(value) => cfg.windows_explorer = value,
            Choice::Budget(count) => {
                self.settings.warm_tabs = count;
                self.trim_cache()
            }
            Choice::Style(style) => {
                self.change_diff_style(style, cx);
                return;
            }
            Choice::ResetPanes => {
                self.settings.sidebar = 228.;
                self.settings.files = 254.;
                self.settings.split = 320.;
                self.settings.choices.timeline_percent = 0;
                self.settings.choices.horizontal_history = false;
                self.settings.collapse_sidebar = false;
                self.settings.collapse_files = false;
                self.settings.history_columns = Default::default();
                self.nav.zen = false;
            }
        }
        if matches!(
            choice,
            Choice::Wrap(_) | Choice::Syntax(_) | Choice::Header(_)
        ) {
            for t in &mut self.tabs {
                t.diff.use_defaults(&self.settings.choices);
                t.offset = 0.;
            }
        }
        self.save();
        cx.notify()
    }
    fn choose_git(&self, w: &mut Window, cx: &Context<Self>) {
        let Some(dialog) = &self.preferences else {
            return;
        };
        let field = dialog.git_input.clone();
        let request = rfd::AsyncFileDialog::new()
            .set_title("选择可信的 git.exe")
            .add_filter("Git 程序", &["exe"])
            .pick_file();
        cx.spawn_in(w, async move |this, cx| {
            if let Some(file) = request.await {
                let _ = cx.update(|w, cx| {
                    let _ = this.update(cx, |s, cx| {
                        if s.preferences
                            .as_ref()
                            .is_some_and(|d| d.git_input == field && !d.testing)
                        {
                            field.update(cx, |e, cx| {
                                e.set_value(file.path().display().to_string(), w, cx)
                            });
                            field.focus_handle(cx).focus(w, cx);
                            cx.notify();
                        }
                    });
                });
            }
        })
        .detach()
    }
    fn verify_git(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.preferences else {
            return;
        };
        if dialog.testing || dialog.git_input.read(cx).is_composing() {
            return;
        }
        let client = if save {
            match runtime::validate(&dialog.git_input.read(cx).content) {
                Ok(path) => Git::new(path),
                Err(msg) => {
                    dialog.version = msg;
                    dialog.failed = true;
                    cx.notify();
                    return;
                }
            }
        } else {
            runtime::git().clone()
        };
        self.next += 1;
        let ticket = self.next;
        dialog.ticket = ticket;
        dialog.testing = true;
        dialog.failed = false;
        let cancel = dialog.token.clone();
        let location = client.executable().to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { runtime::verify(&client, &cancel) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(dialog) = s.preferences.as_mut().filter(|d| d.ticket == ticket) else {
                    return;
                };
                dialog.testing = false;
                match result {
                    Ok(version) => {
                        dialog.version = version;
                        if save
                            && runtime::validate(&dialog.git_input.read(cx).content)
                                .ok()
                                .as_ref()
                                == Some(&location)
                        {
                            s.settings.choices.git = Some(location);
                            dialog.version.push_str(" · 重启应用后生效");
                            s.save();
                            trace(s.startup, "git-configured")
                        } else {
                            trace(s.startup, "git-version")
                        }
                    }
                    Err(msg) => {
                        dialog.version = msg;
                        dialog.failed = true;
                        trace(s.startup, "git-unavailable")
                    }
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
}
#[path = "custom_action_view.rs"]
mod custom;
#[path = "preference_view.rs"]
mod view;

#[cfg(test)]
mod tests {
    use super::{Choice, Choices, SideButtons};
    use crate::{Settings, open_location::companion_tests::Sample, programs::Terminal};

    #[test]
    fn file_manager_follows_the_system_until_the_profile_owner_overrides_it() {
        let system = Choice::WindowsExplorer(false);
        let windows = Choice::WindowsExplorer(true);
        assert!(system.selected(&Settings::default()));

        let sample = Sample::new();
        let file = sample.0.join("session.json");
        std::fs::write(
            &file,
            r#"{"schema":2,"choices":{"programs":{"terminal":"Command"}}}"#,
        )
        .unwrap();
        let mut owner = Settings::for_fixture(&file).unwrap();
        assert!(system.selected(&owner));
        assert!(!windows.selected(&owner));
        owner.choices.windows_explorer = true;
        owner.save().unwrap();
        let saved = std::fs::read(&file).unwrap();

        // Both --new-window and --read-only detach after loading the profile.
        let mut detached = Settings::for_fixture(&file).unwrap();
        assert!(windows.selected(&detached));
        assert!(!system.selected(&detached));
        detached.detach();
        detached.choices.windows_explorer = false;
        detached.save().unwrap();
        assert!(system.selected(&detached));
        assert_eq!(std::fs::read(&file).unwrap(), saved);

        owner.choices.windows_explorer = false;
        owner.save().unwrap();
        let restored = Settings::for_fixture(&file).unwrap();
        assert!(system.selected(&restored));
        assert_eq!(restored.choices.programs.terminal, Terminal::Command);
    }

    #[test]
    fn mouse_navigation_is_independent_of_the_keyboard_profile() {
        for classic in [false, true] {
            let mut saved = serde_json::json!({"classic_keys":classic});
            let mut old: Choices = serde_json::from_value(saved.clone()).unwrap();
            assert_eq!(old.side_buttons, SideButtons::History);
            old.side_buttons = SideButtons::Tabs;
            let new: Choices = serde_json::from_slice(&serde_json::to_vec(&old).unwrap()).unwrap();
            assert_eq!(new.classic_keys, classic);
            assert_eq!(new.side_buttons, SideButtons::Tabs);
            saved["side_buttons"] = "Future".into();
            let future: Choices = serde_json::from_value(saved).unwrap();
            assert_eq!(future.classic_keys, classic);
            assert_eq!(future.side_buttons, SideButtons::History);
        }
    }
}
