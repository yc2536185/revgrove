//! Export a pinned commit through Git's built-in ZIP writer. The preview owns
//! the actual archive bytes. Publishing never re-runs Git archive or overwrites.
use crate::{
    CancelToken, Error, ErrorKind, FileIdentity, Repository, Result, is_oid, private_repo::Sandbox,
    process,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};

mod directory;
mod target;
pub(crate) use target::Target as ExportTarget;

const MAX_ZIP: u64 = 1024 * 1024 * 1024;

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArchiveStats {
    pub files: usize,
    pub directories: usize,
    pub symlinks: usize,
    pub bytes: u64,
}

/// No mutable destination or command arguments are exposed after preview.
pub struct ArchivePlan {
    commit: String,
    folder: PathBuf,
    destination: PathBuf,
    target: target::Target,
    repo: Repository,
    stats: ArchiveStats,
    // Drop the open handle before deleting the private working directory.
    zip: File,
    _store: Sandbox,
}

impl ArchivePlan {
    pub fn commit(&self) -> &str {
        &self.commit
    }
    pub fn folder(&self) -> &Path {
        &self.folder
    }
    pub fn destination(&self) -> &Path {
        &self.destination
    }
    pub fn stats(&self) -> ArchiveStats {
        self.stats
    }

    pub fn publish(mut self, cancel: &CancelToken) -> Result<ArchiveStats> {
        self.zip.rewind()?;
        let recheck = || {
            let current = target::Target::inspect(&self.repo, &self.destination, cancel)?;
            if current != self.target {
                return Err(invalid("保存目录已变化，请重新预览"));
            }
            Ok(())
        };
        recheck()?;
        self.target
            .publish(&mut self.zip, self.stats.bytes, cancel, recheck)?;
        Ok(self.stats)
    }
}

pub(super) fn copy_checked(
    input: &mut impl Read,
    output: &mut File,
    cancel: &CancelToken,
) -> Result<u64> {
    let mut data = [0u8; 64 * 1024];
    let mut bytes = 0;
    loop {
        cancel.check()?;
        let n = input.read(&mut data)?;
        if n == 0 {
            return Ok(bytes);
        }
        bytes += n as u64;
        if bytes > MAX_ZIP {
            return Err(Error::new(
                ErrorKind::OutputLimit,
                "ZIP 超过 1 GiB，请选择较小的目录",
            ));
        }
        output.write_all(&data[..n])?;
    }
}

fn folder_name(folder: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for part in folder.components() {
        let Component::Normal(name) = part else {
            return Err(invalid("请选择提交中的相对目录"));
        };
        let name = name.to_str().ok_or_else(|| invalid("目录名称不是 UTF-8"))?;
        if !safe_component(name) {
            return Err(invalid("无法归档此目录名称"));
        }
        parts.push(name);
    }
    Ok(parts.join("/"))
}

pub(crate) fn safe_component(name: &str) -> bool {
    if name.is_empty()
        || name.ends_with([' ', '.'])
        || name.eq_ignore_ascii_case(".git")
        || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

impl Repository {
    /// The empty scope denotes the whole commit. A subdirectory is a single
    /// literal pathspec after "--", retaining repository-relative entry names.
    pub fn preview_archive(
        &self,
        commit: &str,
        folder: &Path,
        destination: &Path,
        cancel: &CancelToken,
    ) -> Result<ArchivePlan> {
        cancel.check()?;
        if !is_oid(commit) {
            return Err(invalid("归档需要完整的提交 ID"));
        }
        let commit = commit.to_ascii_lowercase();
        let scope = folder_name(folder)?;
        let target = target::Target::inspect(self, destination, cancel)?;
        let store = Sandbox::archive(self, &commit, cancel)?;
        if store.run(&["cat-file", "-t", &commit], cancel)? != b"commit\n" {
            return Err(invalid("归档对象必须是提交"));
        }
        if !scope.is_empty()
            && store.run(&["cat-file", "-t", &format!("{commit}:{scope}")], cancel)? != b"tree\n"
        {
            return Err(invalid("所选范围不是提交中的目录"));
        }
        let mut command = store.local()?;
        // Only this private bare repository and its committed attributes
        // participate. Also stop signature placeholders from spawning a
        // verifier from PATH. Never pass the output path to Git.
        command.args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.bigFileThreshold=32m",
            "-c",
            "gpg.program=./empty/disabled",
            "-c",
            "gpg.openpgp.program=./empty/disabled",
            "-c",
            "gpg.x509.program=./empty/disabled",
            "-c",
            "gpg.ssh.program=./empty/disabled",
            "archive",
            "--format=zip",
            &commit,
            "--",
        ]);
        if !scope.is_empty() {
            command.arg(&scope);
        }
        let mut options = OpenOptions::new();
        options.create_new(true).read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let mut zip = options.open(store.path.join("preview.zip"))?;
        let bytes = process::run(&mut command, cancel, &[0], false, |reader, _| {
            copy_checked(reader, &mut zip, cancel)
        })?;
        let stats = directory::inspect(&mut zip, bytes, &commit, &scope, cancel)?;
        cancel.check()?;
        Ok(ArchivePlan {
            commit,
            folder: folder.to_owned(),
            destination: destination.to_owned(),
            target,
            repo: self.clone(),
            stats,
            zip,
            _store: store,
        })
    }
}
