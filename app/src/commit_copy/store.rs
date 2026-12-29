//! One optional copy per physical checkout. Neither reading nor writing a
//! profile opens a copy. All operations start from an explicit UI request.
use revgrove_git::{CancelToken, FileIdentity, Repository};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
#[path = "windows.rs"]
mod platform;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;

pub(super) type Result<T> = std::result::Result<T, &'static str>;
pub(super) const MAX_TEXT: usize = 128 * 1024;
const MAX_FILE: usize = 256 * 1024;
const FORMAT: &[u8; 8] = b"SGDRAFT\x01";
const DIR: &str = "commit-drafts";
const CHECKOUT: &str = "无法核对原检出或目录身份，请关闭提交窗口并刷新。";
const LOCATION: &str = "副本目录须在当前仓库之外，且为无重定向的本地目录。";
const CHANGED: &str = "副本或目录在查看后发生变化。请返回，再打开本机副本重新核对。";
const BLOCKED: &str = "无法确认文件安全。请检查占用、重定向或硬链接，未更改此文件。";
const INTERRUPTED: &str = "原密文仍在保留位。请重新打开本机副本，查看并恢复保留副本。";
const TOO_BIG: &str = "无法保存空白、含 NUL 或超过 128 KiB 的提交说明。";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Current,
    Retained,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Save,
    Fill(Part),
    Remove(Part),
    Reinstate,
}

