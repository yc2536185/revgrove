//! Bounded image and binary documents. Decoding stays on the Git worker;
//! the GPUI thread only receives static render images and short metadata.

use super::*;
use ::image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use revgrove_git::{
    CancelToken, LfsPreview, PreviewContent, PreviewFile, PreviewPair, PreviewSource,
};
use std::{
    fmt::Write as _,
    io::Cursor,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use ui::*;

mod blend;
mod geometry;
mod panel;
mod pixels;
mod surface;

use geometry::{Camera, Dimensions, Viewport};

const MAX_EDGE: u32 = 8192;
const MAX_PIXELS: u64 = 8 * 1024 * 1024;
const DECODE_BYTES: u64 = 80 * 1024 * 1024;
const MASK_EDGE: u32 = 1536;
pub(crate) const MAX_PATCH_ROWS: usize = 500_000;
const RETAINED_LIMIT: usize = 96 * 1024 * 1024;
static RETAINED: AtomicUsize = AtomicUsize::new(0);
// Prevent several tabs from allocating full-size pixel buffers at once.
static DECODE: Mutex<()> = Mutex::new(());

fn image_name(path: &Path) -> bool {
    path.extension()
        .and_then(|v| v.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "jfif" | "gif" | "webp" | "bmp" | "ico"
            )
        })
}

/// Historical comparisons are based on verified tree entries. Do not
/// convert LFS pointers, incomplete bytes or a textual file named .png.
/// A corrupted image with a valid header is handled by the bounded decoder.
pub(crate) fn historical_picture(pair: &PreviewPair) -> bool {
    let mut found = false;
    for file in pair.old.iter().chain(&pair.new) {
        let PreviewContent::Bytes(bytes) = &file.content else {
            return false;
        };
        if !matches!(file.source, PreviewSource::Tree(_))
            || !matches!(file.mode.as_deref(), Some("100644" | "100755"))
            || file.oid.is_none()
            || file.size != bytes.len() as u64
            || file.size > revgrove_git::PREVIEW_LIMIT
            || file.is_lfs_pointer()
        {
            return false;
        }
        if !bytes.is_empty() {
            use ImageFormat::*;
            if !matches!(
                ::image::guess_format(bytes),
                Ok(Png | Jpeg | Gif | WebP | Bmp | Ico)
            ) {
                return false;
            }
            found = true;
        }
    }
    found
}

fn cancelled(c: &CancelToken) -> revgrove_git::Result<()> {
    if c.is_cancelled() {
        Err(revgrove_git::Error {
            kind: revgrove_git::ErrorKind::Cancelled,
            message: "已取消预览".into(),
            code: None,
        })
    } else {
        Ok(())
    }
}

/// Read potential images before asking for a text diff. This avoids external
/// conversions and smudge filters and keeps large compressed input bounded.
pub(crate) fn load(
    repo: &Repository,
    target: &DiffTarget,
    change: &Change,
    options: &revgrove_git::DiffOptions,
    cancel: &CancelToken,
) -> revgrove_git::Result<Payload> {
    if !change.is_conflicted()
        && (image_name(&change.path) || change.old_path.as_ref().is_some_and(|p| image_name(p)))
    {
        return ImageDiff::decode_pair(
            Some(repo),
            repo.preview_change(target, change, cancel)?,
            cancel,
        );
    }
    let bytes = match repo.diff_change_with_options(target, change, options, cancel) {
        Ok(raw) => raw,
        Err(e) if e.kind == revgrove_git::ErrorKind::OutputLimit && !change.is_conflicted() => {
            return crate::paged_view::load(
                repo,
                repo.preview_change(target, change, cancel)?,
                Some("差异超过 64 MiB"),
                cancel,
            );
        }
        Err(e) => return Err(e),
    };
    if !change.is_conflicted()
        && let Some(reason) = text_limit(&bytes)
    {
        drop(bytes);
        return crate::paged_view::load(
            repo,
            repo.preview_change(target, change, cancel)?,
            Some(reason),
            cancel,
        );
    }
    let possible_lfs = bytes[..bytes.len().min(4096)]
        .split(|&b| b == b'\n')
        .any(|line| {
            line.get(1..)
                .is_some_and(|text| text.starts_with(b"version https://git-lfs.github.com/spec/v1"))
        });
    let doc = if options.ignore_whitespace || options.ignore_cr_at_eol {
        DiffDocument::parse_for_display(bytes)
    } else {
        DiffDocument::parse(bytes)
    };
    if !change.is_conflicted() && (doc.is_binary() || possible_lfs) {
        let pair = repo.preview_change(target, change, cancel)?;
        if doc.is_binary()
            || pair
                .old
                .iter()
                .chain(&pair.new)
                .any(|f| matches!(&f.content, PreviewContent::Lfs { .. }))
        {
            return ImageDiff::decode_pair(Some(repo), pair, cancel);
        }
    }
    doc.split_len();
    Ok(Payload::Patch(Arc::new(doc)))
}

