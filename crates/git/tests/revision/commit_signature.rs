use super::Sample;
use revgrove_git::{CancelToken, CommitSignature, ErrorKind, SshVerification};
use std::fs;

fn object(s: &Sample, bytes: &[u8]) -> String {
    let path = s.dir.join("fixture");
    fs::write(&path, bytes).unwrap();
    s.git(&[
        "hash-object",
        "-t",
        "commit",
        "-w",
        "--no-filters",
        path.to_str().unwrap(),
    ])
}

#[test]
fn metadata_distinguishes_openpgp_x509_unknown_and_unsigned_with_replacement_disabled() {
    let s = Sample::new();
    let base = s.commit("file", b"ok", "gpgsig -----BEGIN SSH SIGNATURE-----");
    let repo = s.open();
    let format = |oid: &str| repo.commit_details(oid, &s.token).unwrap().signature;
    assert_eq!(format(&base), CommitSignature::Unsigned);
    let tree = s.git(&["rev-parse", "HEAD^{tree}"]);
    for (header, expected) in [
        (
            "gpgsig -----BEGIN PGP SIGNATURE-----",
            CommitSignature::OpenPgp,
        ),
        (
            "gpgsig -----BEGIN SIGNED MESSAGE-----",
            CommitSignature::X509,
        ),
        ("gpgsig unknown", CommitSignature::Unknown),
        ("gpgsig test\ngpgsig-sha256 test", CommitSignature::Multiple),
    ] {
        let raw = format!(
            "tree {tree}\nauthor Test <test@example.invalid> 1700000000 +0000\ncommitter Test <test@example.invalid> 1700000000 +0000\n{header}\n test\n\nbody\n"
        );
        let signed = object(&s, raw.as_bytes());
        s.git(&["update-ref", &format!("refs/replace/{signed}"), &base]);
        assert_eq!(format(&signed), expected);
        assert_eq!(
            repo.verify_ssh_commit(
                &signed,
                "ssh-ed25519 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                &s.token
            )
            .unwrap(),
            SshVerification::Unsupported
        );
    }
    assert_eq!(
        repo.verify_ssh_commit(&base, "-invalid", &s.token).unwrap(),
        SshVerification::InvalidKey
    );
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        repo.verify_ssh_commit(&base, "", &cancel).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(s.git(&["rev-parse", "HEAD"]), base);
    assert!(s.git(&["status", "--porcelain"]).is_empty());
}

#[cfg(windows)]
#[test]
fn system_openssh_matches_only_the_supplied_temporary_key_and_the_original_payload() {
    verify_disposable_commit(false);
}

#[cfg(windows)]
#[test]
fn system_openssh_verifies_native_sha256_commit_headers() {
    verify_disposable_commit(true);
}

#[cfg(windows)]
fn verify_disposable_commit(sha256: bool) {
    use std::{
        os::windows::process::CommandExt,
        path::Path,
        process::{Command, Stdio},
    };
    let tool = Path::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe");
    if !tool.is_file() {
        eprintln!("Skipping disposable SSH signing fixture because the OS tool is absent.");
        return;
    }
    let mut s = Sample::new();
    if sha256 {
        s.root = s.dir.join("other-format");
        fs::create_dir(&s.root).unwrap();
        s.git(&["init", "-q", "--object-format=sha256", "-b", "main", "."]);
        s.git(&["config", "user.name", "Signature fixture"]);
        s.git(&["config", "user.email", "fixture@example.invalid"]);
    }
    let key = |name: &str| {
        let output = Command::new(tool)
            .creation_flags(0x0800_0000)
            .current_dir(&s.dir)
            .env_clear()
            .env("SystemRoot", r"C:\Windows")
            .env("HOME", &s.dir)
            .env("ProgramData", &s.dir)
            .env("USERPROFILE", &s.dir)
            .env("TEMP", &s.dir)
            .env("TMP", &s.dir)
            .args([
                "-q",
                "-t",
                "ed25519",
                "-C",
                "fixture@example.invalid",
                "-N",
                "",
                "-f",
                name,
            ])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "temporary key generation failed {:?}",
            output.status
        );
        fs::read_to_string(s.dir.join(format!("{name}.pub"))).unwrap()
    };
    let public = key("test-key");
    let other = key("other-key");
    let base = s.commit("file", b"ok", "baseline");
    s.git(&[
        "-c",
        "gpg.format=ssh",
        "-c",
        "gpg.ssh.program=C:/Windows/System32/OpenSSH/ssh-keygen.exe",
        "-c",
        "user.signingKey=../test-key",
        "commit",
        "-S",
        "--allow-empty",
        "-qm",
        "签名提交",
    ]);
    let signed = s.git(&["rev-parse", "HEAD"]);
    assert_eq!(signed.len(), if sha256 { 64 } else { 40 });
    let repo = s.open();
    let raw = repo
        .objects(&[&signed], &s.token)
        .unwrap()
        .remove(0)
        .unwrap()
        .data;
    let mut edited = raw.clone();
    edited.extend_from_slice(b"tampered after signature\n");
    let altered = object(&s, &edited);
    let sentinel = s.root.join("invoked");
    fs::write(
        s.root.join("fake.sh"),
        b"#!/bin/sh\necho unsafe > invoked\nexit 0\n",
    )
    .unwrap();
    for name in [
        "gpg.program",
        "gpg.ssh.program",
        "gpg.openpgp.program",
        "gpg.x509.program",
    ] {
        s.git(&["config", name, "./fake.sh"]);
    }
    s.git(&["config", "log.showSignature", "true"]);
    s.git(&["config", "gpg.ssh.allowedSignersFile", "./fake.sh"]);
    s.git(&["update-ref", &format!("refs/replace/{signed}"), &base]);
    let verify = |id: &str, key: &str| repo.verify_ssh_commit(id, key, &s.token).unwrap();
    assert_eq!(
        repo.commit_details(&signed, &s.token).unwrap().signature,
        CommitSignature::Ssh
    );
    assert_eq!(verify(&signed, &public), SshVerification::Matched);
    assert_eq!(verify(&signed, &other), SshVerification::Failed);
    assert_eq!(verify(&altered, &public), SshVerification::Failed);
    assert_eq!(verify(&base, &public), SshVerification::Unsupported);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), signed);
    assert!(!sentinel.exists());
}