pub(super) enum Done {
    Filled(String),
    Changed(&'static str),
}

#[derive(PartialEq, Eq)]
struct Entry {
    id: FileIdentity,
    bytes: Vec<u8>,
    text: String,
}

#[derive(PartialEq, Eq)]
enum Slot {
    Absent,
    Protected(Entry),
    Blocked(&'static str),
}

#[derive(PartialEq, Eq)]
struct Identity {
    stamp: String,
    profile: FileIdentity,
    directory: Option<FileIdentity>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Preview {
    identity: Identity,
    current: Slot,
    retained: Slot,
}

pub(super) fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.trim().is_empty() && !text.contains(['\0', '\r'])
}

// DPAPI success alone is not proof that a damaged blob decoded correctly.
// Version, byte length and message digest all live inside the encrypted data.
fn frame(text: &str) -> Result<Vec<u8>> {
    if !valid_text(text) {
        return Err(TOO_BIG);
    }
    let mut bytes = FORMAT.to_vec();
    bytes.extend_from_slice(&(text.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&platform::sha256(text.as_bytes())?);
    bytes.extend_from_slice(text.as_bytes());
    Ok(bytes)
}

fn verify(bytes: &[u8]) -> Result<String> {
    const INVALID: &str = "本机副本正文校验失败，已保留原文件。";
    let (size, rest) = bytes
        .strip_prefix(FORMAT)
        .and_then(|data| data.split_at_checked(4))
        .ok_or(INVALID)?;
    let (digest, text) = rest.split_at_checked(32).ok_or(INVALID)?;
    if text.len() != u32::from_le_bytes(size.try_into().unwrap()) as usize
        || text.len() > MAX_TEXT
        || digest != platform::sha256(text)?
    {
        return Err(INVALID);
    }
    let text = std::str::from_utf8(text).map_err(|_| INVALID)?;
    if !valid_text(text) {
        return Err(INVALID);
    }
    Ok(text.to_owned())
}

impl Preview {
    fn slot(&self, part: Part) -> &Slot {
        match part {
            Part::Current => &self.current,
            Part::Retained => &self.retained,
        }
    }

    pub(super) fn text(&self, part: Part) -> Option<&str> {
        match self.slot(part) {
            Slot::Protected(entry) => Some(&entry.text),
            _ => None,
        }
    }

    pub(super) fn issue(&self, part: Part) -> Option<&'static str> {
        match self.slot(part) {
            Slot::Blocked(why) => Some(*why),
            _ => None,
        }
    }

    pub(super) fn retained(&self) -> bool {
        !matches!(self.retained, Slot::Absent)
    }

    pub(super) fn allows(&self, action: Action, draft: &str) -> bool {
        use Part::*;
        match action {
            Action::Fill(p) => {
                draft.len() <= MAX_TEXT && self.text(p).is_some_and(|text| text != draft)
            }
            Action::Save => {
                !self.retained()
                    && self.issue(Current).is_none()
                    && valid_text(draft)
                    && self.text(Current) != Some(draft)
            }
            Action::Remove(Current) => !self.retained() && self.text(Current).is_some(),
            Action::Remove(Retained) => {
                self.text(Current).is_some() && self.text(Retained).is_some()
            }
            Action::Reinstate => {
                matches!(self.current, Slot::Absent) && self.text(Retained).is_some()
            }
        }
    }
}

fn check(cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err("已取消查看本机副本。")
    } else {
        Ok(())
    }
}

struct Location {
    pins: Vec<File>,
    identity: Identity,
    folder: PathBuf,
    current: PathBuf,
    retained: PathBuf,
}

// A replaced .git file could direct Git to a different or remote location.
// Check the already pinned files lexically before reopening the checkout.
// Resolution uses the containing directory, never the process working dir.
fn pin_pointer(path: &Path, prefix: &str, expected: &Path) -> Result<File> {
    use revgrove_git::watch::normalize;
    use std::path::{Component, Prefix};

    let (file, _) = FileIdentity::lock_local_file(path).map_err(|_| CHECKOUT)?;
    let mut data = String::new();
    (&file)
        .take(MAX_TEXT as u64 + 1)
        .read_to_string(&mut data)
        .map_err(|_| CHECKOUT)?;
    let target = data
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(prefix)
        .ok_or(CHECKOUT)?;
    if data.len() > MAX_TEXT || target.is_empty() || target.contains(['\r', '\n', '\0']) {
        return Err(CHECKOUT);
    }
    let target = Path::new(target);
    let absolute = match target.components().next() {
        Some(Component::Prefix(drive))
            if target.is_absolute()
                && matches!(drive.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) =>
        {
            normalize(target)
        }
        Some(Component::RootDir | Component::Prefix(_)) => return Err(CHECKOUT),
        _ => normalize(path.parent().ok_or(CHECKOUT)?).join(target),
    };
    let resolved = std::path::absolute(absolute).map_err(|_| CHECKOUT)?;
    if normalize(&resolved) != normalize(expected) {
        return Err(CHECKOUT);
    }
    Ok(file)
}

impl Location {
    fn open(repo: &Repository, profile: &Path, cancel: &CancelToken) -> Result<Self> {
        check(cancel)?;
        if repo.bare {
            return Err(CHECKOUT);
        }
        let stamp = repo.checkout_stamp().ok_or(CHECKOUT)?;
        let mut pins = FileIdentity::pin_local_directories(profile).map_err(|_| LOCATION)?;
        let profile_id = FileIdentity::read(profile).map_err(|_| LOCATION)?;
        let mut ancestors = profile
            .ancestors()
            .map(FileIdentity::read)
            .collect::<io::Result<Vec<_>>>()
            .map_err(|_| LOCATION)?;
        // An explicit profile override might be the parent of a checkout
        // whose directory itself is named "commit-drafts".
        let folder = profile.join(DIR);
        let directory = match FileIdentity::pin_local_directories(&folder) {
            Ok(held) => {
                pins.extend(held);
                let id = FileIdentity::read(&folder).map_err(|_| LOCATION)?;
                ancestors.push(id);
                if !matches!(fs::symlink_metadata(folder.join(".git")),
                    Err(e) if e.kind() == io::ErrorKind::NotFound)
                {
                    return Err(LOCATION);
                }
                Some(id)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return Err(LOCATION),
        };
        for path in [&repo.root, &repo.git_dir, &repo.common_dir] {
            pins.extend(FileIdentity::pin_local_directories(path).map_err(|_| CHECKOUT)?);
            if ancestors.contains(&FileIdentity::read(path).map_err(|_| CHECKOUT)?) {
                return Err(LOCATION);
            }
        }
        // A linked worktree has indirection files in addition to the
        // directories. Do not let a concurrent edit retarget them mid-check.
        let dot = repo.root.join(".git");
        if dot.symlink_metadata().map_err(|_| CHECKOUT)?.is_dir() {
            if FileIdentity::read(&dot).map_err(|_| CHECKOUT)?
                != FileIdentity::read(&repo.git_dir).map_err(|_| CHECKOUT)?
            {
                return Err(CHECKOUT);
            }
        } else {
            pins.push(pin_pointer(&dot, "gitdir: ", &repo.git_dir)?);
        }
        let common = repo.git_dir.join("commondir");
        match common.symlink_metadata() {
            Ok(_) => pins.push(pin_pointer(&common, "", &repo.common_dir)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound && repo.git_dir == repo.common_dir => {}
            Err(_) => return Err(CHECKOUT),
        }
        let fresh = repo.git().open(&repo.root, cancel).map_err(|_| CHECKOUT)?;
        if !repo.same_checkout(&fresh) || fresh.checkout_stamp().as_ref() != Some(&stamp) {
            return Err(CHECKOUT);
        }
        let key = platform::name(&stamp)?;
        let current = folder.join(format!("{key}.bin"));
        let retained = folder.join(format!("{key}.previous"));
        Ok(Self {
            pins,
            identity: Identity {
                stamp,
                profile: profile_id,
                directory,
            },
            folder,
            current,
            retained,
        })
    }

    fn ensure_directory(&mut self) -> Result<FileIdentity> {
        if let Some(dir) = self.identity.directory {
            return Ok(dir);
        }
        // The parent already belongs to this attached profile. Create
        // exactly one child, and never adopt one created since the preview.
        fs::create_dir(&self.folder).map_err(|_| CHANGED)?;
        self.pins
            .extend(FileIdentity::pin_local_directories(&self.folder).map_err(|_| LOCATION)?);
        let dir = FileIdentity::read(&self.folder).map_err(|_| LOCATION)?;
        self.identity.directory = Some(dir);
        Ok(dir)
    }

    fn binding(&self, file: FileIdentity) -> Result<Vec<u8>> {
        let mut bytes = FORMAT.to_vec();
        bytes.extend_from_slice(self.identity.stamp.as_bytes());
        bytes.extend_from_slice(&self.identity.profile.to_bytes());
        bytes.extend_from_slice(&self.identity.directory.ok_or(LOCATION)?.to_bytes());
        bytes.extend_from_slice(&file.to_bytes());
        Ok(bytes)
    }

    fn read(&self, path: &Path) -> Result<Slot> {
        if self.identity.directory.is_none() {
            return Ok(Slot::Absent);
        }
        let (file, id) = match FileIdentity::lock_local_file(path) {
            Ok(v) => v,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Slot::Absent),
            Err(_) => return Err(BLOCKED),
        };
        let bytes = read_file(&file)?;
        let text = self.decode(id, &bytes)?;
        Ok(Slot::Protected(Entry { id, bytes, text }))
    }

    fn decode(&self, id: FileIdentity, bytes: &[u8]) -> Result<String> {
        let payload = bytes
            .strip_prefix(FORMAT)
            .ok_or("副本格式或版本无法识别，请保留原文件。")?;
        let (size, cipher) = payload.split_at_checked(4).ok_or("副本格式损坏。")?;
        if cipher.is_empty()
            || u32::from_le_bytes(size.try_into().unwrap()) as usize != cipher.len()
        {
            return Err("副本长度不符，原文件已保留。");
        }
        verify(&platform::protect(cipher, &self.binding(id)?, false)?)
    }

    fn preview(self) -> Preview {
        Preview {
            current: self.read(&self.current).unwrap_or_else(Slot::Blocked),
            retained: self.read(&self.retained).unwrap_or_else(Slot::Blocked),
            identity: self.identity,
        }
    }

    fn path(&self, part: Part) -> &Path {
        match part {
            Part::Current => &self.current,
            Part::Retained => &self.retained,
        }
    }

    fn lock(&self, expected: &Preview, part: Part, writing: bool) -> Result<Option<Held>> {
        let path = self.path(part);
        match expected.slot(part) {
            Slot::Blocked(_) if !writing => Ok(None),
            Slot::Blocked(_) => Err(BLOCKED),
            Slot::Absent => match fs::symlink_metadata(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                _ => Err(CHANGED),
            },
            Slot::Protected(entry) => {
                let (file, id) = if writing {
                    FileIdentity::lock_local_move(path)
                } else {
                    FileIdentity::lock_local_file(path)
                }
                .map_err(|_| CHANGED)?;
                let bytes = read_file(&file)?;
                if entry.id != id || bytes != entry.bytes || self.decode(id, &bytes)? != entry.text
                {
                    return Err(CHANGED);
                }
                Ok(Some(Held { file, id }))
            }
        }
    }
}

fn read_file(file: &File) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    file.take(MAX_FILE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| BLOCKED)?;
    if data.len() > MAX_FILE {
        return Err("副本文件过大，已停止读取。");
    }
    Ok(data)
}

struct Held {
    file: File,
    id: FileIdentity,
}
impl Held {
    fn publish(&self, path: &Path, dir: FileIdentity) -> io::Result<()> {
        self.id.rename_local_new(&self.file, path, dir)
    }
    fn remove(&self) -> io::Result<()> {
        platform::remove(&self.file, self.id)
    }
}

struct Pending {
    held: Held,
    published: bool,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.published {
            let _ = self.held.remove();
        }
    }
}

