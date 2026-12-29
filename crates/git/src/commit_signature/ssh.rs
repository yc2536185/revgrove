//! Check a single SSH signature against one explicitly supplied public key.
//! No user key store, repository configuration or signer identity is trusted.
use super::{CommitSignature, parse};
use crate::{
    CancelToken, Error, ErrorKind, FileIdentity, Repository, Result, private_repo::Sandbox,
    process, run_operation,
};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshVerification {
    Matched,
    Failed,
    ToolUnavailable,
    InvalidKey,
    Unsupported,
}

fn signer(input: &str) -> Option<String> {
    if input.len() > 16384 || input.trim().contains(['\r', '\n', '\0']) {
        return None;
    }
    let mut parts = input.split_ascii_whitespace();
    let algorithm = parts.next()?;
    if !matches!(
        algorithm,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
    ) {
        return None;
    }
    let encoded = parts.next()?;
    let body = encoded.trim_end_matches('=');
    if body.len() < 32
        || encoded.len() - body.len() > 2
        || !encoded.len().is_multiple_of(4)
        || !body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return None;
    }
    // Never copy the public key comment or accept options/principal patterns.
    Some(format!("revgrove-local {algorithm} {encoded}\n"))
}

#[cfg(windows)]
fn system_tool() -> Option<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(out: *mut u16, size: u32) -> u32;
    }
    let mut out = [0u16; 1024];
    // SAFETY: out owns size writable UTF-16 units for the duration of the call.
    let n = unsafe { GetSystemDirectoryW(out.as_mut_ptr(), out.len() as u32) } as usize;
    if n == 0 || n >= out.len() {
        return None;
    }
    let sys = PathBuf::from(OsString::from_wide(&out[..n]));
    let directory = sys.join("OpenSSH");
    let tool = directory.join("ssh-keygen.exe");
    if !tool.is_absolute() || !tool.is_file() {
        return None;
    }
    FileIdentity::read(&directory).ok()?;
    FileIdentity::read(&tool).ok()?;
    Some(tool)
}

#[cfg(not(windows))]
fn system_tool() -> Option<PathBuf> {
    None
}

fn input_file(path: &Path, data: &[u8]) -> Result<fs::File> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(data)?;
    let id = FileIdentity::opened_file(&file)?;
    drop(file);
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        // Hold a read-only share while OpenSSH consumes these files.
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let mut held = options.open(path)?;
    let mut actual = Vec::new();
    (&mut held)
        .take(data.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    if actual != data
        || FileIdentity::opened_file(&held)? != id
        || FileIdentity::single_file(path)? != id
    {
        return Err(Error::invalid("signature verification input"));
    }
    Ok(held)
}

impl Repository {
    pub fn verify_ssh_commit(
        &self,
        oid: &str,
        public_key: &str,
        cancel: &CancelToken,
    ) -> Result<SshVerification> {
        use SshVerification::*;
        cancel.check()?;
        let Some(key) = signer(public_key) else {
            return Ok(InvalidKey);
        };
        let mut raw = self.signature_object(oid, cancel)?;
        let header = parse(&raw);
        if header.format != CommitSignature::Ssh || header.sha256 != (oid.len() == 64) {
            return Ok(Unsupported);
        }
        // Recheck the bytes against the selected object ID, with no filters
        // and no object writes. Preserve the original encoding and newlines.
        let mut hash = self.command("hash-object");
        hash.env("GIT_ALLOW_PROTOCOL", "")
            .args(["-t", "commit", "--no-filters", "--stdin"]);
        let actual = run_operation(&mut hash, Some(&raw), cancel)?;
        if !crate::line(&actual)?.eq_ignore_ascii_case(oid) {
            return Err(Error::invalid("commit signature object ID"));
        }
        if header.field.len() > 128 * 1024 {
            return Ok(Unsupported);
        }
        let mut signature = Vec::new();
        for line in raw[header.field.clone()].split_inclusive(|&b| b == b'\n') {
            let offset = line
                .iter()
                .position(|&b| b == b' ')
                .ok_or_else(|| Error::invalid("SSH signature header"))?;
            signature.extend_from_slice(&line[offset + 1..]);
        }
        if !signature.ends_with(b"-----END SSH SIGNATURE-----\n") {
            return Ok(Failed);
        }
        raw.drain(header.field);
        let Some(tool) = system_tool() else {
            return Ok(ToolUnavailable);
        };
        let Some(sys) = tool.parent().and_then(Path::parent) else {
            return Ok(ToolUnavailable);
        };
        let Some(root) = sys.parent() else {
            return Ok(ToolUnavailable);
        };
        let temp = Sandbox::signature(self, cancel)?;
        let _allowed = input_file(&temp.path.join("signers"), key.as_bytes())?;
        let _proof = input_file(&temp.path.join("proof"), &signature)?;
        let mut verify = process::tool_command(&tool);
        verify
            .env_clear()
            .env("SystemRoot", root)
            .env("PATH", sys)
            .env("HOME", &temp.path)
            .env("ProgramData", &temp.path)
            .env("USERPROFILE", &temp.path)
            .env("TMP", &temp.path)
            .env("TEMP", &temp.path)
            .current_dir(&temp.path)
            .args([
                "-Y",
                "verify",
                "-f",
                "signers",
                "-I",
                "revgrove-local",
                "-n",
                "git",
                "-s",
                "proof",
            ]);
        // Do not expose external diagnostics, keys or repository strings.
        match run_operation(&mut verify, Some(&raw), cancel) {
            Ok(message)
                if message.starts_with(b"Good \"git\" signature for revgrove-local with ") =>
            {
                Ok(Matched)
            }
            Ok(_) => Ok(ToolUnavailable),
            Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
            Err(e)
                if e.kind == ErrorKind::Git
                    // Windows OpenSSH 9.5 returns -1 for both wrong public
                    // keys and modified content. Other failures stay unverified.
                    && matches!(e.code, Some(-1 | 1))
                    && !e.message.contains("unknown option")
                    && !e.message.contains("usage:") =>
            {
                Ok(Failed)
            }
            Err(_) => Ok(ToolUnavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::signer;
    #[test]
    fn exactly_one_ordinary_public_key_without_signer_policy() {
        let text = "ssh-ed25519 AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert_eq!(
            signer(&format!("{text} ignored comment")),
            Some(format!("revgrove-local {text}\n"))
        );
        for bad in [
            "".to_owned(),
            "-----BEGIN OPENSSH PRIVATE KEY-----".to_owned(),
            format!("* {text}"),
            format!("command=bad {text}"),
            format!("{text}\n{text}"),
            format!("{text}#bad"),
        ] {
            assert!(signer(&bad).is_none());
        }
    }
}
