//! Resolve the displayed checkout again without activating or registering it.
use super::open_worktree;
use crate::checkout_guard::{CheckoutGuard, RegistrationHold};
use revgrove_git::{CancelToken, Repository, Worktree};
use std::path::PathBuf;

pub(super) struct Verified {
    path: PathBuf,
    target: RegistrationHold,
    owner: Option<RegistrationHold>,
}

pub(super) fn check(
    owner: &Repository,
    expected: &Worktree,
    shown: &CheckoutGuard,
    cancel: &CancelToken,
) -> Option<Verified> {
    if cancel.is_cancelled() {
        return None;
    }
    // A hand-moved directory can leave the original registration intact.
    // Its replacement may even contain the original .git file.
    shown.check().ok()?;
    let source = CheckoutGuard::capture(owner).ok()?;
    let actual = open_worktree::verify(owner, expected, cancel).ok()?;
    if cancel.is_cancelled() || &CheckoutGuard::capture(&actual).ok()? != shown {
        return None;
    }
    // Pin only for the return to the foreground and the path handoff. Never
    // hold the directories across a Git subprocess or a user decision.
    Some(Verified {
        path: actual.root,
        target: shown.hold_for_registration().ok()?,
        owner: if &source == shown {
            None
        } else {
            Some(source.hold_for_registration().ok()?)
        },
    })
}

