//! Byte-addressable, read-only sources. Small objects stay in memory,
//! working files are seekable directly, and an immutable Git blob is
//! spooled into a private bounded window only on demand.

use crate::{
    CancelToken, Error, ErrorKind, FileIdentity, PreviewContent, PreviewFile, PreviewSource,
    Repository, Result, is_oid,
    preview::{PREVIEW_PREFIX, file_path, worktree_meta},
    process,
};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

mod search;
use search::{Kmp, resident_span};

pub const PAGE_READ_LIMIT: usize = 128 * 1024;
const SMALL: u64 = 1024 * 1024;
const WINDOW: u64 = 128 * 1024 * 1024;
const TOTAL_DISK: u64 = 512 * 1024 * 1024;
const STREAM_CHUNK: usize = 64 * 1024;
const MAX_NEEDLE: usize = 4096;
static DISK: AtomicU64 = AtomicU64::new(0);

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}
fn changed() -> Error {
    invalid("工作区文件已变化，请刷新后重新打开分页视图")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewStorage {
    Memory,
    WorkingTree,
    Prefix,
    TemporaryWindow,
    MemoryWindow,
}

struct Lease(u64);
impl Drop for Lease {
    fn drop(&mut self) {
        DISK.fetch_sub(self.0, Ordering::Relaxed);
    }
}

#[cfg(windows)]
fn enough_space(dir: &Path, bytes: u64) -> bool {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            available: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let path = dir.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let mut free = 0u64;
    // SAFETY: path is NUL-terminated, free is writable and the other outputs
    // are optional. Both buffers remain live for this synchronous call.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    ok != 0 && free >= bytes + 256 * 1024 * 1024
}

#[cfg(not(windows))]
fn enough_space(_dir: &Path, _bytes: u64) -> bool {
    true
}

struct Scratch {
    file: File,
    _lease: Lease,
}

impl Scratch {
    fn create(capacity: u64) -> Option<Self> {
        if capacity == 0 || capacity > WINDOW {
            return None;
        }
        let dir = std::env::temp_dir();
        if !dir.is_absolute() || !enough_space(&dir, capacity) {
            return None;
        }
        DISK.try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
            used.checked_add(capacity).filter(|&n| n <= TOTAL_DISK)
        })
        .ok()?;
        let lease = Lease(capacity);
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let path = dir.join(format!(
            "sg-blob-{}-{stamp}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x04000000;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
            options
                .share_mode(0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).ok()?;
        #[cfg(not(windows))]
        std::fs::remove_file(&path).ok()?;
        Some(Self {
            file,
            _lease: lease,
        })
    }
}

enum Buffer {
    Disk(Scratch),
    Ram(Vec<u8>),
}
struct Cached {
    range: Range<u64>,
    data: Buffer,
}

fn window(size: u64, offset: u64, capacity: u64) -> Range<u64> {
    let length = capacity.min(size);
    let before = offset.saturating_sub(length / 8).min(size - length);
    before..before + length
}

fn read_at(file: &mut File, offset: u64, dest: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(dest)?;
    Ok(())
}

impl Cached {
    fn covers(&self, request: &Range<u64>) -> bool {
        self.range.start <= request.start && request.end <= self.range.end
    }
    fn read(&mut self, offset: u64, dest: &mut [u8]) -> Result<()> {
        let at = offset - self.range.start;
        match &mut self.data {
            Buffer::Disk(temp) => read_at(&mut temp.file, at, dest),
            Buffer::Ram(data) => {
                let start = at as usize;
                dest.copy_from_slice(&data[start..start + dest.len()]);
                Ok(())
            }
        }
    }
}

struct LiveFile {
    file: Mutex<File>,
    id: FileIdentity,
    root: PathBuf,
    modified: SystemTime,
}

enum Storage {
    Memory(Box<[u8]>),
    Live(LiveFile),
    Object {
        repo: Repository,
        prefix: Box<[u8]>,
        cache: Mutex<Option<Cached>>,
    },
}

pub struct PagedFile {
    size: u64,
    path: PathBuf,
    source: PreviewSource,
    oid: Option<String>,
    binary: bool,
    storage: Storage,
}

impl Repository {
    /// Consume the exact side returned by preview_change. A worktree handle
    /// permits external editing, but the next read refuses a changed file.
    pub fn paged_file(&self, file: PreviewFile, cancel: &CancelToken) -> Result<PagedFile> {
        cancel.check()?;
        file_path(&file.path)?;
        let mut bytes = match file.content {
            PreviewContent::Bytes(data) if data.len() as u64 == file.size => data,
            PreviewContent::Prefix(data)
                if data.len() == PREVIEW_PREFIX && data.len() as u64 <= file.size =>
            {
                data
            }
            PreviewContent::Lfs { .. } => return Err(invalid("LFS 指针不包含可分页的对象内容")),
            _ => return Err(invalid("文件大小与预览内容不一致")),
        };
        let binary = bytes.contains(&0);
        let storage = if file.source == PreviewSource::WorkingTree {
            self.require_checkout()?;
            let path = self.root.join(&file.path);
            let meta = worktree_meta(&self.root, &file.path)?.ok_or_else(changed)?;
            let id = FileIdentity::single_file(&path)?;
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
            }
            let mut opened = options.open(&path)?;
            if FileIdentity::opened_file(&opened)? != id
                || meta.len() != file.size
                || !path.canonicalize()?.starts_with(self.root.canonicalize()?)
                || path
                    .canonicalize()?
                    .starts_with(self.common_dir.canonicalize()?)
            {
                return Err(changed());
            }
            bytes.truncate(PREVIEW_PREFIX);
            let mut sample = vec![0; bytes.len()];
            opened.read_exact(&mut sample)?;
            if sample != bytes || opened.metadata()?.modified()? != meta.modified()? {
                return Err(changed());
            }
            Storage::Live(LiveFile {
                file: Mutex::new(opened),
                id,
                root: self.root.clone(),
                modified: meta.modified()?,
            })
        } else {
            if !file.oid.as_deref().is_some_and(is_oid)
                || !matches!(file.mode.as_deref(), Some("100644" | "100755"))
            {
                return Err(invalid("缺少普通文件对象 ID 或模式"));
            }
            if file.size <= SMALL && file.size == bytes.len() as u64 {
                Storage::Memory(bytes.into_boxed_slice())
            } else {
                bytes.truncate(PREVIEW_PREFIX);
                Storage::Object {
                    repo: self.clone(),
                    prefix: bytes.into_boxed_slice(),
                    cache: Mutex::new(None),
                }
            }
        };
        Ok(PagedFile {
            size: file.size,
            path: file.path,
            source: file.source,
            oid: file.oid,
            binary,
            storage,
        })
    }
}

