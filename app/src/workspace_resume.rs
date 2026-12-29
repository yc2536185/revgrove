//! Workspace rows retain their overview behavior. Continuing a selected
//! checkout is a separate, explicit action and never probes disk on render.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Destination {
    Overview,
    LastTab,
    OpenTab(usize),
}

pub(super) fn target(space: &catalog::Workspace, disabled: bool) -> Option<&Path> {
    if disabled {
        return None;
    }
    space
        .tabs
        .get(space.selected)
        .map(PathBuf::as_path)
        .filter(|p| p.is_absolute())
}

impl catalog::Workspace {
    /// Rebuild from live tabs before changing the active workspace. Closing
    /// and explicitly reopening a tab must discard its previous owner.
    pub(super) fn remember_open_tabs(&mut self, tabs: &[Tab], active: usize) {
        self.set_tabs(tabs.iter().map(|t| t.path.clone()).collect(), active);
        self.resume_owners = tabs
            .iter()
            .filter_map(|t| t.binding().map(|owner| (t.path.clone(), owner)))
            .collect();
    }

    /// Install owners before starting any load or overview query. An
    /// unselected tab can be activated later, after another space used it.
    fn restore_owners(&mut self, tabs: &mut [Tab]) {
        let mut owners = std::mem::take(&mut self.resume_owners);
        for tab in tabs {
            if let Some(owner) = owners.remove(&tab.path) {
                tab.offline = Some(owner);
                tab.root_only = true;
            }
        }
    }
}

impl Shell {
    pub(super) fn remember_workspace_tabs(&mut self) {
        if !self.demo_only {
            self.settings
                .library
                .active_mut()
                .remember_open_tabs(&self.tabs, self.active);
        }
    }

    pub fn activate_space(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.enter_space(index, Destination::Overview, w, cx)
    }

    pub(crate) fn activate_space_tab(
        &mut self,
        index: usize,
        slot: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.enter_space(index, Destination::OpenTab(slot), w, cx)
    }

    pub(super) fn enter_space(
        &mut self,
        index: usize,
        destination: Destination,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old = self.settings.library.current;
        if self.actions.busy || index >= self.settings.library.spaces.len() {
            return;
        }
        if index == old {
            // Preserve the focused input, its selection and all tab requests.
            trace(self.startup, "workspace-kept");
            return;
        }
        self.remember_workspace_tabs();
        if let Err(error) = self.persist_space_switch(index, destination) {
            self.settings.library.current = old;
            self.notice = format!("未切换工作空间，当前标签和草稿已保留 · {error}");
            trace(self.startup, "workspace-switch-blocked");
            cx.notify();
            return;
        }
        self.restore_space(destination, w, cx)
    }

