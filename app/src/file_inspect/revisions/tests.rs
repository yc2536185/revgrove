use super::{
    Arc, AtomicBool, Body, Change, Control, Data, DiffDocument, DiffOptions, DiffTarget,
    FileHistoryPage, Instant, Loaded, Mode, Progress, Reading, Rows, Scope, Tab,
};
use revgrove_git::FileHistoryEntry;
use std::rc::Rc;
use std::sync::atomic::Ordering;

fn ordinary_history() -> Tab {
    let mut tab = listing();
    tab.show_local = false;
    tab.selected = Some(0);
    tab.target = Some(DiffTarget::Commit("f".repeat(40)));
    tab.files.insert(
        0,
        Change {
            path: "unrelated.rs".into(),
            old_path: None,
            index: 'M',
            worktree: ' ',
        },
    );
    tab.file = Some(1);
    tab
}

fn text_result() -> Loaded {
    Loaded {
        details: [None, None],
        body: Body::Text(Arc::new(DiffDocument::parse(
            b"@@ -1 +1 @@\n-old\n+new\n".to_vec(),
        ))),
    }
}

#[test]
fn reader_inputs_pass_refresh_but_keep_navigation_during_revision_reloads() {
    use crate::diff_view::reader_field_keeps_key;

    for ctrl in [true, false] {
        assert!(!reader_field_keeps_key(ctrl, "f5"));
        for key in ["enter", "up", "down", "home", "end", "c"] {
            assert!(reader_field_keeps_key(ctrl, key));
        }
    }
    for key in ["f", "o", "w", "tab"] {
        assert!(reader_field_keeps_key(false, key));
        assert!(!reader_field_keeps_key(true, key));
    }
}

#[test]
fn refresh_forgets_pair_documents_and_remembers_the_original_nonfirst_file() {
    for state in [
        None,
        Some(text_result()),
        Some(Loaded {
            details: [None, None],
            body: Body::Bytes(crate::paged_view::Loaded::revision_test_page()),
        }),
    ] {
        let mut tab = ordinary_history();
        let ends = open(&mut tab);
        let key = tab.key(Scope::File);
        let cancel = tab.requests[Scope::File as usize].token.clone();
        if let Some(loaded) = state {
            tab.install_revision_pair(Ok(loaded), false, Instant::now());
        }
        assert!(tab.exit_revisions_for_reload());
        assert!(cancel.is_cancelled());
        assert_ne!(tab.key(Scope::File), key);
        assert!(tab.patch.is_none() && tab.paged.is_none() && tab.inspecting.is_none());
        assert!(
            !tab.comparing_file_revisions() && !tab.accepts_revision_read(key, &ends, tab.options)
        );
        assert_eq!(tab.resume_file.as_ref(), Some(&tab.files[1].path));
        assert_eq!(tab.selected, Some(0));
        assert!(!tab.exit_revisions_for_reload());
    }
}

#[test]
fn non_text_responses_drop_hidden_find_and_jump_fields_and_cancel_their_requests() {
    for jump in [false, true] {
        for response in [
            Ok(Loaded {
                details: [None, None],
                body: Body::Bytes(crate::paged_view::Loaded::revision_test_page()),
            }),
            Ok(Loaded {
                details: [None, None],
                body: Body::Identical,
            }),
            Err("missing object".to_owned()),
        ] {
            let mut tab = ordinary_history();
            open(&mut tab);
            tab.install_revision_pair(Ok(text_result()), false, Instant::now());
            let prior = tab.diff.pending_revision_field(jump);
            assert!(tab.visible_revision_field());
            assert!(!tab.revision_escape_returns(true));
            tab.reset_revision_document();
            assert!(prior.load(Ordering::Relaxed));
            let token = tab.diff.pending_revision_field(jump);
            assert!(!tab.visible_revision_field());
            tab.install_revision_pair(response, false, Instant::now());
            assert!(token.load(Ordering::Relaxed));
            assert!(!tab.diff.has_field());
            assert!(tab.revision_escape_returns(true) && tab.revision_escape_returns(false));
            assert!(tab.preview_locked());
        }
    }
}

