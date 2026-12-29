use super::{Plan, Range, RegistrationHold, Target, target::inspect};
use crate::{
    Tab,
    open_location::{
        Binding,
        companion_tests::{Sample, init},
    },
    settings::Settings,
};
use revgrove_git::{CancelToken, Git, watch::normalize};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn verified(old: &Path, new: &Path) -> (Target, RegistrationHold) {
    let (target, hold) = inspect(
        &Git::default(),
        old.into(),
        new.into(),
        true,
        &CancelToken::new(),
    )
    .unwrap();
    (target, hold.unwrap())
}

fn setup(dir: &Path) -> (Settings, PathBuf, PathBuf) {
    let old = dir.join("原位置 中文");
    let destination = init(&dir.join("new checkout")).root;
    let mut settings = Settings::for_fixture(&dir.join("session.json")).unwrap();
    let book = &mut settings.library;
    book.add("另一个空间", false).unwrap();
    book.add("仅有目标", false).unwrap();
    for (i, space) in book.spaces.iter_mut().take(2).enumerate() {
        let mut path = old.clone();
        if cfg!(windows) && i == 1 {
            path = PathBuf::from(old.to_string_lossy().to_uppercase().replace('\\', "/"));
        }
        space
            .file(&path, &format!("同名项目 {i}"), &format!("团队 / 组 {i}"))
            .unwrap();
        let item = space.ensure(&path);
        item.verified_root = true;
        item.pinned = true;
        item.bookmark = i as u8 + 2;
        space.remember_closed(&Tab::new(i as u64 + 1, path, false));
        space.remember_closed(&Tab::new(i as u64 + 10, destination.clone(), false));
    }
    book.spaces[2].ensure(&destination).alias = "不应覆盖".into();
    book.spaces[2].set_tabs(vec![destination.clone()], 0);
    settings.recent = vec![old.clone(), dir.join("other"), destination.clone()];
    settings.save().unwrap();
    (settings, old, destination)
}

#[test]
fn all_spaces_keep_their_metadata_without_inheriting_checkout_or_closed_tab_identity() {
    let sample = Sample::new();
    let (mut settings, old, dest) = setup(&sample.0);
    let (target, hold) = verified(&old, &dest);
    let plan = Plan::read(&settings, &[], &target, Range::All, [false; 2]).unwrap();
    assert_eq!(plan.rows.len(), 2);
    assert!(!plan.blocked() && plan.rows.iter().all(|r| r.closed.len() == 2));
    let previous = settings.library.clone();
    plan.publish(&mut settings, &[], [false; 2], &target, &hold, false)
        .unwrap();
    for i in 0..2 {
        let space = &settings.library.spaces[i];
        let mut expected = previous.spaces[i].repos[0].clone();
        expected.path.clone_from(&target.repo.root);
        assert_eq!(space.repos, [expected]);
        assert_eq!(space.groups, previous.spaces[i].groups);
        assert!(space.closed.is_empty() && space.tabs.is_empty() && space.fixed.is_empty());
        assert!(space.resume_owners.is_empty() && space.checkouts.binding(&dest).is_none());
    }
    assert_eq!(settings.library.spaces[2], previous.spaces[2]);
    assert_eq!(
        settings.recent,
        [target.repo.root.clone(), sample.0.join("other")]
    );
    assert!(settings.requires_root(&dest, None));
    let restored = Settings::for_fixture(&sample.0.join("session.json")).unwrap();
    assert_eq!(restored.library, settings.library);
    assert!(!old.exists() && dest.join(".git/HEAD").is_file());
}