    fn persist_space_switch(
        &mut self,
        index: usize,
        destination: Destination,
    ) -> std::io::Result<()> {
        // An external writer can win even if the previous session contents
        // needed no write. Save the destination before draining live tabs.
        if !self.transient {
            self.try_save()?;
        }
        let space = &mut self.settings.library.spaces[index];
        let original = space.selected;
        if let Destination::OpenTab(slot) = destination {
            if space.start_empty || !space.tabs.get(slot).is_some_and(|path| path.is_absolute()) {
                return Err(std::io::Error::other("目标工作空间的标签已改变"));
            }
            space.selected = slot;
        }
        self.settings.library.current = index;
        if !self.transient
            && let Err(error) = self.settings.save()
        {
            self.settings.library.spaces[index].selected = original;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn restore_space(
        &mut self,
        destination: Destination,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dashboard.cancel();
        self.dashboard.catalog_changed();
        self.dashboard.states.clear();
        self.dashboard.group_scroll = Default::default();
        for mut t in self.tabs.drain(..) {
            t.retire_data(&self.jobs);
            self.dashboard.drafts.keep(&mut t);
        }
        self.watch.retain(&[]);
        let space = self.settings.library.active();
        let paths = space.tabs.clone();
        let selected = space.selected;
        let requested = target(
            space,
            destination == Destination::Overview || space.start_empty,
        )
        .map(Path::to_owned);
        self.active = 0;
        self.menu = None;
        self.scroll_drag = None;
        self.drag = 0;
        self.insert_paths(paths);
        self.settings
            .library
            .active_mut()
            .restore_owners(&mut self.tabs);
        let resume =
            requested.is_some_and(|path| self.tabs.get(selected).is_some_and(|t| t.path == path));
        if !self.tabs.is_empty() {
            let i = selected.min(self.tabs.len() - 1);
            if resume {
                self.tabs[i].root_only = true;
            }
            self.switch(i);
        }
        self.overview = !resume || self.tabs.is_empty();
        self.dashboard.filter = Filter::All;
        self.dashboard.selected_group = None;
        self.dashboard.input.update(cx, |s, cx| s.reset(w, cx));
        self.dashboard.query.clear();
        self.dashboard.scroll_to_start();
        if self.overview {
            self.reload_dashboard();
            trace(self.startup, "workspace-overview");
        } else {
            trace(self.startup, "workspace-resumed");
        }
        self.save();
        self.focus.focus(w, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Binding, Path, PathBuf, Tab,
        catalog::{Catalog, Workspace, profile::Profile},
        target,
    };

    fn bound(path: &Path, stamp: &str) -> Tab {
        let mut tab = Tab::new(1, path.to_owned(), false);
        tab.offline = Some(Binding::Stamp(stamp.into()));
        tab.root_only = true;
        tab
    }

    fn restore(space: &mut Workspace) -> Vec<Tab> {
        let mut tabs = space
            .tabs
            .iter()
            .enumerate()
            .map(|(i, p)| Tab::new(i as u64 + 1, p.clone(), false))
            .collect::<Vec<_>>();
        space.restore_owners(&mut tabs);
        tabs
    }

    #[test]
    fn selecting_another_tab_in_a_copy_cannot_consume_the_original_owner() {
        let mut book = Catalog::default();
        let x = std::env::temp_dir().join("shared checkout");
        let y = std::env::temp_dir().join("other checkout");
        book.active_mut()
            .remember_open_tabs(&[bound(&x, "original")], 0);
        let copy = book.add("copy", true).unwrap();
        let mut tabs = restore(&mut book.spaces[copy]);
        assert_eq!(tabs[0].companion_stamp().as_deref(), Some("original"));
        tabs.push(bound(&y, "other"));
        book.spaces[copy].remember_open_tabs(&tabs, 1);
        let a = restore(book.active_mut());
        assert!(a[0].root_only);
        assert_eq!(a[0].companion_stamp().as_deref(), Some("original"));
        book.active_mut().remember_open_tabs(&a, 0);

        let mut b = restore(&mut book.spaces[copy]);
        assert_eq!(book.spaces[copy].selected, 1);
        assert!(b[0].root_only && b[1].root_only);
        assert_eq!(b[0].companion_stamp().as_deref(), Some("original"));
        // Closing X permits a new explicit open in B only.
        b.remove(0);
        book.spaces[copy].remember_open_tabs(&b, 0);
        assert!(!book.spaces[copy].resume_owners.contains_key(&x));
        b.push(bound(&x, "replacement"));
        book.spaces[copy].remember_open_tabs(&b, 1);
        assert_eq!(
            restore(book.active_mut())[0].companion_stamp().as_deref(),
            Some("original")
        );
        assert_eq!(
            restore(&mut book.spaces[copy])[1]
                .companion_stamp()
                .as_deref(),
            Some("replacement")
        );
    }

    #[test]
    fn ownership_follows_a_renamed_reordered_workspace_and_dies_with_it() {
        let mut book = Catalog::default();
        let path = std::env::temp_dir().join("shared name");
        book.active_mut()
            .remember_open_tabs(&[bound(&path, "first")], 0);
        let other = book.add("second", false).unwrap();
        book.spaces[other].remember_open_tabs(&[bound(&path, "second")], 0);
        let mut profiles = Profile::from_catalog(&book);
        profiles.reverse();
        profiles[1].name = "renamed".into();
        assert!(book.apply_profiles(&profiles, Some(0)).unwrap());
        assert_eq!(book.spaces[1].name, "renamed");
        assert_eq!(
            restore(book.active_mut())[0].companion_stamp().as_deref(),
            Some("second")
        );
        book.remove_current().unwrap();
        let again = book.add("second", false).unwrap();
        assert!(book.spaces[again].resume_owners.is_empty());
        assert_eq!(
            restore(book.active_mut())[0].companion_stamp().as_deref(),
            Some("first")
        );
    }

    #[test]
    fn session_export_forget_and_relink_do_not_reuse_an_old_binding() {
        let old = std::env::temp_dir().join("old");
        let new = std::env::temp_dir().join("new");
        let mut space = Workspace::default();
        space.ensure(&old).verified_root = true;
        space.remember_open_tabs(&[bound(&old, "private-identity")], 0);
        let json = serde_json::to_string(&space).unwrap();
        assert!(!json.contains("private-identity") && !json.contains("resume_owners"));
        let loaded: Workspace = serde_json::from_str(&json).unwrap();
        assert!(loaded.resume_owners.is_empty());
        assert!(loaded.get(&old).unwrap().verified_root);
        let mut forgotten = space.clone();
        forgotten.forget(&old);
        assert!(forgotten.resume_owners.is_empty());
        space.replace(&old, &new);
        assert_eq!(space.tabs, std::slice::from_ref(&new));
        assert!(space.resume_owners.is_empty());
        space.remember_open_tabs(&[bound(&new, "new-identity"), Tab::new(2, old, false)], 0);
        let restored = restore(&mut space);
        assert_eq!(
            restored[0].companion_stamp().as_deref(),
            Some("new-identity")
        );
        assert!(restored[1].binding().is_none() && !restored[1].root_only);
    }

    #[test]
    fn continuing_requires_an_explicit_valid_slot_and_respects_the_start_policy() {
        let mut space = Workspace::default();
        assert!(target(&space, false).is_none());
        let root = std::env::temp_dir();
        let chosen = root.join("离线 工作树");
        space.tabs = vec![root.join("other"), chosen.clone()];
        space.selected = 1;
        assert_eq!(target(&space, false), Some(chosen.as_path()));
        assert!(target(&space, true).is_none());
        space.selected = 2;
        assert!(target(&space, false).is_none());
        space.tabs.push(PathBuf::from("relative"));
        assert!(target(&space, false).is_none());
    }
}