#[test]
fn same_commit_details_replace_the_comparison_before_changing_keyboard_mode() {
    let (jobs, _events) = crate::Jobs::new();
    let mut tab = ordinary_history();
    let ends = open(&mut tab);
    let key = tab.key(Scope::File);
    tab.install_revision_pair(Ok(text_result()), false, Instant::now());
    assert!(!tab.showing_commit_details());
    tab.show_details(true, &jobs);
    assert!(tab.showing_commit_details());
    assert!(!tab.comparing_file_revisions() && !tab.accepts_revision_read(key, &ends, tab.options));
    assert!(tab.metadata.deferred_files && tab.patch.is_none());
    assert_eq!(tab.resume_file.as_ref(), Some(&tab.files[1].path));
    tab.show_details(false, &jobs);
    assert!(!tab.showing_commit_details() && !tab.metadata.deferred_files);
    assert!(tab.patch.is_none() && tab.inspector.revision_a.is_none());
}

fn listing() -> Tab {
    let entries = ["after.st", "after.st", "before.st"]
        .into_iter()
        .enumerate()
        .map(|(index, name)| FileHistoryEntry {
            id: format!("{:040x}", index + 1),
            parents: vec![],
            author: String::new(),
            email: String::new(),
            timestamp: 0,
            subject: "sample".into(),
            path: name.into(),
            previous_path: (index == 1).then(|| "before.st".into()),
            kind: ['M', 'R', 'A'][index],
            similarity: (index == 1).then_some(100),
        })
        .collect();
    let mut tab = Tab {
        id: 19,
        file: Some(0),
        files: vec![Change {
            path: "after.st".into(),
            old_path: None,
            index: ' ',
            worktree: 'M',
        }],
        target: Some(DiffTarget::Worktree),
        show_local: true,
        inspecting: Some(false),
        inspected: Rows(Some(Arc::new(Data::History(FileHistoryPage {
            entries,
            has_more: false,
        })))),
        ..Default::default()
    };
    tab.inspector.query = "sample".into();
    tab.inspector.source_can_blame = true;
    tab.inspector.filtered = Some(Arc::from([0, 2]));
    tab
}

fn open(tab: &mut Tab) -> Reading {
    assert_eq!(tab.choose_revision(1, 2), Some("file-revisions-pin"));
    assert_eq!(tab.choose_revision(0, 0), Some("file-revisions-open"));
    tab.reset_revision_document();
    tab.inspector.comparison.as_ref().unwrap().target.clone()
}

#[test]
fn pair_patch_requires_both_current_objects_even_when_the_reader_shows_no_changes() {
    let mut tab = ordinary_history();
    let Reading::Pair(ends) = open(&mut tab) else {
        unreachable!()
    };
    assert!(tab.file_pair_endpoints().is_none());
    let details = std::array::from_fn(|i| {
        Some(super::Blob {
            commit: ends[i].commit.clone(),
            oid: "b".repeat(40),
            mode: if i == 0 { "100644" } else { "100755" }.into(),
            size: 22,
            lfs: false,
        })
    });
    tab.install_revision_pair(
        Ok(Loaded {
            details,
            body: Body::Identical,
        }),
        false,
        Instant::now(),
    );
    let [a, b] = tab.file_pair_endpoints().unwrap();
    assert_eq!(a.revision, ends[0]);
    assert_eq!(b.revision, ends[1]);
    assert_ne!(a.revision.path, b.revision.path);
    assert_ne!(a.mode, b.mode);
    tab.options.ignore_whitespace = true;
    tab.options.ignore_cr_at_eol = true;
    assert_eq!(tab.file_pair_endpoints().unwrap(), [a.clone(), b.clone()]);
    assert!(
        tab.inspector
            .comparison
            .as_mut()
            .unwrap()
            .target
            .change(Control::Swap)
    );
    assert!(tab.file_pair_endpoints().is_none());
    tab.inspector
        .comparison
        .as_mut()
        .unwrap()
        .details
        .swap(0, 1);
    assert_eq!(tab.file_pair_endpoints().unwrap(), [b, a]);
    tab.inspector.comparison.as_mut().unwrap().details[0] = None;
    assert!(tab.file_pair_endpoints().is_none());
    if let Reading::Pair(ends) = &mut tab.inspector.comparison.as_mut().unwrap().target {
        ends[0].deleted = true;
    }
    let absent = &tab.file_pair_endpoints().unwrap()[0];
    assert!(absent.revision.deleted && absent.oid.is_none() && absent.mode.is_none());
    tab.stale = true;
    assert!(tab.file_pair_endpoints().is_none());
    tab.stale = false;
    tab.inspector.comparison.as_mut().unwrap().progress = Progress::Failed(String::new());
    assert!(tab.file_pair_endpoints().is_none());
}

