//! Only local fixtures. No user mailbox is accepted by these tests.
#[path = "sequence/fixture.rs"]
#[allow(dead_code)]
mod fixture;
use fixture::{FILE, Fixture};
use revgrove_operations::Operations;
use std::{fs, path::PathBuf};

fn series() -> (Fixture, PathBuf, String) {
    let sender = Fixture::new();
    sender.git(&["config", "user.name", "中文作者"]);
    sender.git(&["config", "user.email", "sender@example.invalid"]);
    sender.commit("中文第一行\n", "第一封邮件\n\n详细说明\n第二行正文");
    let first = sender.oid("HEAD");
    fs::write(sender.root.join("附加 文件.txt"), "附加内容\n").unwrap();
    sender.git(&["add", "--", "附加 文件.txt"]);
    sender.commit("中文第一行\n第二行\n", "第二封邮件\n\nmore detail");
    let second = sender.oid("HEAD");
    let target = Fixture::new();
    let file = target.path("收件 [测试].mbox");
    let plan = sender
        .open()
        .preview_mail_patch(&[second, first], &file, &sender.cancel)
        .unwrap();
    plan.publish(&sender.cancel).unwrap();
    (target, file, sender.oid("HEAD^{tree}"))
}

fn snapshot(s: &Fixture) -> (String, String, Vec<u8>, Vec<u8>, Vec<PathBuf>) {
    let mut files = Vec::new();
    for dir in fs::read_dir(s.root.join(".git/objects")).unwrap() {
        let dir = dir.unwrap().path();
        if dir.is_dir() {
            files.extend(fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()));
        }
    }
    files.sort();
    (
        s.git(&["show-ref"]),
        s.oid("HEAD"),
        fs::read(s.root.join(".git/index")).unwrap(),
        fs::read(s.root.join(FILE)).unwrap(),
        files,
    )
}

#[test]
fn approved_mail_appends_exact_author_message_and_tree_in_one_checked_transition() {
    let (s, path, tree) = series();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let before = snapshot(&s);
    let plan = ops.preview_mail_import(&path).unwrap();
    assert_eq!(plan.commits().len(), 2);
    assert_eq!(
        plan.commits()[0].message,
        "第一封邮件\n\n详细说明\n第二行正文\n"
    );
    assert_eq!(plan.commits()[0].author, "中文作者");
    assert_eq!(plan.commits()[0].email, "sender@example.invalid");
    assert_eq!(plan.committer().name(), "Fixture");
    assert_eq!(plan.affected().len(), 2);
    assert_eq!(snapshot(&s), before);
    assert!(ops.confirm_mail_import(&plan, "AM").is_err());
    assert_eq!(snapshot(&s), before);
    ops.confirm_mail_import(&plan, plan.confirmation()).unwrap();
    assert_eq!(s.oid("HEAD"), plan.target());
    assert_eq!(s.oid("HEAD~2"), before.1);
    assert_eq!(s.oid(plan.recovery_branch()), before.1);
    assert_eq!(s.oid("HEAD^{tree}"), tree);
    assert_eq!(
        s.git(&["show", "-s", "--format=%an%n%ae%n%cn%n%B", "HEAD~1"]),
        "中文作者\nsender@example.invalid\nFixture\n第一封邮件\n\n详细说明\n第二行正文"
    );
    assert!(s.git(&["status", "--porcelain"]).is_empty());
    assert!(!repo.git_dir.join("rebase-apply").exists());
    assert!(ops.confirm_mail_import(&plan, plan.confirmation()).is_err());
}

#[test]
fn stale_file_identity_developer_and_worktree_never_acquire_references_or_objects() {
    let (s, path, _) = series();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let plan = ops.preview_mail_import(&path).unwrap();
    let before = snapshot(&s);
    let apply = || ops.confirm_mail_import(&plan, plan.confirmation());
    s.git(&["config", "user.name", "Other developer"]);
    assert!(apply().is_err());
    s.git(&["config", "user.name", "Fixture"]);
    assert_eq!(snapshot(&s), before);
    let mail = fs::read(&path).unwrap();
    fs::write(&path, b"other bytes\n").unwrap();
    assert!(apply().is_err());
    fs::write(&path, &mail).unwrap();
    fs::write(s.root.join(FILE), b"manual edit\n").unwrap();
    assert!(apply().is_err());
    assert_eq!(fs::read(s.root.join(FILE)).unwrap(), b"manual edit\n");
    fs::write(s.root.join(FILE), &before.3).unwrap();
    fs::rename(&path, s.path("original.mbox")).unwrap();
    fs::write(&path, mail).unwrap();
    assert!(apply().is_err());
    assert_eq!(snapshot(&s), before);
}

#[test]
fn native_conflicts_hooks_signing_dirty_and_malformed_mime_fail_before_publication() {
    let (s, path, _) = series();
    let repo = s.open();
    let ops = Operations::new(&repo, &s.cancel);
    let before = snapshot(&s);
    let check = || ops.preview_mail_import(&path);
    let hooks = repo.common_dir.join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("applypatch-msg");
    fs::write(&hook, b"#!/bin/sh\necho x > unexpected-program\n").unwrap();
    assert!(check().is_err());
    assert!(!s.root.join("unexpected-program").exists());
    fs::remove_file(hook).unwrap();
    s.git(&["config", "commit.gpgSign", "true"]);
    assert!(check().is_err());
    s.git(&["config", "commit.gpgSign", "false"]);
    let raw = fs::read_to_string(&path).unwrap();
    for bad in [
        raw.replace("text/plain", "multipart/mixed"),
        raw.replace("8bit", "base64"),
        raw.replace("charset=UTF-8", "charset=unknown"),
        raw.replace(
            "Subject: ",
            "From: other <forged@example.invalid>\nSubject: ",
        ),
        raw.replace("Subject: ", "X-Signature: unknown\nSubject: "),
    ] {
        if bad == raw {
            continue;
        }
        fs::write(&path, bad).unwrap();
        assert!(check().is_err());
    }
    fs::write(&path, &raw).unwrap();
    fs::write(s.root.join("untracked"), b"x").unwrap();
    assert!(check().is_err());
    fs::remove_file(s.root.join("untracked")).unwrap();
    assert_eq!(snapshot(&s), before);
    s.commit("fork changed this line\n", "fork");
    let conflict = snapshot(&s);
    let reopened = s.open();
    assert!(
        Operations::new(&reopened, &s.cancel)
            .preview_mail_import(&path)
            .is_err()
    );
    assert_eq!(snapshot(&s), conflict);
    assert!(!repo.git_dir.join("rebase-apply").exists());
}
