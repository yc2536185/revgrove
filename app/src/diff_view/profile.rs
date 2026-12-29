//! Repository defaults seed a new tab only. A live or parked tab keeps its
//! own reading options even if a sibling worktree updates the saved default.
use super::*;
use crate::{checkout_guard::CheckoutGuard, settings::DiffProfiles};
use revgrove_git::DiffOptions;
use std::io;

impl Tab {
    pub(crate) fn bind_diff_profile(&mut self, settings: &Settings, repo: &Repository) {
        if !self.demo {
            self.bind_reading(&settings.diff_profiles, DiffProfiles::owner(repo));
        }
    }

    fn bind_reading(&mut self, profiles: &DiffProfiles, owner: Option<String>) {
        // OpenedEarly, a later Open, F5 and an eviction may all deliver the
        // same repository. Neither reset() nor unload() forgets this key.
        if self.diff.profile_owner == owner {
            return;
        }
        self.options = owner
            .as_deref()
            .and_then(|key| profiles.get(key))
            .unwrap_or_default();
        self.diff.before_full = None;
        self.diff.profile_owner = owner;
    }

    pub(super) fn saved_reading(&self, settings: &Settings) -> Option<DiffOptions> {
        settings
            .diff_profiles
            .get(self.diff.profile_owner.as_deref()?)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ProfileTarget {
    owner: String,
    visit: u64,
    load: worker::Key,
    file: worker::Key,
    current: DiffOptions,
    saved: Option<DiffOptions>,
}

impl ProfileTarget {
    fn read(tab: &Tab, settings: &Settings) -> Option<Self> {
        let file = tab.key(Scope::File);
        if tab.demo
            || tab.loading
            || tab.stale
            || tab.parked
            || tab.changing_context()
            || !tab.owns_style_controls(file)
        {
            return None;
        }
        Some(Self {
            owner: tab.diff.profile_owner.clone()?,
            visit: tab.visited,
            load: tab.key(Scope::Load),
            file,
            current: tab.options,
            saved: tab.saved_reading(settings),
        })
    }

    fn button(&self, id: &'static str) -> SharedString {
        // GPUI must not carry mouse-down across a tab, reload or file change.
        format!(
            "{id}-{}-{}-{}-{}",
            self.file.0, self.visit, self.load.2, self.file.2
        )
        .into()
    }

    fn can_remember(&self) -> bool {
        self.current.unified < crate::image_diff::MAX_PATCH_ROWS && self.saved != Some(self.current)
    }
}

fn summary(value: DiffOptions) -> String {
    let mut text = format!("仓库默认 · {} 行", value.unified);
    if value.ignore_cr_at_eol {
        text.push_str(" · 忽略行尾 CR");
    }
    if value.ignore_whitespace {
        text.push_str(" · 忽略空白和空行");
    }
    text
}

impl Shell {
    fn profile_writable(&self) -> bool {
        !self.actions.readonly
            && !self.transient
            && !self.demo_only
            && self.settings.can_save_diff_profile()
    }

    fn update_diff_profile(&mut self, shown: &ProfileTarget, clear: bool) -> Result<(), String> {
        let tab = self.tabs.get(self.active).ok_or("请重新打开差异选项。")?;
        let offered = if clear {
            shown.saved.is_some()
        } else {
            shown.can_remember()
        };
        if !self.profile_writable()
            || self.overview
            || !self.can_open()
            || !offered
            || ProfileTarget::read(tab, &self.settings).as_ref() != Some(shown)
        {
            return Err("差异或窗口状态已变化，请重新核对。".into());
        }
        let repo = tab
            .repo
            .as_ref()
            .filter(|repo| DiffProfiles::owner(repo).as_ref() == Some(&shown.owner))
            .ok_or("仓库身份已变化，请先刷新。")?;
        let guard = CheckoutGuard::capture(repo)?;
        let value = (!clear).then_some(shown.current);
        self.settings
            .save_diff_profile(&shown.owner, value, || {
                guard.check().map_err(io::Error::other)
            })
            .map_err(|error| error.to_string())
    }

    fn profile_button(
        &self,
        shown: ProfileTarget,
        clear: bool,
        p: Colors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let narrow = self.nav.panels.reader < 620.;
        let (id, label, short, help) = if clear {
            (
                "diff-profile-clear",
                "取消仓库默认值",
                "取消默认",
                "新标签恢复 3 行，并显示空白和行尾 CR 改动。已打开的标签保持原样。",
            )
        } else {
            (
                "diff-profile-save",
                "将当前设置记为此仓库默认值",
                "保存仓库默认",
                "只记住上下文行数、忽略行尾 CR 和忽略空白。此仓库及关联工作树新打开的标签共用，保存在本机。",
            )
        };
        // Use the generation-specific GPUI id for pointer ownership.
        // The stable probe alias describes the same painted rectangle.
        probe::instrument(btn(shown.button(id), p, !clear), &id.into())
            .px_1()
            .h(px(24.))
            .aria_label(label)
            .child(if narrow { short } else { label })
            .tooltip(tip(help, p))
            .on_click(cx.listener(move |s, _, _, cx| {
                let (event, message) = match s.update_diff_profile(&shown, clear) {
                    Ok(()) if clear => (
                        "diff-profile-cleared",
                        "已取消仓库默认值，当前标签的阅读设置不变。".into(),
                    ),
                    Ok(()) => (
                        "diff-profile-saved",
                        "已保存仓库默认值，新打开的标签将使用这组阅读设置。".into(),
                    ),
                    Err(error) => (
                        "diff-profile-rejected",
                        format!("未更新仓库默认值 · {error}"),
                    ),
                };
                trace(s.startup, event);
                s.notice = message;
                cx.notify();
            }))
    }

    pub(super) fn diff_profile_options(&self, p: Colors, cx: &Context<Self>) -> Div {
        let tab = &self.tabs[self.active];
        let saved = tab.saved_reading(&self.settings);
        let (id, text) = match saved {
            Some(value) if value == tab.options => ("diff-profile-current", summary(value)),
            Some(value) => (
                "diff-profile-other",
                format!("{} · 当前标签已调整", summary(value)),
            ),
            None => ("diff-profile-unset", "未设仓库默认值".to_owned()),
        };
        let mut controls = bar(p).h(px(32.)).text_size(px(12.)).child(
            probe::instrument(cut().id(id).flex_1(), &id.into())
                .text_color(rgb(if saved.is_some() { p.accent } else { p.dim }))
                .tooltip(tip(text.clone(), p))
                .child(text),
        );
        if !self.profile_writable() || tab.demo {
            return controls.child(probe::instrument(
                badge(p, "当前窗口不保存").id("diff-profile-readonly"),
                &"diff-profile-readonly".into(),
            ));
        }
        let Some(shown) = ProfileTarget::read(tab, &self.settings) else {
            return controls.child(badge(
                p,
                if tab.diff.profile_owner.is_none() {
                    "无法核对仓库身份"
                } else {
                    "等待读取完成"
                },
            ));
        };
        if tab.full_context() {
            controls = controls.child(badge(p, "退出全文后可保存"));
        } else if shown.can_remember() {
            controls = controls.child(self.profile_button(shown.clone(), false, p, cx));
        }
        if saved.is_some() {
            controls = controls.child(self.profile_button(shown, true, p, cx));
        }
        controls
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, Change, DiffDocument, DiffOptions, DiffTarget, Panel, ProfileTarget, Scope, Settings,
        Side, Tab,
    };
    use crate::open_location::companion_tests::Sample;

    #[test]
    fn only_live_reading_controls_can_change_the_profile() {
        let sample = Sample::new();
        let mut settings = Settings::for_fixture(&sample.0.join("session.json")).unwrap();
        let key = "1".repeat(64);
        let mut tab = Tab {
            id: 12,
            patch: Some(Arc::new(DiffDocument::default())),
            ..Default::default()
        };
        tab.bind_reading(&settings.diff_profiles, Some(key.clone()));
        assert!(ProfileTarget::read(&tab, &settings).is_none());
        tab.diff.options_open = true;
        let old = ProfileTarget::read(&tab, &settings).unwrap();
        assert!(old.can_remember());
        tab.requests[Scope::File as usize].next();
        let file = ProfileTarget::read(&tab, &settings).unwrap();
        assert_ne!(file.button("save"), old.button("save"));
        tab.requests[Scope::Load as usize].next();
        assert!(ProfileTarget::read(&tab, &settings).as_ref() != Some(&file));
        tab.loading = true;
        assert!(ProfileTarget::read(&tab, &settings).is_none());
        tab.loading = false;
        tab.demo = true;
        assert!(ProfileTarget::read(&tab, &settings).is_none());
        tab.demo = false;
        tab.diff.panel = Panel::Find;
        assert!(ProfileTarget::read(&tab, &settings).is_none());
        tab.diff.panel = Panel::Closed;
        tab.options.unified = crate::image_diff::MAX_PATCH_ROWS;
        assert!(!ProfileTarget::read(&tab, &settings).unwrap().can_remember());
        tab.options.unified = 7;
        let shown = ProfileTarget::read(&tab, &settings).unwrap();
        settings
            .save_diff_profile(&key, Some(tab.options), || Ok(()))
            .unwrap();
        let saved = ProfileTarget::read(&tab, &settings).unwrap();
        assert!(saved != shown);
        assert!(!saved.can_remember());
        tab.options.ignore_whitespace = true;
        let edited = ProfileTarget::read(&tab, &settings).unwrap();
        assert!(edited != saved && edited.can_remember());
        assert_eq!(edited.saved, Some(saved.current));
    }

    #[test]
    fn only_a_new_binding_reads_the_latest_default() {
        let sample = Sample::new();
        let mut settings = Settings::for_fixture(&sample.0.join("session.json")).unwrap();
        let key = "d".repeat(64);
        let mut first = Tab::new(1, "A".into(), false);
        first.bind_reading(&settings.diff_profiles, Some(key.clone()));
        assert_eq!(first.options, DiffOptions::default());
        let saved = DiffOptions {
            unified: 0,
            ignore_cr_at_eol: true,
            ignore_whitespace: true,
        };
        settings
            .save_diff_profile(&key, Some(saved), || Ok(()))
            .unwrap();
        // A second Open, including after a park, must not opt the old tab in.
        first.diff.reset();
        first.bind_reading(&settings.diff_profiles, Some(key.clone()));
        assert_eq!(first.options, DiffOptions::default());
        let mut sibling = Tab::new(2, "B".into(), false);
        sibling.bind_reading(&settings.diff_profiles, Some(key.clone()));
        assert_eq!(sibling.options, saved);
        first.options.unified = 10;
        sibling.options.unified = crate::image_diff::MAX_PATCH_ROWS;
        sibling.diff.before_full = Some(saved.unified);
        settings.save_diff_profile(&key, None, || Ok(())).unwrap();
        first.bind_reading(&settings.diff_profiles, Some(key.clone()));
        sibling.bind_reading(&settings.diff_profiles, Some(key.clone()));
        assert_eq!(first.options.unified, 10);
        assert!(sibling.full_context());
        assert_eq!(sibling.diff.before_full, Some(0));
        sibling.bind_reading(&settings.diff_profiles, Some("b".repeat(64)));
        assert_eq!(sibling.options, DiffOptions::default());
        assert_eq!(sibling.diff.before_full, None);
        let mut fresh = Tab::new(3, "C".into(), false);
        fresh.bind_reading(&settings.diff_profiles, Some(key));
        assert_eq!(fresh.options, DiffOptions::default());
    }

    #[test]
    fn a_saved_reader_never_grants_partial_write_or_retargets_sibling_comparisons() {
        let sample = Sample::new();
        let mut settings = Settings::for_fixture(&sample.0.join("session.json")).unwrap();
        let key = "a".repeat(64);
        let bytes = b"diff --git a/f b/f\nindex abc..def 100644\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n one\n-a\n+b\n";
        let mut baseline = Tab {
            show_local: true,
            files: vec![Change {
                path: "f".into(),
                old_path: None,
                index: ' ',
                worktree: 'M',
            }],
            file: Some(0),
            patch: Some(Arc::new(DiffDocument::parse(bytes.to_vec()))),
            line: Some(7),
            anchor: Some(7),
            ..Default::default()
        };
        baseline.bind_reading(&settings.diff_profiles, Some(key.clone()));
        assert_eq!(baseline.partial_choices().lines, Some((7, 7)));
        let mut comparison = Tab {
            target: Some(DiffTarget::Range("left".into(), "right".into())),
            selected: Some(4),
            base: Some(8),
            ..Default::default()
        };
        comparison.bind_reading(&settings.diff_profiles, Some(key.clone()));
        let before = comparison.target.clone();
        let raw = DiffOptions::default();
        for options in [
            DiffOptions { unified: 4, ..raw },
            DiffOptions {
                ignore_cr_at_eol: true,
                ..raw
            },
            DiffOptions {
                ignore_whitespace: true,
                ..raw
            },
        ] {
            settings
                .save_diff_profile(&key, Some(options), || Ok(()))
                .unwrap();
            let mut new_tab = Tab::default();
            new_tab.bind_reading(&settings.diff_profiles, Some(key.clone()));
            new_tab.show_local = true;
            new_tab.files.clone_from(&baseline.files);
            new_tab.file = baseline.file;
            new_tab.patch.clone_from(&baseline.patch);
            new_tab.set_row_selection(7, Side::Unified, false);
            assert_eq!(new_tab.options, options);
            assert_eq!(new_tab.selection(), None);
            assert!(new_tab.partial_choices().lines.is_none());
            assert!(new_tab.partial_choices().hunk.is_none());
            baseline.bind_reading(&settings.diff_profiles, Some(key.clone()));
            comparison.bind_reading(&settings.diff_profiles, Some(key.clone()));
            assert_eq!(baseline.partial_choices().lines, Some((7, 7)));
            assert_eq!(comparison.options, raw);
            assert_eq!(comparison.target, before);
            assert_eq!((comparison.base, comparison.selected), (Some(8), Some(4)));
        }
    }
}
