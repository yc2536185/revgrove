//! Keep the file history, filter and scroll handle alive while the shared
//! reader renders an independent, explicitly read-only historical document.
use super::*;
use revgrove_git::{
    CancelToken, DiffOptions, FileHistoryEntry, FileRevision, PreviewFile, PreviewPair,
    RevisionContent,
};

pub(super) struct Comparison {
    owner: worker::Key,
    target: Reading,
    progress: Progress,
    details: [Option<Blob>; 2],
    as_bytes: bool,
}

impl Comparison {
    fn patch_problem(&self) -> Option<&'static str> {
        let Reading::Pair(ends) = &self.target else {
            return Some("请选择两个文件版本");
        };
        if self
            .details
            .iter()
            .flatten()
            .any(|file| file.size > revgrove_git::PREVIEW_LIMIT)
        {
            return Some("每端最多导出 16 MiB 的完整文件，不能使用分页前缀");
        }
        match &self.details {
            [None, None] => Some("两端都没有文件，无法生成补丁"),
            [Some(a), Some(b)]
                if ends[0].path == ends[1].path && a.oid == b.oid && a.mode == b.mode =>
            {
                Some("两端文件的路径、内容和模式相同，没有可导出的改动")
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    File,
    Change,
}

#[derive(Clone, Copy)]
enum Control {
    Back,
    Swap,
    Show(Mode),
    Bytes(bool),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Reading {
    Pair([FileRevision; 2]),
    Single {
        entry: Arc<FileHistoryEntry>,
        mode: Mode,
    },
}

impl Reading {
    fn change(&mut self, action: Control) -> bool {
        match (self, action) {
            (Self::Pair(ends), Control::Swap) => ends.swap(0, 1),
            (Self::Single { mode, .. }, Control::Show(next)) if *mode != next => *mode = next,
            _ => return false,
        }
        true
    }

    fn renamed(&self) -> bool {
        match self {
            Self::Pair(ends) => ends[0].path != ends[1].path,
            Self::Single { entry, .. } => entry.previous_path.is_some(),
        }
    }

    fn mode(&self) -> Option<Mode> {
        match self {
            Self::Pair(_) => None,
            Self::Single { mode, .. } => Some(*mode),
        }
    }
}

enum Progress {
    Loading,
    Ready,
    Identical,
    Deleted,
    Empty,
    Failed(String),
}

struct Blob {
    commit: String,
    oid: String,
    mode: String,
    size: u64,
    lfs: bool,
}

impl Blob {
    fn from_file(file: &PreviewFile) -> Self {
        Self {
            commit: match &file.source {
                PreviewSource::Tree(id) => id.clone(),
                _ => String::new(),
            },
            oid: file.oid.clone().unwrap_or_default(),
            mode: file.mode.clone().unwrap_or_default(),
            size: file.size,
            lfs: file.is_lfs_pointer(),
        }
    }

    fn describe(&self) -> String {
        format!(
            "{} · {} 字节 · {}{}",
            self.oid,
            self.size,
            self.mode,
            if self.lfs { " · LFS 指针" } else { "" }
        )
    }
}

struct Loaded {
    details: [Option<Blob>; 2],
    body: Body,
}

pub(crate) struct RevisionResult {
    repo: Repository,
    target: Reading,
    options: DiffOptions,
    result: Result<Loaded, String>,
    as_bytes: bool,
}

fn read_checked(
    expected: &Repository,
    target: &Reading,
    options: DiffOptions,
    as_bytes: bool,
    cancel: &CancelToken,
) -> Result<Loaded, String> {
    let reopen = || {
        let current = expected
            .git()
            .open(&expected.root, cancel)
            .map_err(|e| e.to_string())?;
        if !expected.same_checkout(&current) {
            return Err("工作树已变化，请重新打开仓库".to_owned());
        }
        Ok(current)
    };
    let data = read_revision(&reopen()?, target, options, as_bytes, cancel)?;
    reopen()?;
    Ok(data)
}

enum Body {
    Identical,
    Deleted,
    Empty,
    Text(Arc<DiffDocument>),
    Bytes(paged_view::Loaded),
    Image(Box<crate::image_diff::ImageDiff>),
}

fn read_page(
    repo: &Repository,
    files: PreviewPair,
    reason: &'static str,
    cancel: &CancelToken,
) -> Result<Body, String> {
    match paged_view::load(repo, files, Some(reason), cancel).map_err(|e| e.to_string())? {
        Payload::Paged(data) => Ok(Body::Bytes(data)),
        _ => Err("未能创建文件版本的只读分页".to_owned()),
    }
}

fn picture(
    repo: &Repository,
    files: PreviewPair,
    as_bytes: bool,
    cancel: &CancelToken,
) -> Result<Body, String> {
    if as_bytes {
        return read_page(repo, files, "历史图片原始字节", cancel);
    }
    match crate::image_diff::ImageDiff::decode_pair(Some(repo), files, cancel)
        .map_err(|e| e.to_string())?
    {
        Payload::Media(image) => Ok(Body::Image(image)),
        Payload::Paged(data) => Ok(Body::Bytes(data)),
        _ => Err("无法读取历史图片".into()),
    }
}

fn read_snapshot(
    repo: &Repository,
    entry: &FileHistoryEntry,
    as_bytes: bool,
    cancel: &CancelToken,
) -> Result<Loaded, String> {
    let file = repo
        .file_revision_snapshot(&FileRevision::from(entry), cancel)
        .map_err(|e| e.to_string())?;
    let details = [None, file.as_ref().map(Blob::from_file)];
    let body = match file {
        None => Body::Deleted,
        Some(file) if file.size == 0 => Body::Empty,
        Some(file) => {
            let label = if file.is_lfs_pointer() {
                "仓库中的 LFS 指针"
            } else {
                "当时文件"
            };
            let files = PreviewPair {
                old: None,
                new: Some(file),
            };
            if crate::image_diff::historical_picture(&files) {
                picture(repo, files, as_bytes, cancel)?
            } else {
                read_page(repo, files, label, cancel)?
            }
        }
    };
    Ok(Loaded { details, body })
}

fn read_revision(
    repo: &Repository,
    target: &Reading,
    options: DiffOptions,
    as_bytes: bool,
    cancel: &CancelToken,
) -> Result<Loaded, String> {
    let result = match target {
        Reading::Pair(ends) => repo.compare_file_revisions(&ends[0], &ends[1], &options, cancel),
        Reading::Single {
            entry,
            mode: Mode::Change,
        } => repo.file_revision_change(entry, &options, cancel),
        Reading::Single {
            entry,
            mode: Mode::File,
        } => return read_snapshot(repo, entry, as_bytes, cancel),
    }
    .map_err(|e| e.to_string())?;
    let files = result.files;
    let details = [
        files.old.as_ref().map(Blob::from_file),
        files.new.as_ref().map(Blob::from_file),
    ];
    if !matches!(result.content, RevisionContent::Identical)
        && crate::image_diff::historical_picture(&files)
    {
        drop(result.content);
        let body = picture(repo, files, as_bytes, cancel)?;
        return Ok(Loaded { details, body });
    }
    let page = |reason| read_page(repo, files, reason, cancel);
    let body = match result.content {
        RevisionContent::Identical => Body::Identical,
        RevisionContent::Paged(reason) => page(reason)?,
        RevisionContent::Patch(raw) => {
            if let Some(reason) = crate::image_diff::text_limit(&raw) {
                drop(raw);
                page(reason)?
            } else {
                let doc = if options.ignore_cr_at_eol || options.ignore_whitespace {
                    DiffDocument::parse_for_display(raw)
                } else {
                    DiffDocument::parse(raw)
                };
                if doc.is_binary() || !doc.issues().is_empty() {
                    drop(doc);
                    page("按历史文件原始字节比较")?
                } else {
                    doc.split_len();
                    Body::Text(Arc::new(doc))
                }
            }
        }
    };
    Ok(Loaded { details, body })
}

impl Tab {
    pub(crate) fn file_pair_endpoints(&self) -> Option<[revgrove_git::FilePairEndpoint; 2]> {
        let pair = self.inspector.comparison.as_ref()?;
        let Reading::Pair(ends) = &pair.target else {
            return None;
        };
        if pair.patch_problem().is_some()
            || !matches!(
                pair.progress,
                Progress::Ready | Progress::Identical | Progress::Empty
            )
            || self.loading
            || self.parked
            || self.stale
            || self.history_only
            || self.showing_commit_details()
        {
            return None;
        }
        let endpoint = |i: usize| {
            let revision = &ends[i];
            let blob = pair.details[i].as_ref();
            if revision.deleted != blob.is_none()
                || blob.is_some_and(|b| {
                    b.commit != revision.commit || b.oid.is_empty() || b.mode.is_empty()
                })
            {
                return None;
            }
            Some(revgrove_git::FilePairEndpoint {
                revision: revision.clone(),
                oid: blob.map(|b| b.oid.clone()),
                mode: blob.map(|b| b.mode.clone()),
                size: blob.map_or(0, |b| b.size),
                lfs: blob.is_some_and(|b| b.lfs),
            })
        };
        Some([endpoint(0)?, endpoint(1)?])
    }

    pub(crate) fn comparing_file_revisions(&self) -> bool {
        self.inspector.comparison.is_some()
    }

    pub(crate) fn file_revision_path(&self) -> Option<&Path> {
        Some(match &self.inspector.comparison.as_ref()?.target {
            Reading::Single { entry, .. } => &entry.path,
            Reading::Pair(ends) if ends[1].deleted => &ends[0].path,
            Reading::Pair(ends) => &ends[1].path,
        })
    }

    fn revision_mode(&self) -> Option<Mode> {
        self.inspector.comparison.as_ref()?.target.mode()
    }

    pub(crate) fn reading_revision_file(&self) -> bool {
        self.revision_mode() == Some(Mode::File)
    }

    pub(crate) fn revision_reader_label(&self) -> &'static str {
        match self.revision_mode() {
            None => "仅阅读 · 历史文件对照",
            Some(Mode::File) => "仅阅读 · 当时文件",
            Some(Mode::Change) => "仅阅读 · 该次改动",
        }
    }

    fn revision_at(&self, visual: usize, source: usize) -> Option<&FileHistoryEntry> {
        if self.inspecting != Some(false)
            || self.showing_commit_details()
            || self.history_only
            || self.loading
            || !self.inspector.accepts(visual, source)
        {
            return None;
        }
        let Data::History(page) = self.inspected.0.as_deref()? else {
            return None;
        };
        page.entries.get(source)
    }

    fn open_single_revision(&mut self, visual: usize, source: usize) -> Option<()> {
        let entry = Arc::new(self.revision_at(visual, source)?.clone());
        self.inspector.cursor = Some(visual);
        self.begin_revision_read(Reading::Single {
            entry,
            mode: Mode::File,
        });
        Some(())
    }

    fn choose_revision(&mut self, visual: usize, source: usize) -> Option<&'static str> {
        let selected = FileRevision::from(self.revision_at(visual, source)?);
        self.inspector.cursor = Some(visual);
        let Some(a) = &self.inspector.revision_a else {
            self.inspector.revision_a = Some(selected);
            return Some("file-revisions-pin");
        };
        if a == &selected {
            self.inspector.revision_a = None;
            return Some("file-revisions-clear");
        }
        self.begin_revision_read(Reading::Pair([a.clone(), selected]));
        Some("file-revisions-open")
    }

    fn begin_revision_read(&mut self, target: Reading) {
        self.inspector.comparison = Some(Box::new(Comparison {
            owner: self.key(Scope::File),
            target,
            progress: Progress::Loading,
            details: [None, None],
            as_bytes: false,
        }));
        self.detail_open = false;
        self.metadata.clear();
        self.inspecting = None;
        self.diff.close_revision_fields();
    }

    fn reset_revision_document(&mut self) {
        self.requests[Scope::File as usize].next();
        self.diff.reset();
        self.patch = None;
        self.media = None;
        self.resume_image = None;
        self.paged = None;
        self.file_view = None;
        self.inspect_target = None;
        self.line = None;
        self.anchor = None;
        self.diff_scroll = UniformListScrollHandle::new();
        self.offset = 0.;
    }

    pub(super) fn leave_revision_pair(&mut self) {
        if self.inspector.comparison.take().is_some() {
            self.reset_revision_document();
            self.diff.close_revision_fields();
            self.inspecting = Some(false);
        }
    }

    /// A refresh or an explicit switch to commit details must not leave a
    /// historical blob diff available as the current commit's cached patch.
    pub(crate) fn exit_revisions_for_reload(&mut self) -> bool {
        if !self.comparing_file_revisions() {
            return false;
        }
        self.resume_file = self
            .file
            .and_then(|i| self.files.get(i))
            .map(|f| f.path.clone());
        self.requests[Scope::File as usize].next();
        self.clear_patch();
        true
    }

    pub(super) fn revision_escape_returns(&self, reader_focused: bool) -> bool {
        if let Some(page) = &self.paged {
            return !page.handles_escape(reader_focused);
        }
        !self.visible_revision_field()
    }

    pub(crate) fn visible_revision_field(&self) -> bool {
        self.comparing_file_revisions()
            && self.paged.is_none()
            && (self.patch.is_some() || self.changing_context())
            && self.diff.has_field()
    }

    fn accepts_revision_read(
        &self,
        key: worker::Key,
        target: &Reading,
        options: DiffOptions,
    ) -> bool {
        self.key(Scope::File) == key
            && self.options == options
            && self
                .inspector
                .comparison
                .as_ref()
                .is_some_and(|reader| &reader.target == target)
    }

    pub(crate) fn request_file_revisions(&mut self, jobs: &Jobs) {
        let (Some(repo), Some(pair)) = (self.repo.clone(), self.inspector.comparison.as_mut())
        else {
            return;
        };
        let target = pair.target.clone();
        let as_bytes = pair.as_bytes;
        pair.progress = Progress::Loading;
        pair.details = [None, None];
        self.reset_revision_document();
        let key = self.key(Scope::File);
        let options = self.options;
        let cancel = self.requests[Scope::File as usize].token.clone();
        // Use the same worker pool and cancellation path as normal
        // previews. The receiver also enforces the tab cache budget when a
        // read finishes after the user has selected another checkout.
        jobs.run(key, cancel, move |cancel| {
            let result = read_checked(&repo, &target, options, as_bytes, cancel);
            Ok(Payload::FileRevision(Box::new(RevisionResult {
                repo,
                target,
                options,
                as_bytes,
                result,
            })))
        });
    }

    pub(crate) fn receive_revision(
        &mut self,
        key: worker::Key,
        response: RevisionResult,
        unified: bool,
        start: Instant,
    ) -> bool {
        if !self.accepts_revision_read(key, &response.target, response.options)
            || !self.inspector.comparison.as_ref().is_some_and(|reader| {
                reader.as_bytes == response.as_bytes && matches!(reader.progress, Progress::Loading)
            })
            || !self
                .repo
                .as_ref()
                .is_some_and(|current| current.same_checkout(&response.repo))
        {
            return false;
        }
        self.install_revision_pair(response.result, unified, start);
        true
    }

    fn install_revision_pair(
        &mut self,
        result: Result<Loaded, String>,
        unified: bool,
        start: Instant,
    ) {
        let Some(pair) = self.inspector.comparison.as_mut() else {
            return;
        };
        if !matches!(
            &result,
            Ok(Loaded {
                body: Body::Text(_),
                ..
            })
        ) {
            // A paged, identical or failed read has no text toolbar. Retire
            // its old query, pending navigation and context anchor together.
            self.diff.reset();
            self.diff.close_revision_fields();
        }
        let image_state = self.resume_image.take();
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(message) => {
                pair.progress = Progress::Failed(message);
                trace(start, "file-revisions-error");
                return;
            }
        };
        pair.details = loaded.details;
        pair.progress = Progress::Ready;
        let renamed = pair.target.renamed();
        let mode = pair.target.mode();
        let removed = pair.details[1].is_none();
        let added = pair.details[0].is_none();
        let size = pair.details[1].as_ref().map_or(0, |file| file.size);
        let (kind, plus, minus) = match loaded.body {
            Body::Deleted => {
                pair.progress = Progress::Deleted;
                ("deleted", 0, 0)
            }
            Body::Empty => {
                pair.progress = Progress::Empty;
                ("empty", 0, 0)
            }
            Body::Identical => {
                pair.progress = Progress::Identical;
                ("identical", 0, 0)
            }
            Body::Text(doc) => {
                let counts = (doc.additions(), doc.deletions());
                self.install_local_patch(doc, unified, start);
                ("text", counts.0, counts.1)
            }
            Body::Image(mut image) => {
                if let Some(state) = image_state {
                    image.restore(state);
                    trace(start, "file-revisions-image-resumed");
                }
                image.trace(start);
                self.media = Some(image);
                ("image", 0, 0)
            }
            Body::Bytes(data) => {
                let page = self.install_local_page(data, start);
                page.trace(start);
                self.paged = Some(page);
                ("bytes", 0, 0)
            }
        };
        if let Some(mode) = mode {
            trace(
                start,
                &format!(
                    "file-single-ready mode={mode:?} kind={kind} renamed={renamed} size={size} add={plus} remove={minus}"
                ),
            );
        } else {
            trace(
                start,
                &format!(
                    "file-revisions-ready kind={kind} renamed={renamed} missing-a={added} missing-b={removed} add={plus} remove={minus}"
                ),
            );
        }
    }