#[test]
fn single_file_reader_never_exposes_a_pair_export_source() {
    let mut tab = ordinary_history();
    tab.open_single_revision(1, 2).unwrap();
    tab.install_revision_pair(Ok(text_result()), false, Instant::now());
    assert!(tab.file_pair_endpoints().is_none());
}

#[test]
fn pair_export_rejects_missing_equal_and_partial_snapshots_but_keeps_a_rename() {
    let mut tab = listing();
    let Reading::Pair(ends) = open(&mut tab) else {
        unreachable!()
    };
    let pair = tab.inspector.comparison.as_mut().unwrap();
    assert!(pair.patch_problem().is_some());
    pair.details = std::array::from_fn(|i| {
        Some(super::Blob {
            commit: ends[i].commit.clone(),
            oid: "c".repeat(40),
            mode: "100644".into(),
            size: 0,
            lfs: false,
        })
    });
    assert!(pair.patch_problem().is_none());
    if let Reading::Pair(ends) = &mut pair.target {
        ends[1].path = ends[0].path.clone();
    }
    assert!(pair.patch_problem().is_some());
    pair.details[1].as_mut().unwrap().mode = "100755".into();
    assert!(pair.patch_problem().is_none());
    pair.details[0].as_mut().unwrap().size = revgrove_git::PREVIEW_LIMIT + 1;
    assert!(pair.patch_problem().is_some());
}

#[test]
fn returning_restores_filtered_history_and_scroll_but_never_a_write_selection() {
    let mut tab = listing();
    let scroll = tab.inspect_scroll.clone();
    let rows = tab.inspected.0.clone().unwrap();
    let filtered = tab.inspector.filtered.clone().unwrap();
    tab.line = Some(5);
    tab.anchor = Some(5);
    tab.file_view = Some(Default::default());
    let ends = open(&mut tab);
    let Reading::Pair(ends) = ends else {
        panic!("expected comparison")
    };
    assert!(tab.line.is_none() && tab.anchor.is_none() && tab.file_view.is_none());
    assert_eq!(ends[0].path.to_str(), Some("before.st"));
    assert_eq!(ends[1].path.to_str(), Some("after.st"));
    assert_eq!(tab.file_revision_path(), Some(ends[1].path.as_path()));
    let doc = DiffDocument::parse(
        b"diff --git a/f b/f\nindex abc..def 100644\n--- a/f\n+++ b/f\n@@ -1 +1 @@\n-a\n+b\n"
            .to_vec(),
    );
    assert!(doc.issues().is_empty());
    tab.install_revision_pair(
        Ok(Loaded {
            details: [None, None],
            body: Body::Text(Arc::new(doc)),
        }),
        false,
        Instant::now(),
    );
    tab.line = Some(6);
    tab.anchor = Some(6);
    assert!(tab.preview_locked() && tab.window_target().is_none());
    assert!(tab.selection().is_none());
    assert!(tab.partial_choices().lines.is_none() && tab.partial_choices().hunk.is_none());
    tab.leave_revision_pair();
    assert_eq!(tab.inspecting, Some(false));
    assert!(tab.line.is_none() && tab.anchor.is_none() && tab.patch.is_none());
    assert!(tab.file_view.is_none());
    assert!(Arc::ptr_eq(&rows, tab.inspected.0.as_ref().unwrap()));
    assert!(Arc::ptr_eq(
        &filtered,
        tab.inspector.filtered.as_ref().unwrap()
    ));
    assert!(Rc::ptr_eq(&scroll.0, &tab.inspect_scroll.0));
    assert_eq!(tab.inspector.cursor, Some(0));
    assert_eq!(tab.inspector.query, "sample");
    assert_eq!(tab.inspector.revision_a.as_ref(), Some(&ends[0]));
}

