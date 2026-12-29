//! Short-lived checkout evidence. File identities alone do not detect an
//! in-place rewrite of a linked worktree's .git file or commondir pointer.
//! Do not keep handles across user interaction or log pointer contents.
use revgrove_git::{FileIdentity, Repository, watch::normalize};
use std::{
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const CHANGED: &str = "工作树、Git 管理目录或指针已变化或无法核实，请检查原位置并刷新。";
const MAX_POINTER: usize = 64 * 1024;

#[cfg(test)]
#[path = "checkout_guard_tests.rs"]
mod tests;

#[derive(PartialEq, Eq)]
struct Pointer {
    identity: FileIdentity,
    bytes: Vec<u8>,
}

#[derive(PartialEq, Eq)]
pub(crate) struct CheckoutGuard {
    paths: [PathBuf; 3],
    identities: [FileIdentity; 3],
    bare: bool,
    links: [Option<Pointer>; 2],
}

/// Only obtained by the worker after confirmation. Holds no directory
/// during preview and is dropped immediately upon publication or dismissal.
/// The UI only checks for control files that did not exist at lock time.
pub(crate) struct RegistrationHold {
    #[cfg(windows)]
    _handles: Vec<fs::File>,
    #[cfg(windows)]
    missing: Vec<PathBuf>,
    #[cfg(not(windows))]
    guard: CheckoutGuard,
}

impl RegistrationHold {
    pub(crate) fn recheck(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            for path in &self.missing {
                if !matches!(path.symlink_metadata(), Err(e) if e.kind()==io::ErrorKind::NotFound) {
                    return Err(io::Error::other(CHANGED));
                }
            }
            Ok(())
        }
        #[cfg(not(windows))]
        self.guard.check().map_err(io::Error::other)
    }
}

impl CheckoutGuard {
    pub(crate) fn hold_for_registration(&self) -> Result<RegistrationHold, String> {
        #[cfg(windows)]
        {
            // Deny rename for all path components. Existing pointer files
            // also deny in-place writes, even when several trees share the
            // same common repository. Check *after* obtaining those handles.
            let mut held = Vec::new();
            for (i, path) in self.paths.iter().enumerate() {
                if !self.paths[..i].contains(path) {
                    held.extend(FileIdentity::pin_local_directories(path).map_err(|_| CHANGED)?);
                }
            }
            let mut missing = Vec::new();
            let controls = [self.paths[0].join(".git"), self.paths[1].join("commondir")];
            for (i, path) in controls.into_iter().enumerate() {
                if let Some(pointer) = &self.links[i] {
                    let (f, id) = FileIdentity::lock_local_file(&path).map_err(|_| CHANGED)?;
                    if id != pointer.identity {
                        return Err(CHANGED.into());
                    }
                    held.push(f);
                } else if i == 1 || self.bare {
                    missing.push(path);
                }
            }
            self.check()?;
            Ok(RegistrationHold {
                _handles: held,
                missing,
            })
        }
        #[cfg(not(windows))]
        {
            let guard = Self::read(self.paths.clone(), self.identities, self.bare)?;
            if guard != *self {
                return Err(CHANGED.into());
            }
            Ok(RegistrationHold { guard })
        }
    }
    pub(crate) fn capture(repo: &Repository) -> Result<Self, String> {
        Self::read(
            [
                repo.root.clone(),
                repo.git_dir.clone(),
                repo.common_dir.clone(),
            ],
            repo.checkout_identities().ok_or(CHANGED)?,
            repo.bare,
        )
    }

    fn read(
        paths: [PathBuf; 3],
        identities: [FileIdentity; 3],
        bare: bool,
    ) -> Result<Self, String> {
        let links = inspect(&paths, identities, bare)?;
        Ok(Self {
            paths,
            identities,
            bare,
            links,
        })
    }

    /// Re-read the names at the point of use, including missing control
    /// files. This narrows the race and does not lock an external consumer.
    pub(crate) fn check(&self) -> Result<(), String> {
        if inspect(&self.paths, self.identities, self.bare)? != self.links {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

fn inspect(
    paths: &[PathBuf; 3],
    ids: [FileIdentity; 3],
    bare: bool,
) -> Result<[Option<Pointer>; 2], String> {
    for (i, path) in paths.iter().enumerate() {
        if !path.is_absolute()
            || !path.symlink_metadata().is_ok_and(|m| m.is_dir())
            || FileIdentity::read(path).ok() != Some(ids[i])
        {
            return Err(CHANGED.into());
        }
    }
    let [root, private, common] = paths;
    let dot = root.join(".git");
    let first = match fs::symlink_metadata(&dot) {
        Err(e) if bare && e.kind() == io::ErrorKind::NotFound => None,
        Ok(meta) if !bare && meta.is_dir() && FileIdentity::read(&dot).ok() == Some(ids[1]) => None,
        Ok(meta) if !bare && meta.is_file() => Some(read_pointer(&dot, "gitdir: ", private)?),
        _ => return Err(CHANGED.into()),
    };
    let shared = private.join("commondir");
    let second = match fs::symlink_metadata(&shared) {
        Err(e) if private == common && e.kind() == io::ErrorKind::NotFound => None,
        Ok(meta) if meta.is_file() => Some(read_pointer(&shared, "", common)?),
        _ => return Err(CHANGED.into()),
    };
    Ok([first, second])
}

fn read_pointer(path: &Path, prefix: &str, expected: &Path) -> Result<Pointer, String> {
    let identity = FileIdentity::single_file(path).map_err(|_| CHANGED)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT and OPEN_NO_RECALL.
        options
            .share_mode(1)
            .custom_flags(0x0020_0000 | 0x0010_0000);
    }
    let file = options.open(path).map_err(|_| CHANGED)?;
    if FileIdentity::opened_file(&file).ok() != Some(identity) {
        return Err(CHANGED.into());
    }
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_POINTER as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CHANGED)?;
    if bytes.len() > MAX_POINTER || FileIdentity::single_file(path).ok() != Some(identity) {
        return Err(CHANGED.into());
    }
    let value = std::str::from_utf8(&bytes)
        .map_err(|_| CHANGED)?
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(prefix)
        .filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
        .ok_or(CHANGED)?;
    let target = Path::new(value);
    let mut resolved = if target.is_absolute() {
        PathBuf::new()
    } else {
        if target.has_root() || matches!(target.components().next(), Some(Component::Prefix(_))) {
            return Err(CHANGED.into());
        }
        path.parent().ok_or(CHANGED)?.to_owned()
    };
    // Do not open a different or remote directory supplied by changed text.
    for part in target.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return Err(CHANGED.into());
                }
            }
            _ => resolved.push(part.as_os_str()),
        }
    }
    if normalize(&resolved) != normalize(expected) {
        return Err(CHANGED.into());
    }
    Ok(Pointer { identity, bytes })
}