impl PagedFile {
    pub fn len(&self) -> u64 {
        self.size
    }
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn source(&self) -> &PreviewSource {
        &self.source
    }
    pub fn oid(&self) -> Option<&str> {
        self.oid.as_deref()
    }
    pub fn is_binary(&self) -> bool {
        self.binary
    }
    pub fn storage(&self) -> PreviewStorage {
        match &self.storage {
            Storage::Memory(_) => PreviewStorage::Memory,
            Storage::Live(_) => PreviewStorage::WorkingTree,
            Storage::Object { cache, .. } => {
                match cache.try_lock().ok().as_deref().and_then(|c| c.as_ref()) {
                    None => PreviewStorage::Prefix,
                    Some(Cached {
                        data: Buffer::Disk(_),
                        ..
                    }) => PreviewStorage::TemporaryWindow,
                    Some(Cached {
                        data: Buffer::Ram(_),
                        ..
                    }) => PreviewStorage::MemoryWindow,
                }
            }
        }
    }

    fn stable(&self) -> Result<()> {
        if let Storage::Live(live) = &self.storage {
            let full = live.root.join(&self.path);
            let meta = worktree_meta(&live.root, &self.path)?.ok_or_else(changed)?;
            if meta.len() != self.size
                || meta.modified()? != live.modified
                || FileIdentity::single_file(&full)? != live.id
            {
                return Err(changed());
            }
        }
        Ok(())
    }