#[test]
fn file_menu_history_preserves_the_list_but_blame_reads_the_original_file() {
    let (jobs, _events) = crate::Jobs::new();
    for mut tab in [listing(), ordinary_history()] {
        let index = tab.file;
        let original = tab.target.clone();
        let rows = tab.inspected.0.clone().unwrap();
        let ends = open(&mut tab);
        tab.inspect(false, &jobs);
        assert_eq!(tab.inspecting, Some(false));
        assert!(Arc::ptr_eq(&rows, tab.inspected.0.as_ref().unwrap()));
        let Reading::Pair(pair) = &ends else {
            panic!("expected comparison")
        };
        assert_eq!(tab.inspector.revision_a.as_ref(), Some(&pair[0]));

        assert_eq!(tab.choose_revision(0, 0), Some("file-revisions-open"));
        tab.reset_revision_document();
        tab.install_revision_pair(Ok(text_result()), false, Instant::now());
        let cancel = tab.requests[Scope::File as usize].token.clone();
        let key = tab.key(Scope::File);
        tab.line = Some(2);
        tab.anchor = Some(2);
        tab.inspect(true, &jobs);
        assert!(cancel.is_cancelled() && !tab.accepts_revision_read(key, &ends, tab.options));
        assert_eq!(tab.file, index);
        assert_eq!(tab.target, original);
        assert_eq!(tab.inspecting, Some(true));
        assert!(tab.inspected.0.is_none() && tab.inspector.revision_a.is_none());
        assert!(tab.patch.is_none() && tab.paged.is_none() && tab.preview_locked());
        assert!(tab.line.is_none() && tab.anchor.is_none() && tab.file_view.is_none());
    }
}

#[test]
fn history_retains_the_original_pager_exclusion_after_a_text_comparison() {
    let (jobs, _events) = crate::Jobs::new();
    let mut tab = ordinary_history();
    let rows = tab.inspected.clone();
    tab.inspecting = None;
    tab.paged = Some(crate::paged_view::State::new(
        crate::paged_view::Loaded::revision_test_page(),
    ));
    assert!(!tab.file_allows_blame());
    tab.inspect(false, &jobs);
    tab.inspected = rows;
    tab.inspector.filtered = Some(Arc::from([0, 2]));
    open(&mut tab);
    tab.install_revision_pair(Ok(text_result()), false, Instant::now());
    assert!(tab.paged.is_none() && !tab.file_allows_blame());
    tab.leave_revision_pair();
    assert!(!tab.file_allows_blame());
    tab.inspect(true, &jobs);
    assert_eq!(tab.inspecting, Some(false));
    assert!(tab.inspector.revision_a.is_some());
    tab.clear_patch();
    assert!(!tab.file_allows_blame());
}

#[test]
fn early_history_does_not_infer_text_from_a_cancelled_preview_or_a_historical_patch() {
    let (jobs, _events) = crate::Jobs::new();
    let mut tab = ordinary_history();
    let rows = tab.inspected.clone();
    tab.inspecting = None;
    tab.inspector = Default::default();
    let original = tab.requests[Scope::File as usize].token.clone();
    assert!(!tab.file_allows_blame());
    tab.inspect(false, &jobs);
    assert!(original.is_cancelled() && !tab.file_allows_blame());
    tab.inspected = rows;
    tab.inspector.filtered = Some(Arc::from([0, 2]));
    open(&mut tab);
    tab.install_revision_pair(Ok(text_result()), false, Instant::now());
    assert!(tab.patch.is_some() && !tab.file_allows_blame());
    tab.inspect(true, &jobs);
    assert!(tab.comparing_file_revisions());
    tab.leave_revision_pair();
    assert!(!tab.file_allows_blame());
    tab.clear_patch();
    tab.file = Some(0);
    assert!(!tab.file_allows_blame());
    tab.patch = Some(Arc::new(DiffDocument::parse(
        b"@@ -1 +1 @@\n-a\n+b\n".to_vec(),
    )));
    assert!(tab.file_allows_blame());
}

#[test]
fn a_paged_single_revision_does_not_disable_blame_of_the_original_text_file() {
    let (jobs, _events) = crate::Jobs::new();
    let mut tab = ordinary_history();
    let original = (tab.target.clone(), tab.file);
    let rows = tab.inspected.clone();
    tab.inspecting = None;
    tab.inspector = Default::default();
    tab.patch = Some(Arc::new(DiffDocument::parse(
        b"@@ -1 +1 @@\n-a\n+b\n".to_vec(),
    )));
    tab.inspect(false, &jobs);
    tab.inspected = rows;
    tab.open_single_revision(2, 2).unwrap();
    tab.reset_revision_document();
    tab.install_revision_pair(
        Ok(Loaded {
            details: [None, None],
            body: Body::Bytes(crate::paged_view::Loaded::revision_test_page()),
        }),
        false,
        Instant::now(),
    );
    assert!(tab.paged.is_some() && tab.file_allows_blame() && tab.preview_locked());
    tab.inspect(true, &jobs);
    assert_eq!(tab.inspecting, Some(true));
    assert!(!tab.comparing_file_revisions() && tab.paged.is_none());
    assert_eq!((tab.target.clone(), tab.file), original);
}

