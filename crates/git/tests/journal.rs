//! A separate test process keeps the opt-in journal private to this fixture.
use revgrove_git::{
    CancelToken, CloneStage, ErrorKind, Git,
    journal::{self, Status},
    run_operation,
};
use std::{fs, path::PathBuf};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let root = self.0.canonicalize().unwrap();
        let temp = std::env::temp_dir().canonicalize().unwrap();
        assert_eq!(root.parent(), Some(temp.as_path()));
        assert!(
            root.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sg-journal-")
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn cli_results_include_normal_and_transport_paths_without_command_data() {
    let root = std::env::temp_dir().join(format!("sg-journal-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let _scratch = Scratch(root.clone());
    let session = journal::session();
    let git = Git::default();
    let source = root.join("SECRET 源");
    let token = CancelToken::new();
    let repo = git
        .init_repository(&source, "SECRET", false, &token)
        .unwrap();
    let records = session.snapshot().1;
    assert!(
        records
            .iter()
            .any(|r| r.verb == "init" && r.status == Status::Completed)
    );
    // The expected missing HEAD of an unborn branch is a successful lookup.
    assert!(
        !records
            .iter()
            .any(|r| matches!(r.status, Status::Failed(..)))
    );
    let mut command = repo.command("rev-parse");
    let error = run_operation(
        command.args(["--verify", "refs/heads/SECRET"]),
        None,
        &token,
    )
    .unwrap_err();
    assert_eq!(
        session.snapshot().1[0].status,
        Status::Failed(error.kind, error.code)
    );
    let cancel = CancelToken::new();
    let result = git.clone_repository(
        source.to_str().unwrap(),
        &root.join("SECRET cancelled"),
        false,
        &cancel,
        |event| {
            if event.stage == CloneStage::Connecting {
                let current = session.snapshot().1;
                assert_eq!(current[0].status, Status::Running);
                assert_eq!(current[0].verb, "clone");
                session.clear_finished();
                cancel.cancel();
            }
        },
    );
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert!(
        session
            .snapshot()
            .1
            .iter()
            .any(|r| r.verb == "clone" && r.status == Status::Cancelled)
    );
    git.clone_repository(
        source.to_str().unwrap(),
        &root.join("SECRET copy"),
        false,
        &token,
        |_| {},
    )
    .unwrap();
    let records = session.snapshot().1;
    assert!(
        records
            .iter()
            .any(|r| r.verb == "clone" && r.status == Status::Completed)
    );
    assert!(records.iter().all(|r| r.duration.is_some()));
    assert!(!format!("{records:?}").contains("SECRET"));
}