    pub(crate) fn file_revision_notice(&self, p: Colors) -> Option<Div> {
        let pair = self.inspector.comparison.as_ref()?;
        let (id, message) = match &pair.progress {
            Progress::Loading if !self.changing_context() => {
                ("revisions-loading", "正在读取选定的文件版本…")
            }
            Progress::Failed(message) => ("revisions-error", message.as_str()),
            Progress::Deleted => (
                "revision-deleted",
                "该次提交已删除文件，可切到“该次改动”查看删除内容",
            ),
            Progress::Empty => ("revision-empty", "该版本为空文件 · 0 字节"),
            Progress::Identical if pair.details.iter().all(Option::is_none) => {
                ("revisions-empty", "两个版本均已删除该文件")
            }
            Progress::Identical if matches!(&pair.details, [Some(a),Some(b)] if a.mode != b.mode) => {
                ("revisions-mode", "内容相同，执行权限不同")
            }
            Progress::Identical if pair.target.renamed() => {
                ("revisions-rename", "两个版本路径不同，文件内容相同")
            }
            Progress::Identical => ("revisions-identical", "两个版本的文件内容相同"),
            _ => return None,
        };
        Some(
            col().flex_1().items_center().justify_center().p_3().child(
                crate::probe::instrument(div().id(id).relative(), &id.into())
                    .text_color(rgb(p.dim))
                    .child(message.to_owned()),
            ),
        )
    }
}

