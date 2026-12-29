//! A successful worktree move changes the root name, not the identity.
//! Keep the physical owner through the first refresh and through a close.
use super::*;
use revgrove_git::watch::normalize;

fn reserved(destination: &Path, tabs: &[Tab], library: &catalog::Catalog) -> bool {
    let target = normalize(destination);
    tabs.iter()
        .any(|tab| !tab.demo && normalize(&tab.path) == target)
        || library.spaces.iter().any(|space| {
            space
                .repos
                .iter()
                .map(|entry| &entry.path)
                .chain(&space.tabs)
                .chain(&space.fixed)
                .any(|p| normalize(p) == target)
        })
}

pub(super) fn check(plan: &Plan, tabs: &[Tab], library: &catalog::Catalog) -> Result<(), String> {
    let Plan::Tree(tree) = plan else {
        return Ok(());
    };
    let Some(source) = tree.source_checkout() else {
        return Ok(());
    };
    if let Some((_, destination)) = tree.relocation()
        && reserved(&destination.root, tabs, library)
    {
        return Err("目标位置已被标签或工作空间条目占用，请先核对原条目或选择全新的目录。".into());
    }
    check_source(source, tabs, library)
}

fn check_source(
    source: &Repository,
    tabs: &[Tab],
    library: &catalog::Catalog,
) -> Result<(), String> {
    let key = normalize(&source.root);
    let mut matches = tabs.iter().filter(|t| !t.demo && normalize(&t.path) == key);
    if let Some(t) = matches.next()
        && (matches.next().is_some() || t.path != source.root || t.rejects(source))
    {
        return Err("源位置的标签与当前工作树身份不一致，请先核对并刷新标签。".into());
    }
    if library.spaces.iter().enumerate().any(|(index, space)| {
        index != library.current
            && (space
                .resume_owners
                .iter()
                .any(|(path, owner)| normalize(path) == key && !owner.matches(source))
                || space
                    .checkouts
                    .binding(&source.root)
                    .is_some_and(|owner| !owner.matches(source)))
    }) {
        return Err("其他工作空间的标签仍绑定源位置的另一工作树，请先核对并关闭旧标签。".into());
    }
    Ok(())
}

impl Shell {
    pub(super) fn finish_checkout_move(&mut self, plan: &WorktreePlan) {
        let Some((source, destination)) = plan.relocation() else {
            return;
        };
        let from = &source.root;
        let to = &destination.root;
        self.dashboard.cancel();
        for space in &mut self.settings.library.spaces {
            space.move_closed(source, &destination);
        }
        self.settings.library.replace(from, to);
        for space in &mut self.settings.library.spaces {
            // The destination was reserved before the approved move.
            if space.tabs.contains(to) {
                space.checkouts.remember(&destination);
                space.resume_owners.insert(
                    to.clone(),
                    crate::open_location::Binding::Known(destination.clone()),
                );
            }
            if let Some(item) = space.repos.iter_mut().find(|item| item.path == *to) {
                item.verified_root = true;
            }
        }
        for record in &mut self.settings.recovery {
            if record.root == *from {
                record.root.clone_from(to);
            }
        }
        for path in &mut self.settings.recent {
            if path == from {
                path.clone_from(to);
            }
        }
        self.settings.recent = catalog::distinct(std::mem::take(&mut self.settings.recent));

        // An in-flight event for the old path must not repopulate the
        // relocated tab. Remove its watch until resolve validates the new root.
        if let Some(t) = self.tabs.iter_mut().find(|t| !t.demo && t.path == *from) {
            let id = t.id;
            self.dashboard.drafts.keep(t);
            t.suspend_checkout(&self.jobs, String::new());
            t.path.clone_from(to);
            t.root_only = true;
            t.offline = Some(crate::open_location::Binding::Known(destination.clone()));
            t.stale = true;
            self.watch.retain(
                &self
                    .tabs
                    .iter()
                    .filter_map(|t| (t.id != id).then_some(t.id))
                    .collect::<Vec<_>>(),
            );
        }
        // Both the active field and any earlier closed draft must pass
        // Bank::take_for's identity check before reaching a composer again.
        self.dashboard.drafts.moved(source, &destination);
        trace(self.startup, "worktree-move-bound");
    }
}

#[cfg(test)]
mod tests {
    use super::{Intent, Operations, Path, PathBuf, Plan, Tab, catalog, check_source, reserved};
    use crate::open_location::{
        Binding,
        companion_tests::{Sample, init},
    };

    #[test]
    fn all_four_row_actions_refuse_a_path_only_preview() {
        let sample = Sample::new();
        let owner = init(&sample.0.join("owner"));
        let path = sample.0.join("linked");
        let cancel = revgrove_git::CancelToken::new();
        let ops = Operations::new(&owner, &cancel);
        for intent in [
            Intent::Move(path.clone()),
            Intent::Remove(path.clone()),
            Intent::Lock(path.clone()),
            Intent::Unlock(path.clone()),
        ] {
            let args = [
                sample.0.join("target").display().to_string(),
                String::new(),
                String::new(),
            ];
            let result = Plan::prepare(&ops, intent, args, None);
            assert!(matches!(result, Err(e) if e.message.contains("未能确认选中的工作树")));
        }
    }

    #[test]
    fn removal_and_move_refuse_another_checkout_bound_to_the_same_path() {
        let sample = Sample::new();
        let old = init(&sample.0.join("原位置"));
        let mut tab = Tab::new(1, old.root.clone(), false);
        tab.offline = Some(Binding::Known(old.clone()));
        let mut book = catalog::Catalog::default();
        assert!(check_source(&old, std::slice::from_ref(&tab), &book).is_ok());
        std::fs::rename(&old.root, sample.0.join("移走")).unwrap();
        let replacement = init(&old.root);
        assert!(!replacement.same_checkout(&old));
        assert!(check_source(&replacement, &[tab], &book).is_err());
        let mut other = catalog::Workspace::default();
        other
            .resume_owners
            .insert(old.root.clone(), Binding::Known(old.clone()));
        book.spaces.push(other);
        assert!(check_source(&replacement, &[], &book).is_err());
        assert!(check_source(&old, &[], &book).is_ok());
    }

    #[test]
    fn a_closed_or_inactive_workspace_destination_cannot_absorb_the_source() {
        let mut library = catalog::Catalog::default();
        let target = PathBuf::from("occupied");
        assert!(!reserved(&target, &[], &library));
        library.spaces.push(catalog::Workspace::default());
        library.spaces[1].ensure(&target).alias = "unrelated".into();
        assert!(reserved(&target, &[], &library));
        #[cfg(windows)]
        assert!(reserved(Path::new("OCCUPIED"), &[], &library));
        assert!(!reserved(Path::new("other"), &[], &library));
    }
}