    /// Read an exact, bounded half-open byte range. The caller can include a
    /// small decoding overlap on either side of its logical viewport.
    pub fn read(&self, range: Range<u64>, cancel: &CancelToken) -> Result<Vec<u8>> {
        cancel.check()?;
        if range.end > self.size
            || range.start > range.end
            || range.end - range.start > PAGE_READ_LIMIT as u64
        {
            return Err(invalid("请求的字节范围超出文件或分页读取上限"));
        }
        self.stable()?;
        let mut data = vec![0; (range.end - range.start) as usize];
        if !data.is_empty() {
            self.read_into(range.start, &mut data, cancel)?;
        }
        self.stable()?;
        cancel.check()?;
        Ok(data)
    }

    fn read_into(&self, offset: u64, data: &mut [u8], cancel: &CancelToken) -> Result<()> {
        let end = offset + data.len() as u64;
        match &self.storage {
            Storage::Memory(bytes) => data.copy_from_slice(&bytes[offset as usize..end as usize]),
            Storage::Live(live) => {
                let mut file = live.file.lock().unwrap_or_else(|e| e.into_inner());
                read_at(&mut file, offset, data)?;
            }
            Storage::Object {
                repo,
                prefix,
                cache,
            } => {
                if end <= prefix.len() as u64 {
                    data.copy_from_slice(&prefix[offset as usize..end as usize]);
                    return Ok(());
                }
                let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                cancel.check()?;
                if !cache.as_ref().is_some_and(|c| c.covers(&(offset..end))) {
                    *cache = None;
                    let scratch = Scratch::create(self.size.min(WINDOW));
                    let target = window(
                        self.size,
                        offset,
                        if scratch.is_some() { WINDOW } else { SMALL },
                    );
                    let mut buffer = scratch.map_or_else(
                        || Buffer::Ram(Vec::with_capacity(SMALL as usize)),
                        Buffer::Disk,
                    );
                    self.stream_blob(repo, target.clone(), cancel, |_, chunk| {
                        match &mut buffer {
                            Buffer::Disk(t) => t.file.write_all(chunk)?,
                            Buffer::Ram(v) => v.extend_from_slice(chunk),
                        }
                        Ok(true)
                    })?;
                    *cache = Some(Cached {
                        range: target,
                        data: buffer,
                    });
                }
                cache.as_mut().unwrap().read(offset, data)?;
            }
        }
        Ok(())
    }