impl Shell {
    pub(super) fn show_file_revision(
        &mut self,
        visual: usize,
        source: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = &mut self.tabs[self.active];
        if t.repo.is_none()
            || t.file.is_none()
            || t.target.is_none()
            || t.open_single_revision(visual, source).is_none()
        {
            return;
        }
        trace(self.startup, "file-single-open");
        t.request_file_revisions(&self.jobs);
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(super) fn choose_file_revision(
        &mut self,
        visual: usize,
        source: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = &mut self.tabs[self.active];
        if t.repo.is_none() || t.file.is_none() || t.target.is_none() {
            return;
        }
        let Some(event) = t.choose_revision(visual, source) else {
            return;
        };
        trace(self.startup, event);
        if t.comparing_file_revisions() {
            t.request_file_revisions(&self.jobs);
            self.focus.focus(w, cx);
        } else {
            t.inspector.focus(cx).focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn return_to_file_history(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let t = &mut self.tabs[self.active];
        t.leave_revision_pair();
        t.inspector.focus(cx).focus(w, cx);
        trace(self.startup, "file-revisions-back");
        cx.notify();
    }

    pub(super) fn file_revision_anchor(
        &self,
        a: &FileRevision,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let owner = InspectionOwner::new(&self.tabs[self.active]);
        let selected = a.clone();
        bar(p)
            .h(px(31.))
            .text_size(px(12.))
            .child(badge(p, format!("A · {}", short(&a.commit))))
            .child(cut().flex_1().child(a.path.display().to_string()))
            .child(
                btn("history-unpin", p, false)
                    .child("取消 A")
                    .on_click(owner.click(cx, move |s, _, _, cx| {
                        let t = &mut s.tabs[s.active];
                        if t.inspector.revision_a.as_ref() == Some(&selected) {
                            t.inspector.revision_a = None;
                            trace(s.startup, "file-revisions-clear");
                            cx.notify();
                        }
                    })),
            )
    }

    pub(crate) fn file_revision_toolbar(&self, p: Colors, cx: &Context<Self>) -> Div {
        let Some(pair) = self.tabs[self.active].inspector.comparison.as_ref() else {
            return row();
        };
        let owner = pair.owner;
        let shown = self.tabs[self.active].key(Scope::File);
        let visit = self.tabs[self.active].history_visit();
        let control = |id: &'static str, label: &'static str, action: Control| {
            let active = matches!(action, Control::Show(mode) if pair.target.mode() == Some(mode));
            btn(id, p, active)
                .px_1()
                .child(label)
                .on_click(cx.listener(move |s, _, w, cx| {
                    if s.overview || !s.can_open() {
                        return;
                    }
                    let Some(t) = s.tabs.get_mut(s.active).filter(|t| {
                        t.history_visit() == visit && !t.history_only && !t.history_popup_open()
                    }) else {
                        return;
                    };
                    if let Control::Bytes(bytes) = action
                        && (shown != t.key(Scope::File)
                            || (bytes && t.media.is_none())
                            || (!bytes && t.paged.is_none()))
                    {
                        return;
                    }
                    let Some(current) =
                        t.inspector.comparison.as_mut().filter(|x| x.owner == owner)
                    else {
                        return;
                    };
                    let event = match action {
                        Control::Back => {
                            s.return_to_file_history(w, cx);
                            return;
                        }
                        Control::Bytes(value) if current.as_bytes != value => {
                            current.as_bytes = value;
                            if value {
                                "file-revisions-bytes"
                            } else {
                                "file-revisions-image"
                            }
                        }
                        Control::Swap if current.target.change(action) => "file-revisions-swap",
                        Control::Show(mode) if current.target.change(action) => {
                            current.as_bytes = false;
                            match mode {
                                Mode::File => "file-single-file",
                                Mode::Change => "file-single-change",
                            }
                        }
                        _ => return,
                    };
                    t.diff.close_revision_fields();
                    trace(s.startup, event);
                    t.request_file_revisions(&s.jobs);
                    s.focus.focus(w, cx);
                    cx.notify();
                }))
        };
        let bar = row().gap_1().flex_1().min_w_0().child(control(
            "revisions-back",
            "返回文件历史",
            Control::Back,
        ));
        // Export and image controls disappear while the next pair loads.
        // Keep both fixed navigation targets ahead of the flexible labels
        // so a second swap at the same screen position still hits Swap.
        let bar = bar.when(matches!(&pair.target, Reading::Pair(_)), |bar| {
            bar.child(control("revisions-swap", "交换 A/B", Control::Swap))
        });
        let tab = &self.tabs[self.active];
        let bar = if tab.media.is_some() {
            bar.child(control(
                "revision-as-bytes",
                "原始字节",
                Control::Bytes(true),
            ))
        } else if pair.as_bytes && tab.paged.is_some() {
            bar.child(control(
                "revision-as-image",
                "查看图片",
                Control::Bytes(false),
            ))
        } else {
            bar
        };
        let ends = match &pair.target {
            Reading::Pair(ends) => ends,
            Reading::Single { entry, mode } => {
                let status = if entry.kind == 'D' {
                    " · 已删除"
                } else {
                    ""
                };
                let path = match (&entry.previous_path, mode) {
                    (Some(old), Mode::Change) => {
                        format!("{} → {}", old.display(), entry.path.display())
                    }
                    _ => entry.path.display().to_string(),
                };
                let mut detail = format!("{}{status}\n{path}", entry.id);
                if let Some(previous) = &pair.details[0] {
                    detail.push_str(&format!(
                        "\n父提交 {}\n{}",
                        previous.commit,
                        previous.describe()
                    ));
                }
                if let Some(file) = &pair.details[1] {
                    detail.push_str(&format!("\n{}", file.describe()));
                }
                let tag: ElementId = match mode {
                    Mode::File => "revision-file-active",
                    Mode::Change => "revision-change-active",
                }
                .into();
                return bar
                    .child(control(
                        "revision-file",
                        "当时文件",
                        Control::Show(Mode::File),
                    ))
                    .child(control(
                        "revision-change",
                        "该次改动",
                        Control::Show(Mode::Change),
                    ))
                    .child(
                        crate::probe::instrument(cut().id(tag.clone()).relative(), &tag)
                            .flex_1()
                            .text_size(px(12.))
                            .tooltip(tip(detail, p))
                            .child(format!("{}{status} · {path}", short(&entry.id))),
                    );
            }
        };
        let label = |i: usize| {
            let endpoint = &ends[i];
            let prefix = if i == 0 { "A" } else { "B" };
            let status = if endpoint.deleted {
                " · 已删除"
            } else {
                ""
            };
            let detail = pair.details[i]
                .as_ref()
                .map_or_else(String::new, |blob| format!("\n{}", blob.describe()));
            let tag: ElementId = ("revision-end", i).into();
            crate::probe::instrument(cut().id(tag.clone()).relative(), &tag)
                .flex_1()
                .text_size(px(12.))
                .tooltip(tip(
                    format!(
                        "{} · {}{}\n{}{}",
                        prefix,
                        endpoint.commit,
                        status,
                        endpoint.path.display(),
                        detail
                    ),
                    p,
                ))
                .child(format!(
                    "{prefix} · {}{status} · {}",
                    short(&endpoint.commit),
                    endpoint.path.display()
                ))
        };
        bar.child(label(0)).child(label(1)).when(
            !self.actions.readonly
                && !tab.stale
                && !tab.loading
                && !tab.parked
                && matches!(
                    pair.progress,
                    Progress::Ready | Progress::Identical | Progress::Empty
                ),
            |bar| {
                if let Some(reason) = pair.patch_problem() {
                    return bar.child(
                        btn("revisions-export-disabled", p, false)
                            .px_1()
                            .opacity(0.55)
                            .cursor_default()
                            .child("无可用补丁")
                            .tooltip(tip(reason, p)),
                    );
                }
                bar.child(
                    btn("revisions-export", p, false)
                        .id(("file-pair-export", shown.2 as usize))
                        .px_1()
                        .child("导出补丁")
                        .tooltip(tip("按 A → B 导出这一份文件的原始改动，忽略阅读选项", p))
                        .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                            if event.click_count() == 1
                                && s.tabs.get(s.active).is_some_and(|t| {
                                    t.history_visit() == visit
                                        && t.key(Scope::File) == shown
                                        && t.inspector
                                            .comparison
                                            .as_ref()
                                            .is_some_and(|pair| pair.owner == owner)
                                })
                            {
                                s.open_file_pair_patch(w, cx);
                            }
                        })),
                )
            },
        )
    }
}

#[cfg(test)]
mod tests;
