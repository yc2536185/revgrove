use super::fixture::{FILE, Fixture};
use revgrove_operations::{
    Operations,
    sequence::{BlockChoice as Choice, Resolution},
};
use std::{fs, path::Path};

fn two(style: &str) -> Fixture {
    let s = Fixture::new();
    let content = |first: &str, last: &str| {
        format!("start\r\n{first}\r\none\ntwo\r\nthree\nfour\nfive\n{last}\nend\r\n")
    };
    fs::write(
        s.root.join(".gitattributes"),
        "*.txt conflict-marker-size=9\n",
    )
    .unwrap();
    s.git(&["add", ".gitattributes"]);
    s.commit(&content("first", "last"), "ancestor");
    s.git(&["config", "merge.conflictStyle", style]);
    s.git(&["switch", "-q", "-c", "topic"]);
    s.commit(&content("入站甲", "入站乙"), "incoming");
    s.git(&["switch", "-q", "main"]);
    s.commit(&content("本地甲", "本地乙"), "ours");
    assert!(!s.run(&["merge", "--no-edit", "topic"]).status.success());
    s
}

#[test]
fn multiple_blocks_diff3_mixed_endings_and_exact_undo() {
    let s = two("diff3");
    let path = Path::new(FILE);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let original = fs::read(s.root.join(path)).unwrap();
    let stages = s.git(&["ls-files", "-u", "-z"]);
    let view = ops.inspect_conflict(path).unwrap();
    let draft = ops.conflict_blocks(&view).unwrap();
    assert_eq!(draft.blocks().len(), 2);
    assert_eq!(draft.side(0, 1), Some("first\r\n"));
    let choices = [Choice::Ours, Choice::TheirsThenOurs];
    let bytes = draft.resolved_bytes(&choices).unwrap();
    assert_eq!(
        bytes,
        "start\r\n本地甲\r\none\ntwo\r\nthree\nfour\nfive\n入站乙\n本地乙\nend\r\n".as_bytes()
    );
    assert!(
        ops.preview_block_resolution(&draft, &[Choice::Pending, Choice::Theirs])
            .is_err()
    );
    let checked = ops.preview_block_resolution(&draft, &choices).unwrap();
    assert_eq!(checked.resolved_bytes(), Some(bytes.as_slice()));
    assert_eq!(fs::read(s.root.join(path)).unwrap(), original);
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
    ops.resolve_checked(&checked).unwrap();
    assert_eq!(fs::read(s.root.join(path)).unwrap(), bytes);
    assert_eq!(
        s.run(&["cat-file", "blob", &format!(":{FILE}")]).stdout,
        bytes
    );
    assert!(s.git(&["ls-files", "-u"]).is_empty());
    let undo = ops.preview_undo_resolution(path).unwrap();
    assert_eq!(undo.choice(), Resolution::Blocks);
    ops.undo_resolution_checked(&undo).unwrap();
    assert_eq!(fs::read(s.root.join(path)).unwrap(), original);
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
}

#[test]
fn native_missing_final_newline_is_not_synthesized_by_a_choice() {
    let s = Fixture::new();
    s.git(&["switch", "-q", "-c", "topic"]);
    s.commit("incoming", "topic");
    s.git(&["switch", "-q", "main"]);
    s.commit("local", "mine");
    assert!(!s.run(&["merge", "--no-edit", "topic"]).status.success());
    let p = Path::new(FILE);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let draft = ops
        .conflict_blocks(&ops.inspect_conflict(p).unwrap())
        .unwrap();
    assert_eq!(draft.side(0, 2), Some("local"));
    assert_eq!(draft.side(0, 3), Some("incoming"));
    assert!(draft.resolved_bytes(&[Choice::OursThenTheirs]).is_err());
    assert_eq!(draft.resolved_bytes(&[Choice::Ours]).unwrap(), b"local");
    let preview = ops
        .preview_block_resolution(&draft, &[Choice::Edit("explicit\nfinal".into())])
        .unwrap();
    ops.resolve_checked(&preview).unwrap();
    assert_eq!(fs::read(s.root.join(p)).unwrap(), b"explicit\nfinal");
    let undo = ops.preview_undo_resolution(p).unwrap();
    fs::rename(s.root.join(p), s.path("same-bytes-original")).unwrap();
    fs::write(s.root.join(p), b"explicit\nfinal").unwrap();
    assert!(ops.undo_resolution_checked(&undo).is_err());
    assert_eq!(fs::read(s.root.join(p)).unwrap(), b"explicit\nfinal");
}

