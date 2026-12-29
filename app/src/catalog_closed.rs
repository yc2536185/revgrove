//! Recently closed tabs belong to one workspace and one process.
//! Reopening is a request for the original checkout, unlike Open Folder.
use super::Workspace;
use crate::{Tab, open_location::Binding};
use revgrove_git::{Repository, watch::normalize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClosedTab {
    pub id: u64,
    pub path: PathBuf,
    pub owner: Option<Binding>,
    pub root_only: bool,
}

impl Workspace {
    pub(crate) fn remember_closed(&mut self, tab: &Tab) {
        if tab.demo {
            return;
        }
        let owner = tab.binding();
        self.forget_closed(&tab.path);
        self.closed.push_front(ClosedTab {
            id: tab.id,
            root_only: tab.root_only || owner.is_some(),
            path: tab.path.clone(),
            owner,
        });
        self.closed.truncate(16);
    }

    pub(crate) fn forget_closed(&mut self, path: &Path) {
        if !self.closed.is_empty() {
            let path = normalize(path);
            self.closed.retain(|it| normalize(&it.path) != path);
        }
    }

    pub(crate) fn take_closed(&mut self, id: u64) -> Option<ClosedTab> {
        let at = self.closed.iter().position(|it| it.id == id)?;
        self.closed.remove(at)
    }

    // Only the verified Git move can carry an owner to another path.
    // An explicit catalog relink must not move the closed tab's identity.
    pub(crate) fn move_closed(&mut self, from: &Repository, to: &Repository) {
        self.forget_closed(&to.root);
        let source = normalize(&from.root);
        self.closed.retain_mut(|it| {
            if normalize(&it.path) != source {
                return true;
            }
            if !it.owner.as_ref().is_some_and(|owner| owner.matches(from)) {
                return false;
            }
            it.path.clone_from(&to.root);
            it.owner = Some(Binding::Known(to.clone()));
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;

    #[test]
    fn close_order_rejects_an_old_row_and_never_crosses_workspaces_or_exports() {
        let mut catalog = Catalog::default();
        let original = PathBuf::from("nested");
        let mut first = Tab::new(1, original.clone(), false);
        first.offline = Some(Binding::Fingerprint("a".repeat(64)));
        catalog.active_mut().remember_closed(&first);
        let second = Tab::new(2, "other".into(), false);
        catalog.active_mut().remember_closed(&second);
        first.id = 3;
        catalog.active_mut().remember_closed(&first);
        catalog
            .active_mut()
            .remember_closed(&Tab::new(4, "demo".into(), true));
        assert_eq!(catalog.active().closed.len(), 2);
        assert!(catalog.active_mut().take_closed(1).is_none());
        assert_eq!(catalog.active().closed.front().unwrap().id, 3);
        let copy = catalog.add("copy", true).unwrap();
        let empty = catalog.add("new", false).unwrap();
        assert!(catalog.spaces[copy].closed.is_empty());
        assert!(catalog.spaces[empty].closed.is_empty());
        catalog.rename("renamed").unwrap();
        let encoded = serde_json::to_string(&catalog).unwrap();
        assert!(!encoded.contains("nested"));
        assert!(!encoded.contains("closed"));
        let ticket = catalog.active_mut().take_closed(3).unwrap();
        assert_eq!(ticket.path, original);
        assert_eq!(ticket.owner, first.offline);
        assert!(ticket.root_only);
        catalog.active_mut().forget(Path::new("other"));
        assert!(catalog.active().closed.is_empty());
    }

    #[test]
    fn reopening_a_checkout_carries_the_verified_owner_across_a_move_and_rejects_a_replacement() {
        use crate::open_location::companion_tests::{Sample, init};
        use revgrove_git::{CancelToken, Git};
        let fixture = Sample::new();
        let prior = fixture.0.join("source");
        let target = fixture.0.join("destination");
        let old = init(&prior);
        let mut tab = Tab::new(7, old.root.clone(), false);
        tab.repo = Some(old.clone());
        let mut space = Workspace::default();
        space.remember_closed(&tab);
        let mut stale = space.clone();
        stale.closed.front_mut().unwrap().owner = Some(Binding::Fingerprint("a".repeat(64)));
        std::fs::rename(&prior, &target).unwrap();
        let moved = Git::default().open(&target, &CancelToken::new()).unwrap();
        space.move_closed(&old, &moved);
        space.replace(&old.root, &moved.root);
        stale.move_closed(&old, &moved);
        assert!(stale.closed.is_empty());
        let entry = space.take_closed(7).unwrap();
        assert_eq!(entry.path, moved.root);
        let owner = entry.owner.unwrap();
        assert!(owner.matches(&moved));
        // The name is reused by an entirely different repository.
        std::fs::rename(&target, &prior).unwrap();
        let replacement = init(&target);
        assert!(!owner.matches(&replacement));
        #[cfg(windows)]
        {
            space.checkouts.reopen(&entry.path, &owner);
            let waiting = space.checkouts.binding(&entry.path).unwrap();
            assert!(waiting.matches(&moved));
            assert!(!waiting.matches(&replacement));
            space.checkouts.forget(&entry.path);
            assert!(space.checkouts.binding(&entry.path).is_none());
            space.checkouts.reopen(&entry.path, &waiting);
            assert_eq!(
                space.checkouts.binding(&entry.path).as_ref(),
                Some(&waiting)
            );
        }
    }

    #[test]
    fn closed_list_is_bounded_and_excludes_live_and_relinked_paths() {
        let mut space = Workspace::default();
        for id in 0..24 {
            space.remember_closed(&Tab::new(id, format!("test-{id}").into(), false));
        }
        assert_eq!(space.closed.len(), 16);
        assert_eq!(space.closed.back().unwrap().id, 8);
        space.set_tabs(vec![PathBuf::from("test-23")], 0);
        assert_eq!(space.closed.front().unwrap().id, 22);
        space.replace(Path::new("test-22"), Path::new("test-2"));
        assert_eq!(space.closed.front().unwrap().id, 21);
        assert_eq!(space.take_closed(10).unwrap().id, 10);
        assert_eq!(space.closed.front().unwrap().id, 21);
    }
}