#[test]
fn default_only_relinks_one_unopened_path_without_stealing_a_draft_or_another_workspace() {
    let sample = Sample::new();
    let (mut settings, old, dest) = setup(&sample.0);
    let (target, hold) = verified(&old, &dest);
    let mut tabs = vec![Tab::new(15, old.clone(), false)];
    for space in &mut settings.library.spaces[..2] {
        space.set_tabs(vec![old.clone()], 0);
    }
    let untouched = settings.library.spaces[1..].to_vec();
    let recent = settings.recent.clone();
    let read =
        |tabs: &[Tab], range| Plan::read(&settings, tabs, &target, range, [false; 2]).unwrap();
    assert!(read(&tabs, Range::All).blocked());
    tabs[0].problem = "offline".into();
    assert!(read(&tabs, Range::Current).blocked());
    tabs[0].problem.clear();
    tabs[0].visited = 1;
    assert!(read(&tabs, Range::Current).blocked());
    tabs[0].visited = 0;
    let plan = read(&tabs, Range::default());
    assert_eq!(plan.cold, Some((0, 15)));
    assert!(!plan.blocked());
    assert!(
        plan.publish(&mut settings, &tabs, [true, false], &target, &hold, false)
            .is_err()
    );
    plan.publish(&mut settings, &tabs, [false; 2], &target, &hold, false)
        .unwrap();
    assert_eq!(settings.library.active().tabs, std::slice::from_ref(&dest));
    assert_eq!(settings.library.spaces[1..], untouched);
    assert_eq!(settings.recent, recent);
    #[cfg(windows)]
    assert!(
        settings
            .library
            .active()
            .checkouts
            .binding(&dest)
            .unwrap()
            .matches(&target.repo)
    );
}

#[test]
fn closing_a_restored_tab_allows_a_private_relink_without_writing_the_owner_profile() {
    let sample = Sample::new();
    let (mut settings, old, dest) = setup(&sample.0);
    let (target, hold) = verified(&old, &dest);
    let other = sample.0.join("unrelated");
    let space = settings.library.active_mut();
    space.ensure(&other);
    space.set_tabs(vec![old.clone(), other.clone()], 1);
    space.fixed.push(other.clone());
    settings.save().unwrap();
    let path = sample.0.join("session.json");
    let saved = fs::read(&path).unwrap();
    settings.detach();
    let tabs = [Tab::new(32, other.clone(), false)];
    let read = |s: &Settings| Plan::read(s, &tabs, &target, Range::Current, [false; 2]).unwrap();
    assert!(read(&settings).blocked());

    let space = settings.library.active_mut();
    space.remember_closed(&Tab::new(31, old.clone(), false));
    space.remove_tab(&old);
    assert!(space.closed.iter().any(|entry| entry.path == old));
    assert_eq!(space.tabs, std::slice::from_ref(&other));
    assert_eq!(space.selected, 0);
    assert_eq!(space.fixed, std::slice::from_ref(&other));
    assert!(space.get(&old).is_some());
    let plan = read(&settings);
    assert!(!plan.blocked() && plan.cold.is_none());
    plan.publish(&mut settings, &tabs, [false; 2], &target, &hold, true)
        .unwrap();
    assert!(settings.library.active().get(&old).is_none());
    assert!(settings.library.active().get(&dest).is_some());
    assert_eq!(fs::read(path).unwrap(), saved);
}

