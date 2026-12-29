use super::{
    fixture::{FILE, Fixture},
    recovery::pause,
};
use revgrove_operations::{
    Operations,
    sequence::{BlockChoice, Kind, Resolution},
};
use std::{fs, path::Path, sync::Arc};

fn width(s: &Fixture, n: usize) {
    let folder = s.root.join(".git/info");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("attributes"),
        format!("*.txt conflict-marker-size={n}\n"),
    )
    .unwrap();
}

#[test]
fn marker_navigation_and_manual_approval_share_current_rules_across_attribute_changes() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let index = s.git(&["ls-files", "--stage", "-z"]);
    for (attr, actual) in [(9, 7), (7, 9), (4, 4), (9, 4), (7, 12)] {
        width(&s, attr);
        let raw = format!(
            "\u{feff}{} HEAD\r\nmine\r\n{} base\r\nold\r\n{}\r\ntopic\r\n{} incoming",
            "<".repeat(actual),
            "|".repeat(actual),
            "=".repeat(actual),
            ">".repeat(actual)
        );
        fs::write(s.root.join(FILE), &raw).unwrap();
        let view = ops.inspect_conflict(Path::new(FILE)).unwrap();
        assert_eq!(
            view.marker_rows(50),
            [(0, b'<'), (2, b'|'), (4, b'='), (6, b'>')]
        );
        assert_eq!(view.marker_rows(2), [(0, b'<')]);
        let error = ops
            .preview_resolution(Path::new(FILE), Resolution::MarkResolved)
            .unwrap_err();
        assert!(
            error.message.contains("冲突标记"),
            "{attr} {actual} {error}"
        );
        assert_eq!(s.git(&["ls-files", "--stage", "-z"]), index);
        assert_eq!(fs::read(s.root.join(FILE)).unwrap(), raw.as_bytes());
    }
    width(&s, 9);
    let clean = "\u{feff}result\r\n";
    fs::write(s.root.join(FILE), clean).unwrap();
    let old = ops
        .preview_resolution(Path::new(FILE), Resolution::MarkResolved)
        .unwrap();
    width(&s, 7);
    assert!(ops.resolve_checked(&old).is_err());
    assert_eq!(s.git(&["ls-files", "--stage", "-z"]), index);
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), clean.as_bytes());
}

#[test]
fn incomplete_markers_cannot_enter_block_whole_or_external_results() {
    let s = pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let index = s.git(&["ls-files", "--stage", "-z"]);
    let before = fs::read(s.root.join(FILE)).unwrap();
    let view = ops.inspect_conflict(Path::new(FILE)).unwrap();
    let model = Arc::new(ops.conflict_blocks(&view).unwrap());
    for line in [
        "\u{feff}<<<<<<<<< HEAD",
        "||||||||| root",
        "=========",
        ">>>>>>>>> incoming",
    ] {
        let edit = [BlockChoice::Edit(line.to_owned())];
        assert!(model.draft_bytes(&edit).is_err());
        assert!(ops.preview_block_resolution(&model, &edit).is_err());
        assert!(
            ops.preview_edited_result(&model, &[BlockChoice::Ours], line.into())
                .is_err()
        );
        let copy = ops.prepare_merge_copies(model.clone()).unwrap();
        fs::write(copy.paths()[3], line).unwrap();
        assert!(ops.collect_merge_output(copy).is_err());
    }
    assert_eq!(s.git(&["ls-files", "--stage", "-z"]), index);
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), before);
}

#[test]
fn stored_stage_with_literal_unresolved_markers_cannot_bypass_manual_checks() {
    let s = Fixture::new();
    width(&s, 9);
    s.git(&["switch", "-q", "-c", "incoming"]);
    s.commit("<<<<<<< HEAD\nincoming branch\n", "incoming");
    s.git(&["switch", "-q", "main"]);
    s.commit("mine\n>>>>>>> topic\n", "ours");
    assert!(!s.run(&["merge", "--no-edit", "incoming"]).status.success());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let index = s.git(&["ls-files", "--stage", "-z"]);
    let before = fs::read(s.root.join(FILE)).unwrap();
    for choice in [Resolution::Ours, Resolution::Theirs] {
        let err = ops.preview_resolution(Path::new(FILE), choice).unwrap_err();
        assert!(err.message.contains("冲突标记"), "{choice:?}: {err}");
    }
    assert_eq!(s.git(&["ls-files", "--stage", "-z"]), index);
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), before);
}