    /// Stream the chosen Git object. Stop the producer as soon as a bounded
    /// window or a search hit is complete instead of draining a huge tail.
    fn stream_blob(
        &self,
        repo: &Repository,
        range: Range<u64>,
        cancel: &CancelToken,
        mut consume: impl FnMut(u64, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        let oid = self
            .oid
            .as_deref()
            .ok_or_else(|| invalid("缺少分页对象 ID"))?;
        let mut cmd = repo.command("cat-file");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .args(["blob", oid]);
        let mut stopped = false;
        let outcome = process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut bytes = vec![0; STREAM_CHUNK];
            let mut start = 0;
            while start < range.end {
                cancel.check()?;
                let n = (range.end - start).min(STREAM_CHUNK as u64) as usize;
                reader.read_exact(&mut bytes[..n])?;
                let skip = range.start.saturating_sub(start).min(n as u64) as usize;
                if skip < n && !consume(start + skip as u64, &bytes[skip..n])? {
                    stopped = true;
                    break;
                }
                start += n as u64;
            }
            if stopped || range.end < self.size {
                stopped = true;
                return Err(Error::new(ErrorKind::OutputLimit, "Preview range complete"));
            }
            if reader.read(&mut bytes[..1])? != 0 {
                return Err(invalid("Git 对象长度与预览不一致"));
            }
            Ok(())
        });
        match outcome {
            Err(e) if stopped && e.kind == ErrorKind::OutputLimit => Ok(()),
            other => other,
        }
    }

    /// Stream a range with bounded buffers. A range wider than the active
    /// cache is read in one pass, never by reopening Git for every chunk.
    pub fn visit(
        &self,
        range: Range<u64>,
        cancel: &CancelToken,
        mut consume: impl FnMut(u64, &[u8]) -> Result<bool>,
    ) -> Result<()> {
        cancel.check()?;
        if range.start > range.end || range.end > self.size {
            return Err(invalid("读取范围无效"));
        }
        self.stable()?;
        if let Storage::Object {
            repo,
            prefix,
            cache,
        } = &self.storage
            && range.end > prefix.len() as u64
            && !cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|c| c.covers(&range))
        {
            self.stream_blob(repo, range, cancel, consume)?;
        } else {
            let mut offset = range.start;
            let mut data = vec![0; STREAM_CHUNK];
            while offset < range.end {
                cancel.check()?;
                let n = (range.end - offset).min(STREAM_CHUNK as u64) as usize;
                self.read_into(offset, &mut data[..n], cancel)?;
                if !consume(offset, &data[..n])? {
                    break;
                }
                offset += n as u64;
            }
        }
        self.stable()?;
        cancel.check()
    }

    /// Find exact bytes with wraparound. Forward includes starts >= cursor,
    /// backward selects starts < cursor. Advancing by one **byte** permits
    /// overlapping matches without losing or duplicating a boundary hit.
    pub fn find(
        &self,
        needle: &[u8],
        scope: Range<u64>,
        cursor: u64,
        backward: bool,
        cancel: &CancelToken,
    ) -> Result<Option<Range<u64>>> {
        self.find_aligned(needle, scope, cursor, backward, 1, cancel)
    }

    /// UTF-16 text matches must start on code units in the complete file,
    /// regardless of the current page or the starting byte of the search.
    pub fn find_utf16(
        &self,
        needle: &[u8],
        scope: Range<u64>,
        cursor: u64,
        backward: bool,
        cancel: &CancelToken,
    ) -> Result<Option<Range<u64>>> {
        if !needle.len().is_multiple_of(2) {
            return Err(invalid("UTF-16 搜索需要完整码元"));
        }
        self.find_aligned(needle, scope, cursor, backward, 2, cancel)
    }

    fn find_aligned(
        &self,
        needle: &[u8],
        scope: Range<u64>,
        cursor: u64,
        backward: bool,
        alignment: u64,
        cancel: &CancelToken,
    ) -> Result<Option<Range<u64>>> {
        if needle.is_empty() || needle.len() > MAX_NEEDLE {
            return Err(invalid("搜索内容必须为 1 至 4096 个字节"));
        }
        if scope.start > scope.end || scope.end > self.size {
            return Err(invalid("搜索范围无效"));
        }
        if scope.end - scope.start < needle.len() as u64 {
            cancel.check()?;
            self.stable()?;
            return Ok(None);
        }
        cancel.check()?;
        let mut seekable = true;
        if let Storage::Object { cache, prefix, .. } = &self.storage
            && scope.end > prefix.len() as u64
        {
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            cancel.check()?;
            seekable = guard.as_ref().is_some_and(|c| c.covers(&scope));
            if !seekable {
                // A whole-blob search need not decompress from byte zero when
                // the nearest match is already visible. Copy at most one chunk
                // under the cache lock. Never spool a new window to probe it.
                let span =
                    |available| resident_span(&scope, cursor, needle.len(), backward, available);
                let resident = if let Some(cache) = guard.as_mut()
                    && let Some(range) = span(&cache.range)
                {
                    let mut data = vec![0; (range.end - range.start) as usize];
                    cache.read(range.start, &mut data)?;
                    Some((range.start, data))
                } else {
                    span(&(0..prefix.len() as u64)).map(|range| {
                        (
                            range.start,
                            prefix[range.start as usize..range.end as usize].to_vec(),
                        )
                    })
                };
                drop(guard);
                if let Some((at, data)) = resident {
                    let hit = search::nearest(&data, at, needle, backward, alignment);
                    cancel.check()?;
                    if let Some(hit) = hit {
                        return Ok(Some(hit..hit + needle.len() as u64));
                    }
                }
                // A miss proves nothing outside the resident bytes. Keep one
                // ordinary stream pass, including any boundary-spanning hit.
            }
        }
        let reverse = backward && seekable;
        let reversed;
        let needle = if reverse {
            reversed = needle.iter().rev().copied().collect::<Vec<_>>();
            reversed.as_slice()
        } else {
            needle
        };
        let mut matcher = Kmp::new(needle);
        if reverse {
            // Search a seekable file from the cursor, once around the ring.
            // Candidate intervals describe start bytes. Their tails overlap
            // by N-1, but no candidate is visited twice, even at chunk seams.
            self.stable()?;
            cancel.check()?;
            let length = needle.len() as u64;
            let limit = scope.end - length + 1;
            let pivot = cursor.clamp(scope.start, limit);
            let mut buffer = vec![0; STREAM_CHUNK.min((scope.end - scope.start) as usize)];
            for starts in [scope.start..pivot, pivot..limit] {
                if starts.is_empty() {
                    continue;
                }
                matcher.reset();
                let mut end = starts.end + (length - 1);
                while end > starts.start {
                    cancel.check()?;
                    let begin = end.saturating_sub(buffer.len() as u64).max(starts.start);
                    let chunk = &mut buffer[..(end - begin) as usize];
                    self.read_into(begin, chunk, cancel)?;
                    for (i, &b) in chunk.iter().enumerate().rev() {
                        if matcher.advance(b) {
                            let hit = begin + i as u64;
                            if hit.is_multiple_of(alignment) {
                                self.stable()?;
                                cancel.check()?;
                                return Ok(Some(hit..hit + length));
                            }
                        }
                    }
                    end = begin;
                }
            }
            self.stable()?;
            cancel.check()?;
            return Ok(None);
        }
        let (mut first, mut last, mut previous, mut next) = (None, None, None, None);
        let mut scan = |at: u64, chunk: &[u8]| {
            for (i, &b) in chunk.iter().enumerate() {
                if matcher.advance(b) {
                    let hit = at + i as u64 + 1 - needle.len() as u64;
                    if !hit.is_multiple_of(alignment) {
                        continue;
                    }
                    first.get_or_insert(hit);
                    last = Some(hit);
                    if hit < cursor {
                        previous = Some(hit);
                    } else {
                        next.get_or_insert(hit);
                        if !backward || previous.is_some() {
                            return Ok(false);
                        }
                    }
                }
            }
            Ok(true)
        };
        let split = cursor.clamp(scope.start, scope.end);
        if seekable && !backward && split > scope.start {
            self.visit(split..scope.end, cancel, &mut scan)?;
            if next.is_none() {
                // Include up to N-1 bytes to match a needle spanning the
                // wrap point, but never repeat a candidate start.
                let end = split.saturating_add(needle.len() as u64 - 1).min(scope.end);
                return self.find_aligned(
                    needle,
                    scope.start..end,
                    scope.start,
                    false,
                    alignment,
                    cancel,
                );
            }
        } else {
            self.visit(scope, cancel, &mut scan)?;
        }
        let found = if backward {
            previous.or(last)
        } else {
            next.or(first)
        };
        Ok(found.map(|at| at..at + needle.len() as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(bytes: Vec<u8>) -> PagedFile {
        PagedFile {
            size: bytes.len() as u64,
            path: "test".into(),
            source: PreviewSource::Index,
            oid: None,
            binary: false,
            storage: Storage::Memory(bytes.into_boxed_slice()),
        }
    }
    #[test]
    #[ignore = "Manual Release timing. No Git or filesystem access."]
    fn measure_near_tail_reverse_search() {
        use std::{hint::black_box, time::Instant};
        let mut bytes = vec![0; 16 * 1024 * 1024];
        let hit = bytes.len() - 13;
        bytes[hit..hit + 4].copy_from_slice(b"tail");
        let data = memory(bytes);
        let token = CancelToken::new();
        let search = || {
            data.find(b"tail", 0..data.len(), data.len(), true, &token)
                .unwrap()
                .unwrap()
        };
        assert_eq!(search().start, hit as u64);
        let mut nanos = [0; 11];
        for elapsed in &mut nanos {
            let start = Instant::now();
            black_box(search());
            *elapsed = start.elapsed().as_nanos();
        }
        nanos.sort_unstable();
        eprintln!(
            "reverse_near_tail median_ns={} min_ns={} max_ns={}",
            nanos[5], nanos[0], nanos[10]
        );
    }

    #[test]
    fn aligned_search_ignores_false_odd_hits_and_wraps_across_stream_chunks() {
        let mut data = vec![1; STREAM_CHUNK + 14];
        let needle = [0x61, 0, 0x62, 0];
        for pos in [1, 8, STREAM_CHUNK - 2, STREAM_CHUNK + 5] {
            data[pos..pos + 4].copy_from_slice(&needle);
        }
        let token = CancelToken::new();
        let file = memory(data);
        let search = |cursor, backward| {
            file.find_utf16(&needle, 0..file.len(), cursor, backward, &token)
                .unwrap()
                .unwrap()
                .start
        };
        let end = STREAM_CHUNK as u64 - 2;
        assert_eq!(search(0, false), 8);
        assert_eq!(search(9, false), end);
        assert_eq!(search(end + 1, false), 8);
        assert_eq!(search(end, true), 8);
        assert_eq!(search(8, true), end);
        assert_eq!(search(file.len(), true), end);
        assert_eq!(
            file.find(&needle, 0..file.len(), 0, false, &token)
                .unwrap()
                .unwrap()
                .start,
            1
        );
        assert!(
            file.find_utf16(&needle[..3], 0..file.len(), 0, true, &token)
                .is_err()
        );
    }

    #[test]
    fn reversed_chunks_match_naive_overlapping_windows_for_every_cursor() {
        let token = CancelToken::new();
        for sample in [b"abababacabab".as_slice(), b"aaaaa", b"xyabzzab", b"zzz"] {
            let file = memory(sample.to_vec());
            for pattern in [b"ab".as_slice(), b"aa", b"x", b"ba", b"abab", b"zz"] {
                for from in 0..sample.len() {
                    for cursor in 0..=sample.len() + 1 {
                        let hits = sample
                            .windows(pattern.len())
                            .enumerate()
                            .filter(|(i, s)| *i >= from && *s == pattern)
                            .map(|(i, _)| i)
                            .collect::<Vec<_>>();
                        let expected = hits
                            .iter()
                            .rev()
                            .find(|&&i| i < cursor)
                            .or_else(|| hits.last())
                            .map(|&i| i as u64);
                        let actual = file
                            .find(
                                pattern,
                                from as u64..file.len(),
                                cursor as u64,
                                true,
                                &token,
                            )
                            .unwrap()
                            .map(|h| h.start);
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn overlapping_hits_include_the_stream_seam_only_once() {
        let mut bytes = vec![0; STREAM_CHUNK + 4];
        let offset = STREAM_CHUNK - 2;
        bytes[offset..offset + 5].fill(0x55);
        let data = memory(bytes);
        let token = CancelToken::new();
        let first = offset as u64;
        let search = |from, back| {
            data.find(&[0x55; 3], 0..data.len(), from, back, &token)
                .unwrap()
                .unwrap()
                .start
        };
        assert_eq!(search(0, false), first);
        assert_eq!(search(first + 1, false), first + 1);
        assert_eq!(search(first + 2, false), first + 2);
        assert_eq!(search(first + 3, false), first);
        assert_eq!(search(first, true), first + 2);
        assert_eq!(search(first + 2, true), first + 1);
        assert!(
            data.find(&[0x55; 3], 0..STREAM_CHUNK as u64, 0, false, &token)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn seek_and_search_enforce_requested_limits_and_reject_cancelled_reads() {
        let file = memory(vec![0; PAGE_READ_LIMIT + 1]);
        let token = CancelToken::new();
        assert!(file.read(0..file.len(), &token).is_err());
        assert!(file.read(file.len()..file.len() + 1, &token).is_err());
        assert!(
            file.read(file.len()..file.len(), &token)
                .unwrap()
                .is_empty()
        );
        assert!(file.find(&[], 0..file.len(), 0, false, &token).is_err());
        assert!(
            file.find(&vec![1; MAX_NEEDLE + 1], 0..file.len(), 0, false, &token)
                .is_err()
        );
        token.cancel();
        assert_eq!(
            file.read(0..1, &token).unwrap_err().kind,
            ErrorKind::Cancelled
        );
    }

    #[test]
    fn window_never_exceeds_budget_or_misses_requested_bytes() {
        for size in [
            0,
            1,
            SMALL,
            WINDOW - 1,
            WINDOW,
            WINDOW + 1,
            WINDOW * 8,
            u64::MAX,
        ] {
            for capacity in [SMALL, WINDOW] {
                for offset in [
                    0,
                    size / 3,
                    size / 2,
                    size.saturating_sub(PAGE_READ_LIMIT as u64),
                ] {
                    let range = window(size, offset, capacity);
                    assert!(range.start <= offset);
                    assert!(range.end >= offset.saturating_add(PAGE_READ_LIMIT as u64).min(size));
                    assert!(range.end <= size && range.end - range.start <= capacity);
                }
            }
        }
    }
}
