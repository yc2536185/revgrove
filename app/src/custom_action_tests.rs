use super::*;
use std::process::Command;

fn sample() -> Definition {
    Definition {
        name: "中文查看".to_owned(),
        program: std::env::temp_dir().join("Trusted.exe"),
        args: vec!["--name".into(), "含 空格&[]".into(), "${SHA}".into()],
    }
}
#[test]
fn commands_have_no_implicit_shell_arguments_or_malformed_tokens() {
    let mut def = sample();
    def.validate().unwrap();
    for invalid in [
        "",
        " leading",
        "a\tb",
        "line\nbreak",
        "${UNKNOWN}",
        "--id=${SHA}",
        "${SHA}${FILE}",
        "argument\u{202e}.txt",
    ] {
        def.args = vec![invalid.into()];
        assert!(def.validate().is_err(), "{invalid}");
    }
    def.args = vec!["A".into(); 33];
    assert!(def.validate().is_err());
    def.args = vec!["A".repeat(8193)];
    assert!(def.validate().is_err());
    def.args.clear();
    for exe in [
        "tool.com",
        "cmd.exe",
        "pWsH.ExE",
        "tool.ps1",
        "bash.exe",
        "wscript.exe",
        "tool:other.exe",
        "python.exe",
    ] {
        def.program = std::env::temp_dir().join(exe);
        assert!(def.validate().is_err());
    }
    def.program = "relative.exe".into();
    assert!(def.validate().is_err());
}

#[test]
fn review_rejects_changed_input_and_program_and_does_not_expand_git_metadata() {
    let id = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let temp = std::env::temp_dir();
    let dir = temp.join(format!("sg-local-action-{}-{id}", std::process::id()));
    let root = dir.join("工作区 & owner");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&root).unwrap();
    let git = Git::default();
    let init = Command::new(git.executable())
        .current_dir(&root)
        .args(["init", "--template=", "-q", "-b", "main"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .unwrap();
    assert!(init.status.success());
    let cancel = CancelToken::new();
    let repo = git.open(&root, &cancel).unwrap();
    let program = dir.join("test.exe");
    let file = root.join("x & test.txt");
    fs::write(&program, b"not an executable").unwrap();
    fs::write(&file, b"v1").unwrap();
    let mut def = Definition {
        program: program.clone(),
        args: vec!["${REPO}".into(), "${FILE}".into(), "${BRANCH}".into()],
        ..sample()
    };
    let mut source = Source {
        tab: 42,
        repo,
        target: Target::File("x & test.txt".into()),
    };
    let first = Plan::review(&git, def.clone(), source.clone(), &cancel).unwrap();
    assert_eq!(first.values[2], "main");
    assert_eq!(
        Path::new(&first.values[1]).canonicalize().unwrap(),
        file.canonicalize().unwrap()
    );
    fs::write(&file, b"changed").unwrap();
    assert!(first.run(&git, &cancel).unwrap_err().contains("重新预览"));
    let second = Plan::review(&git, def.clone(), source.clone(), &cancel).unwrap();
    fs::write(&program, b"changed program").unwrap();
    assert!(second.run(&git, &cancel).unwrap_err().contains("重新预览"));
    def.program = root.join("tool.exe");
    fs::write(&def.program, b"sample").unwrap();
    assert!(Plan::review(&git, def.clone(), source.clone(), &cancel).is_err());
    def.program = program;
    for target in [
        Target::Current,
        Target::File(".git/config".into()),
        Target::File("../test.exe".into()),
        Target::File(file),
    ] {
        source.target = target;
        assert!(Plan::review(&git, def.clone(), source.clone(), &cancel).is_err());
    }
    source.target = Target::Current;
    def.args = vec!["${SHA}".into()];
    assert!(Plan::review(&git, def, source, &cancel).is_err());
    assert_eq!(
        dir.canonicalize().unwrap().parent(),
        Some(temp.canonicalize().unwrap().as_path())
    );
    fs::remove_dir_all(&dir).unwrap();
}