pub(crate) fn text_limit(bytes: &[u8]) -> Option<&'static str> {
    if too_many_rows(bytes) {
        Some("差异超过 50 万行")
    } else if bytes.len() > 1024 * 1024
        && bytes
            .split(|&b| b == b'\n')
            .any(|line| line.len() > 1024 * 1024)
    {
        Some("单行超过 1 MiB")
    } else {
        None
    }
}

fn too_many_rows(bytes: &[u8]) -> bool {
    if bytes.len() <= MAX_PATCH_ROWS {
        return false;
    }
    bytes
        .split_inclusive(|&b| b == b'\n')
        .nth(MAX_PATCH_ROWS)
        .is_some()
}

struct Tile {
    image: Arc<RenderImage>,
    bytes: usize,
    opaque: bool,
}
impl Drop for Tile {
    fn drop(&mut self) {
        RETAINED.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}
impl Tile {
    fn new(mut data: RgbaImage) -> Option<Self> {
        let bytes = data.as_raw().len();
        RETAINED
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                n.checked_add(bytes)
                    .filter(|&total| total <= RETAINED_LIMIT)
            })
            .ok()?;
        // GPUI expects unpremultiplied BGRA rather than the decoder's RGBA.
        let mut opaque = true;
        for pixel in data.as_chunks_mut::<4>().0 {
            opaque &= pixel[3] == 255;
            pixel.swap(0, 2);
        }
        Some(Self {
            image: Arc::new(RenderImage::new(vec![Frame::new(data)])),
            bytes,
            opaque,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum View {
    Both,
    Old,
    New,
    Overlay,
    Split,
    Difference,
}

pub(crate) struct ImageDiff {
    old: Option<FileView>,
    new: Option<FileView>,
    delta: Option<Delta>,
    state: ViewState,
    viewport: Arc<Mutex<Option<Viewport>>>,
    drag: Option<surface::Drag>,
    blending: bool,
    sample: Option<(u32, u32)>,
    limit: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(crate) struct ViewState {
    mode: View,
    alpha: f32,
    dark: bool,
    camera: Camera,
    divider: f32,
}

struct FileView {
    path: PathBuf,
    source: PreviewSource,
    oid: Option<String>,
    mode: Option<String>,
    size: u64,
    description: String,
    lfs: Option<LfsInfo>,
    hex: String,
    tile: Option<Tile>,
    dimensions: Option<(u32, u32)>,
}
struct Decoded {
    info: FileView,
    rgba: Option<RgbaImage>,
}

struct LfsInfo {
    oid: String,
    status: &'static str,
    verified: bool,
}

struct Delta {
    tile: Tile,
    counts: pixels::Counts,
}

fn format_size(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KiB", size as f64 / 1024.)
    } else if size < 1024 * 1024 * 1024 {
        format!("{:.2} MiB", size as f64 / 1_048_576.)
    } else {
        format!("{:.2} GiB", size as f64 / 1_073_741_824.)
    }
}

fn hex_view(data: &[u8]) -> String {
    let mut output = String::new();
    for (row, bytes) in data[..data.len().min(256)].chunks(16).enumerate() {
        if row != 0 {
            output.push('\n');
        }
        let _ = write!(output, "{:04X}  ", row * 16);
        for i in 0..16 {
            if i == 8 {
                output.push(' ');
            }
            if let Some(b) = bytes.get(i) {
                let _ = write!(output, "{b:02X} ");
            } else {
                output.push_str("   ");
            }
        }
        output.push(' ');
        for &b in bytes {
            output.push(if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '.'
            });
        }
    }
    output
}

fn mask_size((w, h): (u32, u32)) -> (u32, u32) {
    let size = w.max(h);
    if u64::from(w) * u64::from(h) <= MAX_PIXELS {
        (w, h)
    } else {
        ((w * MASK_EDGE / size).max(1), (h * MASK_EDGE / size).max(1))
    }
}

fn decode(bytes: &[u8]) -> Result<(ImageFormat, RgbaImage), &'static str> {
    use ImageFormat::*;
    if bytes.len() as u64 > revgrove_git::PREVIEW_LIMIT {
        return Err("文件超过 16 MiB");
    }
    let format = ::image::guess_format(bytes).map_err(|_| "无法识别图像签名")?;
    if !matches!(format, Png | Jpeg | Gif | WebP | Bmp | Ico) {
        return Err("此图像格式未启用");
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(DECODE_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let reason = |e: ::image::ImageError| match e {
        ::image::ImageError::Limits(_) => "图像尺寸或解码内存超过限制",
        _ => "图像数据不完整或格式无效",
    };
    let decoder = reader.into_decoder().map_err(reason)?;
    let (w, h) = decoder.dimensions();
    if w == 0
        || h == 0
        || w > MAX_EDGE
        || h > MAX_EDGE
        || u64::from(w) * u64::from(h) > MAX_PIXELS
        || decoder.total_bytes() > DECODE_BYTES
    {
        return Err("图像超过 8192 边长或 8388608 像素限制");
    }
    // Use the first frame only. In particular, never collect an animated GIF.
    let decoded = DynamicImage::from_decoder(decoder).map_err(reason)?;
    if decoded.width() != w || decoded.height() != h {
        return Err("图像尺寸校验失败");
    }
    Ok((format, decoded.into_rgba8()))
}

impl Decoded {
    fn read(
        file: &PreviewFile,
        repo: Option<&Repository>,
        cancel: &CancelToken,
    ) -> revgrove_git::Result<Self> {
        cancelled(cancel)?;
        let local = match (&file.content, repo) {
            (PreviewContent::Lfs { oid, size }, Some(repo)) => {
                Some(repo.local_lfs_preview(oid, *size, cancel)?)
            }
            _ => None,
        };
        cancelled(cancel)?;
        Ok(Self::from_content(file, local))
    }

    fn from_content(file: &PreviewFile, local: Option<LfsPreview>) -> Self {
        let mut info = FileView {
            path: file.path.clone(),
            source: file.source.clone(),
            oid: file.oid.clone(),
            mode: file.mode.clone(),
            size: file.size,
            description: String::new(),
            lfs: None,
            hex: String::new(),
            tile: None,
            dimensions: None,
        };
        let mut rgba = None;
        let bytes = match &file.content {
            PreviewContent::Lfs { oid, size } => {
                let (status, bytes) = match local.as_ref() {
                    Some(LfsPreview::Verified(data)) => ("本机已校验", Some(data.as_slice())),
                    Some(LfsPreview::Missing) => ("本机缺少对象", None),
                    Some(LfsPreview::Mismatch) => ("大小或 SHA-256 不符", None),
                    Some(LfsPreview::TooLarge) => ("对象超过 16 MiB", None),
                    Some(LfsPreview::CustomStorage) => ("自定义存储或配置未展开", None),
                    Some(LfsPreview::Unavailable) | None => ("本机存储不可用", None),
                };
                info.description = format!("LFS · {status} · 对象 {}", format_size(*size));
                info.lfs = Some(LfsInfo {
                    oid: oid.clone(),
                    status,
                    verified: bytes.is_some(),
                });
                bytes
            }
            PreviewContent::Prefix(bytes) => {
                info.description = "超过 16 MiB，仅读取 64 KiB 前缀".into();
                info.hex = hex_view(bytes);
                None
            }
            PreviewContent::Bytes(bytes) => Some(bytes.as_slice()),
        };
        if let Some(bytes) = bytes {
            if info.lfs.is_some() {
                info.description.push_str(" · ");
            }
            info.hex = hex_view(bytes);
            if bytes.is_empty() {
                info.description.push_str("空文件");
            } else if image_name(&info.path) || ::image::guess_format(bytes).is_ok() {
                match decode(bytes) {
                    Ok((fmt, decoded)) => {
                        let size = decoded.dimensions();
                        info.dimensions = Some(size);
                        let frame = if matches!(fmt, ImageFormat::Gif | ImageFormat::WebP) {
                            " · 首帧"
                        } else {
                            ""
                        };
                        let _ = write!(
                            info.description,
                            "{} · {}×{}{}",
                            format!("{fmt:?}").to_uppercase(),
                            size.0,
                            size.1,
                            frame
                        );
                        rgba = Some(decoded);
                    }
                    Err(reason) => info.description.push_str(reason),
                }
            } else {
                info.description.push_str("二进制文件");
            }
        }
        Self { info, rgba }
    }

    fn finish(self) -> FileView {
        let mut info = self.info;
        if let Some(data) = self.rgba {
            info.tile = Tile::new(data);
            if info.tile.is_none() {
                info.description
                    .push_str(" · 图片预览内存已满，请关闭其他预览后重试");
            }
        }
        info
    }
}

/// Keep both images at source resolution. An unusually large bounding rectangle
/// (e.g. comparing a tall image with a wide one) only reduces the change map.
fn difference(
    a: &RgbaImage,
    b: &RgbaImage,
    cancel: &CancelToken,
) -> revgrove_git::Result<(RgbaImage, pixels::Counts)> {
    let (w, h) = mask_size((a.width().max(b.width()), a.height().max(b.height())));
    let mut mask = RgbaImage::new(w, h);
    let counts = pixels::compare(
        (a.dimensions(), a.as_raw()),
        (b.dimensions(), b.as_raw()),
        ((w, h), &mut mask),
        || cancel.is_cancelled(),
    );
    cancelled(cancel)?;
    let counts = counts.ok_or_else(|| revgrove_git::Error {
        kind: revgrove_git::ErrorKind::InvalidInput,
        message: "图像像素布局无效".into(),
        code: None,
    })?;
    Ok((mask, counts))
}

impl ImageDiff {
    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some() || self.blending
    }

    /// A prefix is neither a valid patch nor proof that differences are
    /// contained in it. Exclude all patch staging paths for this projection.
    pub(crate) fn read_only(&self) -> bool {
        self.limit.is_some()
    }

    #[cfg(test)]
    fn load(pair: PreviewPair, cancel: &CancelToken) -> revgrove_git::Result<Payload> {
        Self::decode_pair(None, pair, cancel)
    }

    pub(crate) fn decode_pair(
        repo: Option<&Repository>,
        pair: PreviewPair,
        cancel: &CancelToken,
    ) -> revgrove_git::Result<Payload> {
        let lfs = pair
            .old
            .iter()
            .chain(&pair.new)
            .any(|file| matches!(file.content, PreviewContent::Lfs { .. }));
        let large = pair
            .old
            .iter()
            .chain(&pair.new)
            .any(|file| matches!(file.content, PreviewContent::Prefix(_)));
        if let Some(repo) = repo
            && large
        {
            return crate::paged_view::load(repo, pair, Some("文件超过 16 MiB"), cancel);
        }
        let _guard = DECODE.lock().unwrap_or_else(|e| e.into_inner());
        cancelled(cancel)?;
        let read = |file: &PreviewFile| Decoded::read(file, repo, cancel);
        let old = pair.old.as_ref().map(read).transpose()?;
        let new = pair.new.as_ref().map(read).transpose()?;
        cancelled(cancel)?;
        if let Some(repo) = repo
            && !lfs
            && old
                .iter()
                .chain(&new)
                .any(|f| f.rgba.is_none() && f.info.size > 0)
        {
            let reason = old
                .iter()
                .chain(&new)
                .find(|f| f.rgba.is_none() && image_name(&f.info.path))
                .map(|_| "图片数据无效或超过解码限制");
            return crate::paged_view::load(repo, pair, reason, cancel);
        }
        let mask = if let (Some(a), Some(b)) = (
            old.as_ref().and_then(|i| i.rgba.as_ref()),
            new.as_ref().and_then(|i| i.rgba.as_ref()),
        ) {
            Some(difference(a, b, cancel)?)
        } else {
            None
        };
        let old = old.map(Decoded::finish);
        cancelled(cancel)?;
        let new = new.map(Decoded::finish);
        cancelled(cancel)?;
        // A reduced mask is meaningful only with both source planes retained.
        // Do not stretch a union mask onto the surviving side after a budget
        // rejection of the larger image.
        let delta = mask
            .filter(|_| {
                old.as_ref().is_some_and(|s| s.tile.is_some())
                    && new.as_ref().is_some_and(|s| s.tile.is_some())
            })
            .and_then(|(data, counts)| Tile::new(data).map(|tile| Delta { tile, counts }));
        let mode = if old.is_none() {
            View::New
        } else if new.is_none() {
            View::Old
        } else {
            View::Both
        };
        Ok(Payload::Media(Box::new(Self {
            old,
            new,
            delta,
            state: ViewState {
                mode,
                alpha: 0.5,
                dark: true,
                camera: Camera::default(),
                divider: 0.5,
            },
            viewport: Default::default(),
            drag: None,
            blending: false,
            sample: None,
            limit: large.then_some("LFS 混合内容"),
        })))
    }

    fn sides(&self) -> [Option<&FileView>; 2] {
        [self.old.as_ref(), self.new.as_ref()]
    }

    fn visible_sizes(&self) -> impl Iterator<Item = Dimensions> + '_ {
        self.sides()
            .into_iter()
            .enumerate()
            .filter(|(i, _)| match self.state.mode {
                View::Old => *i == 0,
                View::New => *i == 1,
                _ => true,
            })
            .filter_map(|(_, side)| side)
            .filter(|side| side.tile.is_some())
            .filter_map(|side| side.dimensions)
    }

    fn plane(&self) -> Dimensions {
        self.visible_sizes()
            .fold((0, 0), |(w, h), (x, y)| (w.max(x), h.max(y)))
    }

    fn native_camera(&self) -> Camera {
        let plane = self.plane();
        let overlap = self
            .visible_sizes()
            .fold(plane, |(w, h), (x, y)| (w.min(x), h.min(y)));
        Camera::native(plane, overlap)
    }

    fn switch_mode(&mut self, mode: View) {
        self.blending = false;
        let before = self.plane();
        self.state.mode = mode;
        let after = self.plane();
        if before != after {
            // A single-pane fit should use that side's dimensions. Retain the
            // chosen magnification, but do not reuse pan from a different plane.
            self.state.camera.pan = if self.state.camera.zoom.is_some() {
                self.native_camera().pan
            } else {
                [0., 0.]
            };
        }
    }

    fn keep_content_visible(&mut self, view: Viewport) {
        let Some(frame) = view.layout(self.state.camera) else {
            return;
        };
        if !self.visible_sizes().any(|dims| {
            frame
                .visible(view.area, dims)
                .iter()
                .all(|(first, last)| first < last)
        }) {
            self.state.camera.pan = self.native_camera().pan;
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.sides()
            .into_iter()
            .flatten()
            .filter_map(|side| side.tile.as_ref())
            .chain(self.delta.as_ref().map(|delta| &delta.tile))
            .map(|t| t.bytes)
            .sum()
    }

    fn supports(&self, mode: View) -> bool {
        match mode {
            View::Both => self.old.is_some() && self.new.is_some(),
            View::Old => self.old.is_some(),
            View::New => self.new.is_some(),
            View::Overlay | View::Split => self
                .sides()
                .iter()
                .all(|s| s.is_some_and(|f| f.tile.is_some())),
            View::Difference => self.delta.is_some(),
        }
    }

    pub(crate) fn restore(&mut self, state: ViewState) {
        if self.supports(state.mode) {
            self.state = state;
        }
    }

    pub(crate) fn trace(&self, start: Instant) {
        if std::env::var_os("REVGROVE_TIMINGS").is_none() {
            return;
        }
        let (w, h) = self.plane();
        let mut message = format!("media-pixels plane={w}x{h} bytes={}", self.retained_bytes());
        if let Some(delta) = &self.delta {
            let c = delta.counts;
            let _ = write!(
                message,
                " changed={} total={} added={} removed={} alpha={}",
                c.changed, c.total, c.added, c.removed, c.alpha_only
            );
        }
        for side in self.sides().into_iter().flatten() {
            if let Some(lfs) = &side.lfs {
                let _ = write!(message, " lfs-verified={}", lfs.verified);
            }
        }
        trace(start, &message);
    }
}

impl Tab {
    /// Dormant tabs retain the view settings, never full-size image buffers.
    /// The old file request may have completed after the user switched tabs.
    pub(crate) fn suspend_image(&mut self) -> usize {
        if self
            .media
            .as_ref()
            .is_some_and(|media| media.retained_bytes() > 0)
            && let Some(media) = self.media.take()
        {
            self.resume_image = Some(media.state);
            return media.retained_bytes();
        }
        0
    }

    pub(crate) fn reload_image(&mut self, jobs: &Jobs) {
        if self.inspecting.is_none()
            && let (Some(index), Some(state)) = (self.file, self.resume_image)
        {
            if self.comparing_file_revisions() {
                // A historical pair can point to different paths on both
                // sides. Never replace it with the current working file.
                self.request_file_revisions(jobs);
            } else {
                self.select_file(index, jobs);
            }
            self.resume_image = Some(state);
        }
    }
}

impl FileView {
    fn heading(&self, i: usize, p: Colors, cx: &Context<Shell>) -> Div {
        let source = match &self.source {
            PreviewSource::Tree(id) => format!("提交 {}", short(id)),
            PreviewSource::Index => "暂存区".into(),
            PreviewSource::WorkingTree => "工作区".into(),
        };
        let mut title = row()
            .gap_1()
            .child(badge(p, if i == 0 { "旧" } else { "新" }))
            .child(source)
            .child(cut().flex_1().child(self.path.display().to_string()));
        if let Some(oid) = self.oid.clone() {
            title = title.child(
                btn(("blob-oid", i), p, false)
                    .child(format!("复制 OID  {}", short(&oid)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()));
                        s.notice = "已复制 Git 对象 ID".into();
                        cx.notify();
                    })),
            );
        }
        let mode = self
            .mode
            .as_deref()
            .map(|m| format!(" · {m}"))
            .unwrap_or_default();
        let file_size = if self.lfs.is_some() {
            format!("指针 {}", format_size(self.size))
        } else {
            format_size(self.size)
        };
        let mut info = row().gap_1().text_color(rgb(p.dim)).child(
            cut()
                .flex_1()
                .child(format!("{} · {file_size}{mode}", self.description)),
        );
        if let Some(lfs) = &self.lfs {
            let oid = lfs.oid.clone();
            info = info.child(
                btn(("lfs-oid", i), p, false)
                    .child("复制 LFS OID")
                    .tooltip(tip(format!("{}\nsha256:{oid}", self.description), p))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()));
                        s.notice = "已复制 LFS 对象 ID".into();
                        cx.notify();
                    })),
            );
        }
        col()
            .flex_1()
            .px_2()
            .py_1()
            .gap_1()
            .text_size(px(12.))
            .bg(rgb(p.panel))
            .border_r_1()
            .border_b_1()
            .border_color(rgb(p.line))
            .child(title)
            .child(info)
    }

    fn metadata(&self, i: usize, p: Colors) -> AnyElement {
        let mut box_view = col()
            .flex_1()
            .h_full()
            .border_r_1()
            .border_color(rgb(p.line))
            .id(("file-preview", i))
            .overflow_scroll()
            .text_size(px(12.))
            .p_3()
            .gap_2();
        if let Some(lfs) = &self.lfs {
            box_view = box_view
                .child(format!("Git LFS · {} · 未请求下载", lfs.status))
                .child(
                    div()
                        .font_family("Consolas")
                        .child(format!("sha256:{}", lfs.oid)),
                );
            if !lfs.verified {
                return box_view.into_any_element();
            }
        }
        if !self.hex.is_empty() {
            box_view = box_view
                .child(
                    div()
                        .text_color(rgb(p.dim))
                        .child("十六进制 · 最多显示前 256 字节"),
                )
                .child(
                    div()
                        .font_family("Consolas")
                        .whitespace_nowrap()
                        .child(self.hex.clone()),
                );
        } else {
            box_view = box_view.child("无内容");
        }
        box_view.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Decoded, ImageDiff, Payload, PreviewContent, PreviewFile, PreviewPair, PreviewSource, View,
        decode, difference, hex_view, mask_size,
    };
    use ::image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use revgrove_git::{CancelToken, LfsPreview};
    use std::io::Cursor;

    fn png(color: [u8; 4]) -> Vec<u8> {
        encode(RgbaImage::from_pixel(2, 2, Rgba(color)))
    }
    fn encode(image: RgbaImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }
    fn file(data: Vec<u8>) -> PreviewFile {
        PreviewFile {
            path: "样本.png".into(),
            source: PreviewSource::WorkingTree,
            oid: None,
            mode: None,
            size: data.len() as u64,
            content: PreviewContent::Bytes(data),
        }
    }

    #[test]
    fn history_images_require_intact_regular_tree_blobs_and_detect_renamed_files_by_content() {
        let make = || {
            let mut image = file(png([42, 37, 129, 156]));
            image.mode = Some("100644".into());
            image.oid = Some("d".repeat(40));
            image.source = PreviewSource::Tree("b".repeat(40));
            image
        };
        let mut pair = PreviewPair::default();
        assert!(!super::historical_picture(&pair));
        pair.old = Some(make());
        assert!(super::historical_picture(&pair));
        pair.new = Some(make());
        pair.new.as_mut().unwrap().path = "renamed.data".into();
        assert!(super::historical_picture(&pair));
        pair.old = None;
        assert!(super::historical_picture(&pair));
        let left = || PreviewPair {
            old: Some(make()),
            new: Some(make()),
        };
        for case in 0..6 {
            let mut pair = left();
            let file = pair.old.as_mut().unwrap();
            match case {
                0 => file.mode = Some("120000".into()),
                1 => file.source = PreviewSource::Index,
                2 => file.content = PreviewContent::Prefix(png([0; 4])),
                3 => {
                    file.content = PreviewContent::Lfs {
                        oid: "a".repeat(64),
                        size: 7,
                    }
                }
                4 => file.size += 1,
                _ => {
                    let text = b"plain text, even with a .png extension".to_vec();
                    file.size = text.len() as u64;
                    file.content = PreviewContent::Bytes(text);
                }
            }
            assert!(!super::historical_picture(&pair));
        }
    }

    #[test]
    fn overlay_uses_the_existing_tiles_and_preserves_the_common_canvas_at_both_ends() {
        for (width, alpha, expected) in [
            (3, 255, [1., 0.25]),
            (1, 255, [0.75, 1.]),
            (3, 0, [1., 0.25]),
        ] {
            let pair = PreviewPair {
                old: Some(file(png([255, 0, 0, 255]))),
                new: Some(file(encode(RgbaImage::from_pixel(
                    width,
                    2,
                    Rgba([0, 255, 0, alpha]),
                )))),
            };
            let Payload::Media(mut m) = ImageDiff::load(pair, &CancelToken::new()).unwrap() else {
                panic!()
            };
            let used = m.retained_bytes();
            m.switch_mode(View::Overlay);
            let plane = m.plane();
            m.state.alpha = 0.25;
            assert_eq!(m.blend_layers().opacity, expected);
            assert_eq!(m.blend_layers().flatten_new, width == 3 && alpha == 0);
            for (amount, layers) in [(0., [1., 0.]), (1., [0., 1.])] {
                m.state.alpha = amount;
                assert_eq!(m.blend_layers().opacity, layers);
                assert_eq!(m.plane(), plane);
                assert_eq!(m.retained_bytes(), used);
            }
            m.blending = true;
            m.switch_mode(View::Split);
            assert!(!m.blending);
            assert_eq!(m.blend_layers().opacity, [1., 1.]);
        }
    }

    #[test]
    fn crossed_images_center_on_real_pixels_and_report_exact_aggregate_members() {
        let color = Rgba([80, 90, 100, 255]);
        let old = RgbaImage::from_pixel(4096, 64, color);
        let mut new = RgbaImage::from_pixel(64, 4096, color);
        new.put_pixel(33, 33, Rgba([80, 90, 100, 99]));
        let data = PreviewPair {
            old: Some(file(encode(old))),
            new: Some(file(encode(new))),
        };
        let Payload::Media(mut media) = ImageDiff::load(data, &CancelToken::new()).unwrap() else {
            panic!()
        };
        media.state.camera = media.native_camera();
        assert_eq!(media.plane(), (4096, 4096));
        assert_eq!(media.state.camera.pan, [2016., 2016.]);
        media.switch_mode(View::Old);
        assert_eq!(media.plane(), (4096, 64));
        assert_eq!(media.state.camera.pan, [0., 0.]);
        media.switch_mode(View::New);
        assert_eq!(media.plane(), (64, 4096));
        media.switch_mode(View::Difference);
        assert_eq!(media.plane(), (4096, 4096));
        assert_eq!(media.state.camera.pan, [2016., 2016.]);
        let same = media.sample_detail((32, 32)).unwrap();
        assert!(same.contains("当前点相同") && same.contains("1/9 像素变化"));
        assert!(media.sample_detail((33, 33)).unwrap().contains("仅透明度"));
        assert!(media.sample_detail((83, 27)).unwrap().contains("移除"));
        assert!(media.sample_detail((27, 83)).unwrap().contains("新增"));
        assert!(media.sample_detail((83, 83)).is_none());
    }

    #[test]
    fn excessive_physical_line_counts_are_routed_to_read_only_pages() {
        assert!(!super::too_many_rows(&vec![b'\n'; super::MAX_PATCH_ROWS]));
        assert!(super::too_many_rows(&vec![
            b'\n';
            super::MAX_PATCH_ROWS + 1
        ]));
    }

    #[test]
    fn bgra_is_rendered_and_difference_counts_alpha() {
        let data = PreviewPair {
            old: Some(file(png([200, 25, 12, 100]))),
            new: Some(file(png([200, 25, 12, 220]))),
        };
        let Payload::Media(media) = ImageDiff::load(data, &CancelToken::new()).unwrap() else {
            panic!()
        };
        assert_eq!(media.state.mode, View::Both);
        let image = &media.old.as_ref().unwrap().tile.as_ref().unwrap().image;
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[12, 25, 200, 100]);
        let diff = media.delta.as_ref().unwrap();
        assert_eq!(
            (
                diff.counts.changed,
                diff.counts.total,
                diff.counts.alpha_only
            ),
            (4, 4, 4)
        );
    }

    #[test]
    fn lfs_preview_only_decodes_verified_bytes_and_keeps_both_ids() {
        let data = png([41, 80, 12, 250]);
        let mut pointer = file(Vec::new());
        pointer.size = 128;
        pointer.oid = Some("b".repeat(40));
        pointer.content = PreviewContent::Lfs {
            oid: "a".repeat(64),
            size: data.len() as u64,
        };
        for rejected in [
            None,
            Some(LfsPreview::Mismatch),
            Some(LfsPreview::TooLarge),
            Some(LfsPreview::Missing),
            Some(LfsPreview::CustomStorage),
            Some(LfsPreview::Unavailable),
        ] {
            let side = Decoded::from_content(&pointer, rejected);
            assert!(side.rgba.is_none() && side.info.hex.is_empty());
            let lfs = side.info.lfs.unwrap();
            assert!(!lfs.verified);
            assert!(side.info.description.contains(lfs.status));
        }
        let side = Decoded::from_content(&pointer, Some(LfsPreview::Verified(data)));
        assert_eq!(side.rgba.unwrap().dimensions(), (2, 2));
        assert_eq!(side.info.oid, pointer.oid);
        assert_eq!(side.info.size, pointer.size);
        let lfs = side.info.lfs.unwrap();
        assert!(lfs.verified);
        assert_eq!(lfs.oid, "a".repeat(64));
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(Decoded::read(&pointer, None, &cancel).is_err());
    }

    #[test]
    fn added_deleted_and_resized_images_use_safe_views() {
        let cancel = CancelToken::new();
        for (exists, mode) in [(true, View::New), (false, View::Old)] {
            let pair = PreviewPair {
                old: (!exists).then(|| file(png([1; 4]))),
                new: exists.then(|| file(png([2; 4]))),
            };
            let Payload::Media(media) = ImageDiff::load(pair, &cancel).unwrap() else {
                panic!()
            };
            assert_eq!(media.state.mode, mode);
            assert!(media.delta.is_none());
        }
        let mut different = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(8, 4)
            .write_to(&mut different, ImageFormat::Png)
            .unwrap();
        let pair = PreviewPair {
            old: Some(file(png([1; 4]))),
            new: Some(file(different.into_inner())),
        };
        let Payload::Media(media) = ImageDiff::load(pair, &cancel).unwrap() else {
            panic!()
        };
        assert_eq!(media.state.mode, View::Both);
        let counts = media.delta.as_ref().unwrap().counts;
        assert_eq!((counts.total, counts.changed, counts.added), (32, 32, 28));
    }

    #[test]
    fn oversized_dimensions_do_not_request_a_large_pixel_buffer() {
        // A one-pixel GIF with an enormous declared logical screen.
        let mut raw=b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02\x44\x01\0;".to_vec();
        assert!(decode(&raw).is_ok());
        raw[6..8].copy_from_slice(&8193u16.to_le_bytes());
        assert!(decode(&raw).is_err());
        raw[6..8].copy_from_slice(&4096u16.to_le_bytes());
        raw[8..10].copy_from_slice(&4096u16.to_le_bytes());
        assert!(decode(&raw).is_err());
    }

    #[test]
    fn unsupported_and_corrupt_inputs_fall_back_to_bounded_metadata() {
        for data in [
            vec![],
            b"\x89PNG\r\n\x1a\nincomplete".to_vec(),
            b"<svg>unsafe</svg>".to_vec(),
            b"GIF89a\xff\xff\xff\xff".to_vec(),
        ] {
            assert!(decode(&data).is_err());
            let doc = Decoded::read(&file(data), None, &CancelToken::new()).unwrap();
            assert!(doc.rgba.is_none());
            assert!(!doc.info.description.is_empty());
        }
        assert_eq!(hex_view(&vec![0xff; 4_000]).lines().count(), 16);
        assert_eq!(mask_size((8192, 1024)), (8192, 1024));
        assert_eq!(mask_size((8192, 8192)), (1536, 1536));
    }

    #[test]
    fn one_changed_source_pixel_survives_projection() {
        let a = RgbaImage::new(3100, 1);
        let mut b = a.clone();
        b.put_pixel(3099, 0, Rgba([42, 0, 0, 0]));
        let (mask, counts) = difference(&a, &b, &CancelToken::new()).unwrap();
        assert_eq!((counts.changed, counts.total), (1, 3100));
        assert_ne!(mask.get_pixel(0, 0), mask.get_pixel(mask.width() - 1, 0));
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(difference(&a, &b, &cancel).is_err());
    }

    #[test]
    fn samples_beyond_the_old_thumbnail_limit_use_the_original_rgba() {
        let mut data = RgbaImage::new(5000, 1);
        data.put_pixel(4999, 0, Rgba([1, 2, 3, 4]));
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(data)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        let view = Decoded::read(&file(out.into_inner()), None, &CancelToken::new())
            .unwrap()
            .finish();
        assert_eq!(view.tile.as_ref().unwrap().bytes, 20_000);
        assert_eq!(view.rgba_at((4999, 0)), Some([1, 2, 3, 4]));
        assert_eq!(view.rgba_at((5000, 0)), None);
        assert_eq!(view.rgba_at((0, 1)), None);
    }

    #[test]
    fn file_and_tab_switches_release_all_three_buffers_and_keep_only_view_settings() {
        let make = || {
            let pair = PreviewPair {
                old: Some(file(png([1; 4]))),
                new: Some(file(png([2; 4]))),
            };
            let Payload::Media(media) = ImageDiff::load(pair, &CancelToken::new()).unwrap() else {
                panic!()
            };
            media
        };
        let mut media = make();
        media.state.mode = View::Split;
        media.state.divider = 0.75;
        media.state.alpha = 0.37;
        media.state.camera.zoom = Some(3.);
        media.state.camera.pan = [-12., 4.];
        let weak = |m: &ImageDiff| {
            [
                &m.old.as_ref().unwrap().tile.as_ref().unwrap().image,
                &m.new.as_ref().unwrap().tile.as_ref().unwrap().image,
                &m.delta.as_ref().unwrap().tile.image,
            ]
            .map(std::sync::Arc::downgrade)
        };
        let handles = weak(&media);
        let mut tab = crate::Tab::new(1, "fixture".into(), false);
        tab.media = Some(media);
        assert_eq!(tab.suspend_image(), 48);
        assert_eq!(tab.suspend_image(), 0);
        assert!(handles.iter().all(|h| h.upgrade().is_none()));
        let mut reloaded = make();
        reloaded.restore(tab.resume_image.unwrap());
        assert_eq!(reloaded.state.mode, View::Split);
        assert_eq!(reloaded.state.divider, 0.75);
        assert_eq!(reloaded.state.alpha, 0.37);
        assert_eq!(reloaded.state.camera.pan, [-12., 4.]);
        assert_eq!(reloaded.state.camera.zoom, Some(3.));
        let handles = weak(&reloaded);
        tab.media = Some(reloaded);
        tab.clear_patch();
        assert!(tab.resume_image.is_none() && tab.media.is_none());
        assert!(handles.iter().all(|h| h.upgrade().is_none()));
    }
}