#[test]
fn stale_history_controls_expire_even_when_returning_to_the_same_rows() {
    use super::InspectionOwner;

    let mut tab = ordinary_history();
    let shown = InspectionOwner::new(&tab);
    let rows = tab.inspected.0.clone().unwrap();
    assert!(shown.matches(&tab));
    tab.history_only = true;
    assert!(!shown.matches(&tab));
    tab.history_only = false;
    tab.detail_open = true;
    assert!(!shown.matches(&tab));
    tab.detail_open = false;
    open(&mut tab);
    assert!(!shown.matches(&tab));
    tab.leave_revision_pair();
    assert!(Arc::ptr_eq(&rows, tab.inspected.0.as_ref().unwrap()));
    assert!(!shown.matches(&tab));
    let returned = InspectionOwner::new(&tab);
    assert!(returned.matches(&tab));
    tab.visited += 1;
    assert!(!returned.matches(&tab));
    let revisited = InspectionOwner::new(&tab);
    tab.requests[Scope::File as usize].next();
    assert!(!revisited.matches(&tab));
}

#[test]
fn stale_filtered_rows_and_blame_cannot_become_endpoints() {
    let mut tab = listing();
    assert!(tab.choose_revision(1, 1).is_none());
    tab.inspector.pending = Some(Arc::new(AtomicBool::new(false)));
    assert!(tab.choose_revision(1, 2).is_none());
    tab.inspector.cancel();
    tab.inspecting = Some(true);
    assert!(tab.choose_revision(1, 2).is_none());
    tab.inspecting = Some(false);
    assert_eq!(tab.choose_revision(1, 2), Some("file-revisions-pin"));
    assert_eq!(tab.choose_revision(1, 2), Some("file-revisions-clear"));
    assert!(tab.inspector.revision_a.is_none());
    assert!(!tab.comparing_file_revisions());
}

#[test]
fn a_revision_image_is_read_only_and_its_pixels_are_released_before_a_warm_restore() {
    use crate::open_location::companion_tests::{Sample, init};
    use ::image::{DynamicImage, ImageFormat, RgbaImage};
    use revgrove_git::{CancelToken, PreviewContent, PreviewFile, PreviewPair, PreviewSource};
    let fixture = Sample::new();
    let repo = init(&fixture.0.join("history"));
    let mut tab = listing();
    let target = open(&mut tab);
    let Reading::Pair([old, new]) = &target else {
        unreachable!()
    };
    let generate = |version: &super::FileRevision, color: u8| {
        let mut cursor = std::io::Cursor::new(Vec::new());
        let raw = RgbaImage::from_pixel(3, 2, ::image::Rgba([color, 123, 44, 202]));
        DynamicImage::ImageRgba8(raw)
            .write_to(&mut cursor, ImageFormat::Png)
            .unwrap();
        let bytes = cursor.into_inner();
        PreviewFile {
            source: PreviewSource::Tree(version.commit.clone()),
            path: version.path.clone(),
            mode: Some("100644".into()),
            oid: Some(format!("{color:040x}")),
            size: bytes.len() as u64,
            content: PreviewContent::Bytes(bytes),
        }
    };
    let image = || {
        let pair = PreviewPair {
            old: Some(generate(old, 64)),
            new: Some(generate(new, 94)),
        };
        assert!(crate::image_diff::historical_picture(&pair));
        let cancel = CancelToken::new();
        let body = super::picture(&repo, pair, false, &cancel).unwrap();
        assert!(matches!(body, Body::Image(_)));
        Ok(Loaded {
            details: [None, None],
            body,
        })
    };
    tab.install_revision_pair(image(), false, Instant::now());
    assert!(tab.comparing_file_revisions() && tab.media.is_some());
    assert!(tab.file_allows_blame());
    assert!(tab.patch.is_none() && tab.paged.is_none());
    assert!(tab.partial_choices().lines.is_none() && tab.partial_choices().hunk.is_none());
    assert_eq!(tab.suspend_image(), 3 * 2 * 4 * 3);
    assert!(tab.media.is_none() && tab.resume_image.is_some());
    assert_eq!(tab.inspector.comparison.as_ref().unwrap().target, target);
    tab.install_revision_pair(image(), false, Instant::now());
    assert!(tab.resume_image.is_none() && tab.media.is_some());
    tab.leave_revision_pair();
    assert_eq!(tab.inspecting, Some(false));
    assert!(tab.media.is_none() && tab.resume_image.is_none());
    assert!(!tab.comparing_file_revisions());
}

