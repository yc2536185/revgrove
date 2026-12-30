//! Simulate the gap between Git returning success and publishing a result.
//! Only disposable checkouts are modified. Tests also check for a second
//! write or an implicit repair, both unsafe on a shared working tree.
use super::{Action, Operations, Sandbox, fs, topic};
use revgrove_operations::{AutoBranch, CheckoutStage};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn checkout_rejects_a_missing_modified_or_new_file_even_with_a_clean_index() {
    for lost in ["tracked", "中文 [1]"] {
        let s = Sandbox::new();
        let target = topic(&s);
        let original = s.open();
        let count = AtomicUsize::new(0);
        let error = Operations::new(&original, &s.token)
            .with_checkout_progress(&|p| {
                if p.stage == CheckoutStage::Verify {
                    assert_eq!(count.fetch_add(1, Ordering::SeqCst), 0);
                    fs::remove_file(s.root.join(lost)).unwrap();
                }
            })
            .checkout_local_direct("source", &target)
            .unwrap_err();
        assert_eq!(count.into_inner(), 1);
        assert!(error.message.contains("缺少") && error.message.contains(lost));
        assert_eq!(s.open().branch.as_deref(), Some("source"));
        assert_eq!(s.open().head, Some(target));
        assert!(!s.root.join(lost).exists());
        assert!(s.git(&["diff", "--cached", "--name-only"]).is_empty());
    }
}

#[test]
fn confirmed_checkout_stops_when_a_deleted_path_reappears_and_preserves_the_file() {
    let s = Sandbox::new();
    topic(&s);
    s.git(&["switch", "source"]);
    let original = s.open();
    let plan = Operations::new(&original, &s.token)
        .checkout_preview(Action::Local("main".into()))
        .unwrap();
    let err = Operations::new(&original, &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Verify {
                s.write("generated", b"concurrent save");
            }
        })
        .checkout_execute(&plan)
        .unwrap_err();
    assert!(err.message.contains("仍存在"));
    assert_eq!(s.open().branch.as_deref(), Some("main"));
    assert_eq!(
        fs::read(s.root.join("generated")).unwrap(),
        b"concurrent save"
    );
}

#[test]
fn graph_and_remote_creation_do_not_report_success_just_because_the_ref_exists() {
    for remote in [false, true] {
        let s = Sandbox::new();
        let oid = topic(&s);
        s.git(&["update-ref", "-d", "refs/heads/source", &oid]);
        let gesture = if remote {
            AutoBranch::Remote {
                reference: "refs/remotes/origin/feature/中文".into(),
                oid: oid.clone(),
            }
        } else {
            AutoBranch::Commit { oid: oid.clone() }
        };
        let error = Operations::new(&s.open(), &s.token)
            .with_checkout_progress(&|p| {
                if p.stage == CheckoutStage::Verify {
                    fs::remove_file(s.root.join("tracked")).unwrap();
                }
            })
            .auto_branch(gesture)
            .unwrap_err();
        assert!(error.message.contains("缺少") && error.message.contains("tracked"));
        assert_eq!(s.open().head, Some(oid));
        assert!(!s.root.join("tracked").exists());
    }
}

#[test]
fn a_new_hard_link_cannot_satisfy_a_post_checkout_file_check() {
    let s = Sandbox::new();
    let oid = topic(&s);
    let err = Operations::new(&s.open(), &s.token)
        .with_checkout_progress(&|p| {
            if p.stage == CheckoutStage::Verify {
                fs::hard_link(s.root.join("tracked"), s.base.join("second")).unwrap();
            }
        })
        .checkout_local_direct("source", &oid)
        .unwrap_err();
    assert!(err.message.contains("无法核实"));
    assert_eq!(fs::read(s.base.join("second")).unwrap(), b"new");
}

#[test]
fn checkout_surfaces_zero_exit_stderr_from_a_real_switch_even_if_all_files_exist() {
    let s = Sandbox::new();
    let oid = topic(&s);
    let dir = s.base.join("hooks");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("post-checkout");
    fs::write(
        &file,
        b"#!/bin/sh\necho 'error: unable to create file secret: File exists' >&2\nexit 0\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    s.git(&["config", "core.hooksPath", dir.to_str().unwrap()]);
    let err = Operations::new(&s.open(), &s.token)
        .checkout_local_direct("source", &oid)
        .unwrap_err();
    assert!(err.message.contains("检出错误"), "{err}");
    assert!(!err.message.contains("secret"));
    assert_eq!(s.open().head, Some(oid));
    assert_eq!(fs::read(s.root.join("tracked")).unwrap(), b"new");
}