impl Pending {
    fn write(store: &Location, text: &str) -> Result<Self> {
        const FAILED: &str = "生成加密副本失败，请检查存储空间及目录权限。原副本未改变。";
        if !valid_text(text) {
            return Err(TOO_BIG);
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = store
            .folder
            .join(format!("draft-{}-{time}.writing", std::process::id()));
        let file = platform::create(&path).map_err(|_| FAILED)?;
        let id = FileIdentity::opened_file(&file).map_err(|_| FAILED)?;
        let mut pending = Self {
            held: Held { file, id },
            published: false,
        };
        let cipher = platform::protect(&frame(text)?, &store.binding(id)?, true)?;
        let mut data = FORMAT.to_vec();
        data.extend_from_slice(&(cipher.len() as u32).to_le_bytes());
        data.extend_from_slice(&cipher);
        let file = &mut pending.held.file;
        file.write_all(&data)
            .and_then(|()| file.sync_all())
            .and_then(|()| file.rewind())
            .map_err(|_| FAILED)?;
        let verified = read_file(file)?;
        if verified != data || store.decode(id, &verified)? != text {
            return Err(FAILED);
        }
        Ok(pending)
    }

    // This is a no-replace publication, never rename(path, existing_path).
    // Keep the original file locked through rollback. A late occupant wins.
    fn publish(
        mut self,
        location: &Location,
        dir: FileIdentity,
        old: Option<Held>,
    ) -> Result<Done> {
        if let Some(original) = &old {
            original
                .publish(&location.retained, dir)
                .map_err(|_| CHANGED)?;
        }
        if self.held.publish(&location.current, dir).is_err() {
            if let Some(original) = old
                && original.publish(&location.current, dir).is_err()
            {
                return Err(INTERRUPTED);
            }
            return Err("未能发布加密副本，原文件未被覆盖。请重新查看。");
        }
        self.published = true;
        if old.is_some_and(|original| original.remove().is_err()) {
            return Ok(Done::Changed(
                "新副本已保存，旧副本未能清理。请重新打开并核对保留副本。",
            ));
        }
        Ok(Done::Changed(
            "已保存本机加密副本。当前输入和 Git 均未改变。",
        ))
    }
}

pub(super) fn inspect(repo: &Repository, profile: &Path, cancel: &CancelToken) -> Result<Preview> {
    let location = Location::open(repo, profile, cancel)?;
    check(cancel)?;
    Ok(location.preview())
}

pub(super) fn apply(
    repo: &Repository,
    profile: &Path,
    expected: &Preview,
    action: Action,
    draft: &str,
    cancel: &CancelToken,
) -> Result<Done> {
    if !expected.allows(action, draft) {
        return Err(CHANGED);
    }
    let mut location = Location::open(repo, profile, cancel)?;
    if location.identity != expected.identity {
        return Err(CHANGED);
    }
    check(cancel)?;
    if let Action::Fill(part) = action {
        let _held = location.lock(expected, part, false)?.ok_or(CHANGED)?;
        return Ok(Done::Filled(expected.text(part).ok_or(CHANGED)?.to_owned()));
    }
    let dir = location.ensure_directory()?;
    let current = location.lock(expected, Part::Current, true)?;
    let retained = location.lock(expected, Part::Retained, true)?;
    check(cancel)?;
    match action {
        Action::Save => {
            let staged = Pending::write(&location, draft)?;
            check(cancel)?;
            staged.publish(&location, dir, current)
        }
        Action::Remove(part) => {
            let target = match part {
                Part::Current => current.as_ref(),
                Part::Retained => retained.as_ref(),
            };
            target
                .ok_or(CHANGED)?
                .remove()
                .map_err(|_| "无法删除已核对的副本。请返回重新查看。")?;
            Ok(Done::Changed("已删除选中的本机副本，当前输入未改变。"))
        }
        Action::Reinstate => {
            retained
                .ok_or(CHANGED)?
                .publish(&location.current, dir)
                .map_err(|_| INTERRUPTED)?;
            Ok(Done::Changed(
                "保留副本已归位，请重新打开预览后选择是否填入。",
            ))
        }
        Action::Fill(_) => unreachable!(),
    }
}