#[test]
fn revision_responses_are_consumed_once_by_the_same_live_file_in_the_same_checkout() {
    use crate::open_location::companion_tests::{Sample, init};
    let sample = Sample::new();
    let first = init(&sample.0.join("owner"));
    let other = init(&sample.0.join("other"));
    let mut tab = listing();
    tab.repo = Some(first.clone());
    let target = open(&mut tab);
    let key = tab.key(Scope::File);
    let options = tab.options;
    let response = |repo| super::RevisionResult {
        repo,
        target: target.clone(),
        options,
        result: Ok(text_result()),
        as_bytes: false,
    };
    let now = Instant::now();
    assert!(!tab.receive_revision(key, response(other), false, now));
    assert!(tab.patch.is_none());
    assert!(tab.receive_revision(key, response(first.clone()), false, now));
    assert!(tab.patch.is_some());
    assert!(!tab.receive_revision(key, response(first.clone()), false, now));
    tab.leave_revision_pair();
    assert!(!tab.receive_revision(key, response(first), false, now));
    assert!(tab.patch.is_none());
}

#[test]
fn rapid_swaps_and_file_changes_invalidate_even_a_matching_late_result() {
    let mut tab = listing();
    let ends = open(&mut tab);
    let initial = tab.key(Scope::File);
    let cancel = tab.requests[Scope::File as usize].token.clone();
    let options = DiffOptions::default();
    assert!(tab.accepts_revision_read(initial, &ends, options));
    let mut other = listing();
    other.id += 1;
    open(&mut other);
    assert!(!other.accepts_revision_read(initial, &ends, options));
    for _ in 0..2 {
        assert!(
            tab.inspector
                .comparison
                .as_mut()
                .unwrap()
                .target
                .change(Control::Swap)
        );
        tab.reset_revision_document();
        assert!(!tab.accepts_revision_read(initial, &ends, options));
    }
    assert!(cancel.is_cancelled());
    let latest = tab.key(Scope::File);
    assert!(tab.accepts_revision_read(latest, &ends, options));
    tab.options.ignore_whitespace = true;
    assert!(!tab.accepts_revision_read(latest, &ends, options));
    tab.options = options;
    tab.leave_revision_pair();
    assert!(!tab.accepts_revision_read(latest, &ends, options));
    assert_eq!(tab.choose_revision(0, 0), Some("file-revisions-open"));
    tab.reset_revision_document();
    let next = tab.key(Scope::File);
    tab.clear_patch();
    assert!(!tab.accepts_revision_read(next, &ends, options));
    assert!(!tab.comparing_file_revisions() && tab.inspector.revision_a.is_none());
}

#[test]
fn absent_destination_uses_old_language_and_errors_leave_a_safe_way_back() {
    let mut tab = listing();
    open(&mut tab);
    let Reading::Pair(current) = &mut tab.inspector.comparison.as_mut().unwrap().target else {
        panic!("expected comparison");
    };
    current[1].deleted = true;
    assert_eq!(
        tab.file_revision_path(),
        Some(std::path::Path::new("before.st"))
    );
    tab.install_revision_pair(Err("missing object".into()), false, Instant::now());
    assert!(matches!(
        &tab.inspector.comparison.as_ref().unwrap().progress,
        Progress::Failed(_)
    ));
    assert!(tab.preview_locked() && tab.patch.is_none() && tab.paged.is_none());
    tab.leave_revision_pair();
    assert_eq!(tab.inspecting, Some(false));
    assert_eq!(tab.inspector.query, "sample");
}