#[test]
fn staged_preview_does_not_overwrite_an_editor_or_reuse_replaced_file() {
    let s = two("zdiff3");
    let path = Path::new(FILE);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let view = ops.inspect_conflict(path).unwrap();
    let draft = ops.conflict_blocks(&view).unwrap();
    let plan = ops
        .preview_block_resolution(&draft, &[Choice::Ours, Choice::Theirs])
        .unwrap();
    let stages = s.git(&["ls-files", "-u", "-z"]);
    let raw = fs::read(s.root.join(path)).unwrap();
    fs::write(s.root.join(path), b"external edit\n").unwrap();
    assert!(ops.resolve_checked(&plan).is_err());
    assert_eq!(fs::read(s.root.join(path)).unwrap(), b"external edit\n");
    assert!(
        ops.conflict_blocks(&ops.inspect_conflict(path).unwrap())
            .is_err()
    );
    fs::rename(s.root.join(path), s.path("external-copy")).unwrap();
    fs::write(s.root.join(path), &raw).unwrap();
    assert!(
        ops.preview_block_resolution(&draft, &[Choice::Ours, Choice::Ours])
            .is_err()
    );
    assert!(ops.resolve_checked(&plan).is_err());
    assert_eq!(fs::read(s.root.join(path)).unwrap(), raw);
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
}

#[test]
fn whole_result_bom_crlf_no_final_newline_and_exact_undo() {
    let s = Fixture::new();
    let body = |word: &str| format!("\u{feff}保留头部\r\n{word}\r\n尾行");
    s.commit(&body("祖先"), "base");
    s.git(&["switch", "-q", "-c", "topic"]);
    s.commit(&body("对方"), "incoming");
    s.git(&["switch", "-q", "main"]);
    s.commit(&body("本地"), "ours");
    assert!(!s.run(&["merge", "--no-edit", "topic"]).status.success());
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let draft = ops
        .conflict_blocks(&ops.inspect_conflict(path).unwrap())
        .unwrap();
    let old = fs::read(s.root.join(FILE)).unwrap();
    let before = s.git(&["ls-files", "--unmerged", "-z"]);
    assert!(draft.editable_result(&[Choice::Pending]).is_err());
    let editor = draft.editable_result(&[Choice::Theirs]).unwrap();
    assert!(editor.has_bom());
    assert_eq!(editor.text(), "保留头部\n对方\n尾行");
    assert_eq!(editor.line_ending(), "\r\n");
    let desired = "新头部\n手动合并 👩‍💻\n尾行";
    let raw = "\u{feff}新头部\r\n手动合并 👩‍💻\r\n尾行".as_bytes();
    assert_eq!(editor.encode(desired).unwrap(), raw);
    for bad in ["未处理\n<<<<<<< ours\n", "x\ry", "a\0b", "\u{FEFF}额外签名"] {
        assert!(
            ops.preview_edited_result(&draft, &[Choice::Theirs], bad.into())
                .is_err()
        );
    }
    let checked = ops
        .preview_edited_result(&draft, &[Choice::Theirs], desired.into())
        .unwrap();
    assert_eq!(checked.resolved_bytes(), Some(raw));
    assert!(checked.summary().contains("手动编辑"));
    assert!(!format!("{checked:?}").contains("手动合并"));
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), old);
    assert_eq!(s.git(&["ls-files", "--unmerged", "-z"]), before);
    ops.resolve_checked(&checked).unwrap();
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), raw);
    assert_eq!(
        s.run(&["cat-file", "blob", &format!(":{FILE}")]).stdout,
        raw
    );
    assert!(s.git(&["ls-files", "--unmerged"]).is_empty());
    assert!(ops.resolve_checked(&checked).is_err());
    let undo = ops.preview_undo_resolution(path).unwrap();
    ops.undo_resolution_checked(&undo).unwrap();
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), old);
    assert_eq!(s.git(&["ls-files", "--unmerged", "-z"]), before);
}

