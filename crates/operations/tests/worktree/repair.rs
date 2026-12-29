use super::{Action, Operations, Path, Sandbox, fs};
use revgrove_git::FileIdentity;

fn repair(path: &Path) -> Action {
    Action::Repair {
        path: path.to_owned(),
    }
}

#[test]
fn repair_manual_move_retains_staged_and_local_edits_without_touching_siblings() {
    let s = Sandbox::new();
    s.seed("file", b"original\n");
    let old = s.linked("topic");
    let other = s.linked("other");
    let other_marker = other.join(".git");
    let other_admin = s.checkout(&other).git_dir.join("gitdir");
    let snapshot = || {
        [&other_marker, &other_admin].map(|file| {
            (
                FileIdentity::read(file).unwrap(),
                fs::metadata(file).unwrap().modified().unwrap(),
                fs::read(file).unwrap(),
            )
        })
    };
    let before = snapshot();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let healthy = ops.worktree_preview(repair(&old)).unwrap();
    assert!(healthy.is_empty());
    ops.worktree_execute(&healthy).unwrap();

    fs::write(old.join("file"), b"staged\n").unwrap();
    s.git(&["-C", old.to_str().unwrap(), "add", "file"]);
    fs::write(old.join("file"), b"working\n").unwrap();
    let admin = s.checkout(&old).git_dir;
    let moved = s.base.join("移动 后");
    fs::rename(&old, &moved).unwrap();
    let backlink = fs::read(admin.join("gitdir")).unwrap();
    let plan = ops.worktree_preview(repair(&moved)).unwrap();
    assert_eq!(plan.affected(), std::slice::from_ref(&moved));
    assert_eq!(backlink, fs::read(admin.join("gitdir")).unwrap());
    ops.worktree_execute(&plan).unwrap();
    let target = s.checkout(&moved);
    assert_eq!(target.git_dir, admin);
    assert_eq!(target.branch.as_deref(), Some("topic"));
    assert_eq!(fs::read(moved.join("file")).unwrap(), b"working\n");
    assert_eq!(
        s.git(&["-C", moved.to_str().unwrap(), "show", ":file"]),
        b"staged\n"
    );
    assert_eq!(before, snapshot());
    assert!(ops.worktree_preview(repair(&moved)).unwrap().is_empty());
}

#[test]
fn repair_after_main_repository_move_requires_one_intact_direction() {
    let s = Sandbox::new();
    s.seed("file", b"base\n");
    let linked = s.linked("topic");
    let moved_main = s.base.join("迁移 主目录");
    fs::rename(&s.root, &moved_main).unwrap();
    let repo = s.checkout(&moved_main);
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.worktree_preview(repair(&linked)).unwrap();
    assert!(!plan.is_empty());
    ops.worktree_execute(&plan).unwrap();
    assert_eq!(s.checkout(&linked).common_dir, repo.common_dir);
    assert_eq!(fs::read(linked.join("file")).unwrap(), b"base\n");
}

#[test]
fn copied_or_foreign_worktrees_cannot_be_retargeted_by_name() {
    let s = Sandbox::new();
    s.seed("a", b"ours");
    let ours = s.linked("topic");
    let other = Sandbox::new();
    other.seed("a", b"theirs");
    let foreign = other.linked("topic");
    let original = fs::read(foreign.join(".git")).unwrap();
    let duplicate = s.base.join("copy");
    fs::create_dir(&duplicate).unwrap();
    fs::copy(ours.join(".git"), duplicate.join(".git")).unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    for blocked in [&foreign, &duplicate, &s.root] {
        assert!(ops.worktree_preview(repair(blocked)).is_err());
    }
    assert_eq!(fs::read(foreign.join(".git")).unwrap(), original);
    assert_eq!(s.checkout(&ours).common_dir, repo.common_dir);
}

#[test]
fn stale_repair_and_unrelated_broken_pointers_block_gits_global_pass() {
    let s = Sandbox::new();
    s.seed("file", b"base");
    let old = s.linked("subject");
    let other = s.linked("sibling");
    let admin = s.checkout(&old).git_dir;
    let backlink = fs::read(admin.join("gitdir")).unwrap();
    let moved = s.base.join("new location");
    fs::rename(&old, &moved).unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.worktree_preview(repair(&moved)).unwrap();
    fs::rename(moved.join(".git"), moved.join("original")).unwrap();
    fs::copy(moved.join("original"), moved.join(".git")).unwrap();
    assert!(ops.worktree_execute(&plan).is_err());

    let pending = ops.worktree_preview(repair(&moved)).unwrap();
    fs::rename(other.join(".git"), other.join("broken")).unwrap();
    assert!(ops.worktree_execute(&pending).is_err());
    assert!(ops.worktree_preview(repair(&moved)).is_err());
    assert!(!other.join(".git").exists());
    assert_eq!(fs::read(admin.join("gitdir")).unwrap(), backlink);
}

#[test]
fn single_relative_checkout_keeps_its_relative_link_style() {
    let s = Sandbox::new();
    s.seed("a", b"relative");
    let original = s.base.join("relative");
    s.git(&[
        "worktree",
        "add",
        "--relative-paths",
        "-b",
        "relative",
        "--",
        original.to_str().unwrap(),
        "HEAD",
    ]);
    let moved = s.base.join("renamed");
    fs::rename(&original, &moved).unwrap();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.token);
    let plan = ops.worktree_preview(repair(&moved)).unwrap();
    assert!(plan.summary().contains("相对路径"));
    ops.worktree_execute(&plan).unwrap();
    let gitfile = fs::read_to_string(moved.join(".git")).unwrap();
    assert!(Path::new(gitfile.trim().strip_prefix("gitdir: ").unwrap()).is_relative());
    assert_eq!(s.checkout(&moved).common_dir, repo.common_dir);
}