#[test]
fn every_collision_or_occupied_source_or_destination_blocks_the_entire_set() {
    let sample = Sample::new();
    let (mut settings, old, dest) = setup(&sample.0);
    let (target, hold) = verified(&old, &dest);
    let before = settings.library.clone();
    let file = sample.0.join("session.json");
    let bytes = fs::read(&file).unwrap();
    let first = Plan::read(&settings, &[], &target, Range::All, [false; 2]).unwrap();
    for kind in 0..10 {
        settings.library = before.clone();
        let other = &mut settings.library.spaces[1];
        let mut drafts = [false; 2];
        match kind {
            0 => {
                other.ensure(&dest);
            }
            1 => other.tabs.push(old.clone()),
            2 => other.tabs.push(dest.clone()),
            3 => other.fixed.push(old.clone()),
            4 => other.fixed.push(dest.clone()),
            5 => {
                other
                    .resume_owners
                    .insert(old.clone(), Binding::Stamp("missing".into()));
            }
            6 => {
                other
                    .resume_owners
                    .insert(sample.0.join("alias"), Binding::Known(target.repo.clone()));
            }
            7 => drafts[0] = true,
            8 => drafts[1] = true,
            _ => other.repos.push(other.repos[0].clone()),
        }
        let current = settings.library.clone();
        let blocked = Plan::read(&settings, &[], &target, Range::All, drafts).unwrap();
        assert!(
            blocked.blocked() && !blocked.rows[1].issues.is_empty(),
            "case {kind}"
        );
        for plan in [&first, &blocked] {
            assert!(
                plan.publish(&mut settings, &[], drafts, &target, &hold, false)
                    .is_err()
            );
            assert_eq!(settings.library, current);
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
    }
}

#[test]
fn stale_review_lock_failure_and_late_source_return_leave_session_and_recent_list_unchanged() {
    let sample = Sample::new();
    let (mut settings, old, dest) = setup(&sample.0);
    let (target, hold) = verified(&old, &dest);
    let file = sample.0.join("session.json");
    let bytes = fs::read(&file).unwrap();
    let before = settings.library.clone();
    let recent = settings.recent.clone();
    let plan = Plan::read(&settings, &[], &target, Range::All, [false; 2]).unwrap();
    let publish = |s: &mut Settings| plan.publish(s, &[], [false; 2], &target, &hold, false);
    settings.library.spaces[1].repos[0].alias = "改名".into();
    assert!(publish(&mut settings).is_err());
    settings.library = before.clone();
    let extra = settings.library.add("刚添加的空间", false).unwrap();
    settings.library.spaces[extra].ensure(&old);
    assert!(publish(&mut settings).is_err());
    settings.library = before.clone();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(file.with_extension("lock"))
        .unwrap();
    lock.try_lock().unwrap();
    assert!(publish(&mut settings).is_err());
    assert_eq!(settings.library, before);
    assert_eq!(settings.recent, recent);
    assert_eq!(fs::read(&file).unwrap(), bytes);
    drop(lock);
    fs::create_dir(&old).unwrap();
    assert!(publish(&mut settings).is_err());
    assert_eq!(settings.library, before);
    assert_eq!(settings.recent, recent);
    assert_eq!(fs::read(&file).unwrap(), bytes);
}

#[test]
fn drafts_match_by_original_spelling_or_physical_root_even_after_their_tab_closes() {
    let sample = Sample::new();
    let source = init(&sample.0.join("from"));
    let target = init(&sample.0.join("to"));
    let elsewhere = init(&sample.0.join("separate"));
    let (proposal, _hold) = verified(&source.root, &target.root);
    let alias = sample.0.join("another spelling");
    assert!(proposal.draft_matches(&source.root, None, true));
    assert!(proposal.draft_matches(&target.root, None, false));
    assert!(proposal.draft_matches(&alias, Some(&source), true));
    assert!(proposal.draft_matches(&alias, Some(&target), false));
    assert!(!proposal.draft_matches(&alias, Some(&source), false));
    assert!(!proposal.draft_matches(&alias, Some(&elsewhere), true));
    assert!(!proposal.draft_matches(&alias, Some(&elsewhere), false));
}

#[test]
fn reject_identical_roots_descendants_and_a_late_change_to_head() {
    let sample = Sample::new();
    let (mut settings, old, dest) = setup(&sample.0);
    let git = Git::default();
    let token = CancelToken::new();
    assert!(inspect(&git, dest.clone(), dest.clone(), false, &token).is_err());
    let sub = dest.join("sub");
    fs::create_dir(&sub).unwrap();
    assert!(inspect(&git, old.clone(), sub, false, &token).is_err());
    let (first, none) = inspect(&git, old.clone(), dest.clone(), false, &token).unwrap();
    assert!(none.is_none() && !first.source_present());
    let (target, hold) = verified(&old, &dest);
    assert!(first == target && normalize(&target.repo.root) == normalize(&dest));
    let plan = Plan::read(&settings, &[], &target, Range::All, [false; 2]).unwrap();
    let before = settings.library.clone();
    fs::write(dest.join(".git/HEAD"), b"ref: refs/heads/other-branch\n").unwrap();
    assert!(
        plan.publish(&mut settings, &[], [false; 2], &target, &hold, false)
            .is_err()
    );
    assert_eq!(settings.library, before);
}