#[test]
fn whole_result_rejects_mixed_endings_but_permits_verbatim_block_plans() {
    let s = two("diff3");
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let view = ops.inspect_conflict(Path::new(FILE)).unwrap();
    let draft = ops.conflict_blocks(&view).unwrap();
    let choices = [Choice::Ours, Choice::Theirs];
    assert!(draft.editable_result(&choices).is_err());
    assert!(
        ops.preview_edited_result(&draft, &choices, "unsafe".into())
            .is_err()
    );
    assert!(ops.preview_block_resolution(&draft, &choices).is_ok());
}

#[test]
fn whole_result_rejects_changed_state_and_replaced_files_without_writes() {
    use revgrove_operations::sequence::Kind;
    let s = super::recovery::pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let draft = ops
        .conflict_blocks(&ops.inspect_conflict(path).unwrap())
        .unwrap();
    let preview = || ops.preview_edited_result(&draft, &[Choice::Ours], "custom\nresult\n".into());
    let plan = preview().unwrap();
    let original = fs::read(s.root.join(FILE)).unwrap();
    let stages = s.git(&["ls-files", "-u", "-z"]);
    let message = repo.git_dir.join("MERGE_MSG");
    let previous = fs::read(&message).unwrap();
    fs::write(&message, b"message modified by external process\n").unwrap();
    assert!(ops.resolve_checked(&plan).is_err());
    fs::write(message, previous).unwrap();
    fs::write(s.root.join(FILE), b"saved externally\n").unwrap();
    assert!(preview().is_err());
    assert!(ops.resolve_checked(&plan).is_err());
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), b"saved externally\n");
    fs::rename(s.root.join(FILE), s.path("external-file")).unwrap();
    fs::write(s.root.join(FILE), &original).unwrap();
    assert!(ops.resolve_checked(&plan).is_err());
    assert!(preview().is_err());
    assert_eq!(s.git(&["ls-files", "-u", "-z"]), stages);
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), original);
}

#[test]
fn whole_result_can_be_undone_then_owned_merge_aborted() {
    use revgrove_operations::sequence::{Action, Kind};
    let s = super::recovery::pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let draft = ops
        .conflict_blocks(&ops.inspect_conflict(path).unwrap())
        .unwrap();
    let plan = ops
        .preview_edited_result(&draft, &[Choice::Theirs], "resolved\nline 2\n".into())
        .unwrap();
    ops.resolve_checked(&plan).unwrap();
    let undo = ops.preview_undo_resolution(path).unwrap();
    ops.undo_resolution_checked(&undo).unwrap();
    let abort = ops.preview_sequence(Action::Abort).unwrap();
    ops.execute_sequence(&abort).unwrap();
    assert_eq!(s.oid("HEAD"), s.oid("main"));
    assert!(s.git(&["status", "--porcelain=v1"]).is_empty());
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), b"mine\n");
}

#[test]
fn whole_result_refuses_late_encoding_changes_and_respects_an_external_resolution() {
    use revgrove_operations::sequence::Kind;
    let s = super::recovery::pause(Kind::Merge);
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let path = Path::new(FILE);
    let draft = ops
        .conflict_blocks(&ops.inspect_conflict(path).unwrap())
        .unwrap();
    let checked = ops
        .preview_edited_result(&draft, &[Choice::Ours], "editor result\n".into())
        .unwrap();
    let original = fs::read(s.root.join(FILE)).unwrap();
    let stages = s.git(&["ls-files", "--unmerged", "-z"]);
    let info = repo.common_dir.join("info");
    fs::create_dir_all(&info).unwrap();
    let attrs = info.join("attributes");
    fs::write(&attrs, "*.txt working-tree-encoding=UTF-16LE\n").unwrap();
    assert!(ops.resolve_checked(&checked).is_err());
    fs::write(&attrs, b"").unwrap();
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), original);
    assert_eq!(s.git(&["ls-files", "--unmerged", "-z"]), stages);
    s.resolve("third-party editor result\n");
    let external = s.git(&["ls-files", "--stage", "-z"]);
    assert!(ops.resolve_checked(&checked).is_err());
    assert_eq!(s.git(&["ls-files", "--stage", "-z"]), external);
    assert_eq!(
        fs::read(s.root.join(FILE)).unwrap(),
        b"third-party editor result\n"
    );
}