// Only failures on a still-current card should prompt the user to refresh.
pub(super) fn deliver(
    checked: Option<Verified>,
    cancel: &CancelToken,
    current: bool,
    send: impl FnOnce(PathBuf, Verified),
) -> Result<(), ()> {
    if !current || cancel.is_cancelled() {
        return Ok(());
    }
    let checked = checked.ok_or(())?;
    if let Some(owner) = &checked.owner {
        owner.recheck().map_err(|_| ())?;
    }
    checked.target.recheck().map_err(|_| ())?;
    // Transfer the actual holds to the shell worker, including the interval
    // between queuing the folder and Explorer accepting the request.
    send(checked.path.clone(), checked);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Links, Request, TreeStatus, renew_request};
    use super::*;
    use crate::open_location::companion_tests::{Sample, init};
    use std::{fs, sync::Arc};

    // Two unborn branches in a disposable repository. Moving a directory
    // manually keeps Git's registration unchanged even if the root is new.
    fn registration() -> (Sample, Repository, Worktree) {
        let sample = Sample::new();
        let owner = init(&sample.0.join("main"));
        let root = sample.0.join("中文 工作树");
        let admin = owner.git_dir.join("worktrees/topic");
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(&admin).unwrap();
        fs::write(root.join(".git"), b"gitdir: ../main/.git/worktrees/topic\n").unwrap();
        fs::write(admin.join("commondir"), b"../..\n").unwrap();
        fs::write(admin.join("HEAD"), b"ref: refs/heads/topic\n").unwrap();
        fs::write(
            admin.join("gitdir"),
            format!("{}/.git\n", root.to_string_lossy().replace('\\', "/")),
        )
        .unwrap();
        let cancel = CancelToken::new();
        let expected = owner
            .worktrees(&cancel)
            .unwrap()
            .into_iter()
            .find(|tree| tree.path == root)
            .unwrap();
        (sample, owner, expected)
    }

    fn linked() -> (Sample, Repository, Worktree, Arc<CheckoutGuard>) {
        let (sample, owner, expected) = registration();
        let cancel = CancelToken::new();
        let listed = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let index = listed.iter().position(|row| row == &expected).unwrap();
        let TreeStatus::Ready(_, Some(shown)) =
            TreeStatus::read(&listed, index, &owner.common_dir, &cancel)
        else {
            panic!("expected a ready linked checkout");
        };
        (sample, owner, expected, shown)
    }

    fn unexpected(_: PathBuf, _: Verified) {
        panic!("a rejected or cancelled request must not reach Explorer");
    }

    #[test]
    fn a_late_status_cannot_adopt_a_replacement_between_listing_and_inspection() {
        let (sample, owner, tree) = registration();
        let cancel = CancelToken::new();
        let listed = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let index = listed.iter().position(|row| row == &tree).unwrap();
        let expected = &listed[index];
        let held = sample.0.join("held");
        fs::rename(&tree.path, &held).unwrap();
        fs::create_dir(&tree.path).unwrap();
        fs::rename(held.join(".git"), tree.path.join(".git")).unwrap();
        // Git still sees the original branch, HEAD and registration. No
        // detail was painted or clicked before this worker started.
        assert!(open_worktree::verify(&owner, expected, &cancel).is_ok());
        assert!(listed.verify_open(&owner, expected, &cancel).is_err());
        let status = TreeStatus::read(&listed, index, &owner.common_dir, &cancel);
        if let TreeStatus::Ready(_, Some(shown)) = &status {
            let checked = check(&owner, expected, shown, &cancel);
            let _ = deliver(checked, &cancel, true, unexpected);
        }
        assert!(matches!(status, TreeStatus::Failed(_)));
        assert!(!status.can_open(expected));
    }

    #[test]
    fn an_offline_listing_keeps_missing_distinct_and_needs_refresh_after_reconnect() {
        let (sample, owner, tree) = registration();
        let cancel = CancelToken::new();
        let held = sample.0.join("held");
        fs::rename(&tree.path, &held).unwrap();
        let listed = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let index = listed.iter().position(|row| row.path == tree.path).unwrap();
        let read = || TreeStatus::read(&listed, index, &owner.common_dir, &cancel);
        assert!(listed.root_id(index).is_none());
        assert!(matches!(read(), TreeStatus::Missing));
        fs::rename(&held, &tree.path).unwrap();
        assert!(matches!(read(), TreeStatus::Failed(_)));
        let fresh = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let index = fresh.iter().position(|row| row == &tree).unwrap();
        assert!(matches!(
            TreeStatus::read(&fresh, index, &owner.common_dir, &cancel),
            TreeStatus::Ready(_, Some(_))
        ));
    }

    #[test]
    fn main_checkout_can_reveal_itself_until_the_branch_changes() {
        let sample = Sample::new();
        let owner = init(&sample.0.join("main"));
        let cancel = CancelToken::new();
        let listed = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let tree = listed[0].clone();
        let TreeStatus::Ready(_, Some(shown)) =
            TreeStatus::read(&listed, 0, &owner.common_dir, &cancel)
        else {
            panic!("expected the primary checkout");
        };
        let checked = check(&owner, &tree, &shown, &cancel);
        let mut sent = None;
        deliver(checked, &cancel, true, |path, _| sent = Some(path)).unwrap();
        assert_eq!(sent.as_ref(), Some(&owner.root));
        fs::write(owner.git_dir.join("HEAD"), b"ref: refs/heads/changed\n").unwrap();
        let checked = check(&owner, &tree, &shown, &cancel);
        assert!(deliver(checked, &cancel, true, unexpected).is_err());
    }

    #[test]
    fn matching_checkout_delivers_once_and_releases_the_directory() {
        let (sample, owner, tree, shown) = linked();
        let cancel = CancelToken::new();
        let before = owner.worktrees(&cancel).unwrap();
        let held = sample.0.join("held");
        let checked = check(&owner, &tree, &shown, &cancel);
        let mut paths = Vec::new();
        let mut queued = None;
        deliver(checked, &cancel, true, |path, protection| {
            queued = Some(protection);
            paths.push(path);
        })
        .unwrap();
        assert_eq!(paths, std::slice::from_ref(&tree.path));
        assert_eq!(before, owner.worktrees(&cancel).unwrap());
        let protection = queued.unwrap();
        #[cfg(windows)]
        assert!(fs::rename(&tree.path, &held).is_err());
        std::thread::spawn(move || drop(protection)).join().unwrap();
        fs::rename(&tree.path, held).unwrap();
    }

    #[test]
    fn missing_or_replaced_root_cannot_reuse_the_original_gitfile() {
        let (sample, owner, tree, shown) = linked();
        let cancel = CancelToken::new();
        let listed = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let held = sample.0.join("held");
        fs::rename(&tree.path, &held).unwrap();
        let reject = || {
            assert!(listed.verify_open(&owner, &tree, &cancel).is_err());
            let checked = check(&owner, &tree, &shown, &cancel);
            assert!(deliver(checked, &cancel, true, unexpected).is_err());
        };
        reject();
        let other = init(&tree.path);
        fs::write(other.git_dir.join("HEAD"), b"ref: refs/heads/topic\n").unwrap();
        let other = owner.git().open(&tree.path, &cancel).unwrap();
        assert_eq!(other.branch, tree.branch);
        assert_eq!(other.head, tree.head);
        assert_ne!(other.common_dir, owner.common_dir);
        reject();
        fs::rename(&tree.path, sample.0.join("other")).unwrap();
        fs::create_dir(&tree.path).unwrap();
        fs::rename(held.join(".git"), tree.path.join(".git")).unwrap();
        // Even the exact gitfile, branch, HEAD and registration can match.
        assert!(open_worktree::verify(&owner, &tree, &cancel).is_ok());
        reject();
        fs::rename(tree.path.join(".git"), held.join(".git")).unwrap();
        fs::remove_dir(&tree.path).unwrap();
        fs::rename(&held, &tree.path).unwrap();
        assert!(listed.verify_open(&owner, &tree, &cancel).is_ok());
    }

    #[test]
    fn manager_and_active_git_menu_keep_the_listed_root_and_relative_pointers() {
        let (sample, owner, tree) = registration();
        let cancel = CancelToken::new();
        let listed = || open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let manager = listed().bind_writes(&owner, &cancel, true);
        let index = manager.iter().position(|r| r == &tree).unwrap();
        let shown = manager.selection(index).unwrap();
        assert!(manager.selection(0).is_none());
        assert!(manager.current_write(&owner).is_none());
        let active = owner.git().open(&tree.path, &cancel).unwrap();
        let topology = crate::sidebar::Topology::load(&active, &cancel).unwrap();
        assert_eq!(topology.trees.current_write(&active).as_ref(), Some(shown));

        // A root replaced between Git enumeration and the registration
        // pass must not be adopted, even if its original gitfile was moved.
        let before = listed();
        let held = sample.0.join("原位置");
        fs::rename(&tree.path, &held).unwrap();
        fs::create_dir(&tree.path).unwrap();
        fs::rename(held.join(".git"), tree.path.join(".git")).unwrap();
        assert!(
            before
                .bind_writes(&owner, &cancel, true)
                .selection(index)
                .is_none()
        );
        let refreshed = listed().bind_writes(&owner, &cancel, true);
        assert_ne!(refreshed.selection(index).unwrap(), shown);
        assert!(refreshed.current_write(&active).is_none());
    }

    #[test]
    fn first_open_from_an_occupied_branch_needs_no_status_or_tab_binding() {
        let (_sample, owner, tree) = registration();
        let cancel = CancelToken::new();
        let listed = crate::sidebar::Topology::load(&owner, &cancel)
            .unwrap()
            .trees;
        let links = Links::new(&listed, None);
        let occupied = &listed[links.occupied("topic").unwrap()];
        assert_eq!(occupied, &tree);
        assert!(TreeStatus::Checking.can_open(occupied));
        let actual = listed.verify_open(&owner, occupied, &cancel).unwrap();
        assert_eq!(actual.root, tree.path);
        assert!(
            listed
                .verify_open(&owner, &listed[0], &cancel)
                .unwrap()
                .same_checkout(&owner)
        );
        cancel.cancel();
        assert!(listed.verify_open(&owner, occupied, &cancel).is_err());
    }

    #[test]
    fn unchanged_checkout_still_requires_the_current_registration() {
        let (sample, owner, tree, shown) = linked();
        let cancel = CancelToken::new();
        let listed = open_worktree::TreeList::load(&owner, &cancel).unwrap();
        let admin = owner.git_dir.join("worktrees/topic");
        fs::write(
            admin.join("gitdir"),
            format!(
                "{}/elsewhere/.git\n",
                sample.0.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();
        shown.check().unwrap();
        assert!(listed.verify_open(&owner, &tree, &cancel).is_err());
        let checked = check(&owner, &tree, &shown, &cancel);
        assert!(deliver(checked, &cancel, true, unexpected).is_err());
    }

    #[test]
    fn f5_cancellation_and_leaving_the_detail_discard_even_a_successful_reply() {
        let (sample, owner, tree, shown) = linked();
        let mut next = 0;
        let mut request = Request::default();
        let cancel = request.token.clone();
        let checked = check(&owner, &tree, &shown, &cancel).unwrap();
        deliver(Some(checked), &cancel, false, unexpected).unwrap();
        deliver(None, &cancel, false, unexpected).unwrap();
        // F5 cancels the job even when the same row is selected again.
        let checked = check(&owner, &tree, &shown, &cancel).unwrap();
        renew_request(&mut request, &mut next);
        assert!(cancel.is_cancelled());
        assert!(check(&owner, &tree, &shown, &cancel).is_none());
        deliver(Some(checked), &cancel, true, unexpected).unwrap();
        deliver(None, &cancel, true, unexpected).unwrap();
        fs::rename(&tree.path, sample.0.join("held")).unwrap();
    }

    #[test]
    fn control_file_appearing_after_verification_stops_publication() {
        let (_sample, owner, tree, shown) = linked();
        let cancel = CancelToken::new();
        let checked = check(&owner, &tree, &shown, &cancel).unwrap();
        fs::write(owner.git_dir.join("commondir"), b".\n").unwrap();
        assert!(deliver(Some(checked), &cancel, true, unexpected).is_err());
    }
}