#[test]
fn single_revision_modes_reject_stale_content_and_preserve_the_pinned_list() {
    let mut tab = ordinary_history();
    let original = (tab.selected, tab.file, tab.target.clone());
    let rows = tab.inspected.0.clone().unwrap();
    let scroll = tab.inspect_scroll.clone();
    assert!(tab.open_single_revision(1, 1).is_none());
    assert_eq!(tab.choose_revision(0, 0), Some("file-revisions-pin"));
    let pin = tab.inspector.revision_a.clone();
    tab.open_single_revision(1, 2).unwrap();
    tab.reset_revision_document();
    let file = tab.inspector.comparison.as_ref().unwrap().target.clone();
    let file_key = tab.key(Scope::File);
    let token = tab.requests[Scope::File as usize].token.clone();
    assert!(tab.reading_revision_file() && tab.preview_locked() && tab.window_target().is_none());
    assert_eq!(
        tab.file_revision_path(),
        Some(std::path::Path::new("before.st"))
    );
    assert!(tab.accepts_revision_read(file_key, &file, tab.options));
    let mut wrong = file.clone();
    let Reading::Single { entry, .. } = &mut wrong else {
        panic!("expected single")
    };
    Arc::make_mut(entry).id = "d".repeat(40);
    assert!(!tab.accepts_revision_read(file_key, &wrong, tab.options));
    let mut wrong = file.clone();
    let Reading::Single { entry, .. } = &mut wrong else {
        panic!("expected single")
    };
    Arc::make_mut(entry).path = "after.st".into();
    assert!(!tab.accepts_revision_read(file_key, &wrong, tab.options));
    tab.install_revision_pair(
        Ok(Loaded {
            details: [None, None],
            body: Body::Bytes(crate::paged_view::Loaded::revision_test_page()),
        }),
        true,
        Instant::now(),
    );
    assert!(tab.paged.is_some());
    let current = &mut tab.inspector.comparison.as_mut().unwrap().target;
    assert!(!current.change(Control::Swap));
    assert!(!current.change(Control::Show(Mode::File)));
    assert!(current.change(Control::Show(Mode::Change)));
    let change = current.clone();
    assert!(!tab.accepts_revision_read(file_key, &file, tab.options));
    tab.reset_revision_document();
    assert!(token.is_cancelled() && tab.paged.is_none());
    let key = tab.key(Scope::File);
    assert!(tab.accepts_revision_read(key, &change, tab.options));
    tab.install_revision_pair(Ok(text_result()), true, Instant::now());
    tab.line = Some(1);
    tab.anchor = Some(1);
    assert!(tab.preview_locked() && tab.selection().is_none());
    assert!(tab.partial_choices().lines.is_none() && tab.partial_choices().hunk.is_none());
    assert!(
        tab.inspector
            .comparison
            .as_mut()
            .unwrap()
            .target
            .change(Control::Show(Mode::File))
    );
    tab.reset_revision_document();
    assert!(!tab.accepts_revision_read(file_key, &file, tab.options));
    assert!(!tab.accepts_revision_read(key, &change, tab.options));
    assert!(tab.patch.is_none() && tab.line.is_none() && tab.anchor.is_none());
    tab.leave_revision_pair();
    assert_eq!((tab.selected, tab.file, tab.target.clone()), original);
    assert!(Arc::ptr_eq(&rows, tab.inspected.0.as_ref().unwrap()));
    assert!(Rc::ptr_eq(&scroll.0, &tab.inspect_scroll.0));
    assert_eq!(tab.inspector.revision_a, pin);
    assert_eq!(tab.inspector.cursor, Some(1));
    assert_eq!(tab.inspector.query, "sample");
    assert_eq!(tab.inspecting, Some(false));
    assert!(tab.file_view.is_none());
}

#[test]
fn empty_or_deleted_snapshots_never_leave_a_writable_row_or_survive_refresh() {
    for body in [Body::Empty, Body::Deleted] {
        let mut tab = ordinary_history();
        tab.open_single_revision(0, 0).unwrap();
        tab.reset_revision_document();
        let target = tab.inspector.comparison.as_ref().unwrap().target.clone();
        let key = tab.key(Scope::File);
        tab.install_revision_pair(
            Ok(Loaded {
                details: [None, None],
                body,
            }),
            true,
            Instant::now(),
        );
        assert!(tab.preview_locked() && tab.paged.is_none() && tab.patch.is_none());
        assert!(tab.exit_revisions_for_reload());
        assert!(!tab.accepts_revision_read(key, &target, tab.options));
        assert_eq!(tab.resume_file.as_ref(), Some(&tab.files[1].path));
        assert_eq!(tab.selected, Some(0));
    }
}
