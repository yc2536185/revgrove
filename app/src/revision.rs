//! Repository history inspector. It owns a pinned commit and its own job
//! generation. Browsing a tree never changes the checkout or history query.
use super::*;
use revgrove_git::{
    CancelToken, HistoryScope, HistoryStats, Reflog, RevisionFile, TreeCatalog, TreeEntry, TreeKind,
};
use ui::*;

#[path = "revision_archive.rs"]
mod archive;
#[path = "revision_statistics.rs"]
mod statistics;
#[path = "revision_view.rs"]
mod view;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Tree,
    Reflog,
    Stats,
}

/// A new inspector (including a new instance on the same tab) has its own
/// filter entity. The archive has a separate lifetime inside the inspector.
#[derive(Clone, Copy)]
struct RevisionControl {
    tab: u64,
    page: Page,
    panel: EntityId,
    target: Option<PaintedTarget>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PaintedTarget {
    generation: u64,
    selected: Option<usize>,
    bucket: Option<usize>,
}

impl RevisionControl {
    fn accepts(self, active: u64, current: Self) -> bool {
        self.tab == active
            && self.tab == current.tab
            && self.page == current.page
            && self.panel == current.panel
            && (self.target.is_none() || self.target == current.target)
    }

    fn live(self, shell: &Shell) -> bool {
        let Some(tab) = shell.tabs.get(shell.active) else {
            return false;
        };
        shell
            .revisions
            .as_ref()
            .is_some_and(|b| b.report.picker.is_none() && self.accepts(tab.id, b.painted()))
    }

    fn click(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &ClickEvent, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |s, event, w, cx| {
            if self.live(s) {
                action(s, event, w, cx);
            }
        })
    }
}

pub(crate) struct Browser {
    tab: u64,
    repo: Repository,
    page: Page,
    commit: Option<String>,
    folder: PathBuf,
    entries: Arc<[TreeEntry]>,
    recursive: bool,
    catalog: Option<Arc<TreeCatalog>>,
    file: Option<FileView>,
    archive: Option<archive::Dialog>,
    log: Reflog,
    stats: Arc<HistoryStats>,
    report: statistics::Dashboard,
    visible: Vec<usize>,
    selected: Option<usize>,
    filter: Entity<TextInput>,
    term: String,
    list: UniformListScrollHandle,
    content: UniformListScrollHandle,
    request: Request,
    loading: bool,
    previewing: bool,
    saving: bool,
    error: String,
    notice: String,
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.request.token.cancel();
    }
}

enum Query {
    Tree(String, PathBuf),
    Catalog(String, Option<Arc<TreeCatalog>>),
    File(TreeEntry),
    Log,
    Stats(HistoryScope, Option<PathBuf>, statistics::Period),
    Report(Arc<HistoryStats>, statistics::Period, Option<usize>),
    Save(TreeEntry, PathBuf),
    PreviewZip(String, PathBuf, PathBuf),
    SaveZip(Box<revgrove_git::ArchivePlan>),
}

enum Answer {
    Tree(Vec<TreeEntry>),
    Catalog(Arc<TreeCatalog>),
    File(FileView),
    Log(Reflog),
    Stats(Arc<HistoryStats>, Box<statistics::Chart>),
    Saved(u64),
    ZipReady(Box<revgrove_git::ArchivePlan>),
    ZipSaved(revgrove_git::ArchiveStats),
}

impl Query {
    fn fetch(self, repo: Repository, token: &CancelToken) -> revgrove_git::Result<Answer> {
        Ok(match self {
            Self::Tree(id, folder) => Answer::Tree(repo.tree_entries(&id, &folder, token)?),
            Self::Catalog(id, cache) => {
                Answer::Catalog(match cache.filter(|tree| tree.commit == id) {
                    Some(tree) => tree,
                    None => Arc::new(repo.tree_catalog(&id, token)?),
                })
            }
            Self::File(entry) => Answer::File(FileView::new(repo.revision_file(&entry, token)?)),
            Self::Log => Answer::Log(repo.head_reflog(revgrove_git::REFLOG_LIMIT, token)?),
            Self::Stats(scope, path, period) => {
                let current = repo.git().open(&repo.root, token)?;
                if current.git_dir != repo.git_dir || current.common_dir != repo.common_dir {
                    return Err(revgrove_git::Error {
                        kind: revgrove_git::ErrorKind::NotRepository,
                        message: "工作树已变化，请关闭后重新打开".into(),
                        code: None,
                    });
                }
                let stats = Arc::new(current.history_activity(
                    &scope,
                    path.as_deref(),
                    revgrove_git::STATS_LIMIT,
                    token,
                )?);
                let chart = statistics::Chart::build(&stats, period, None, token);
                Answer::Stats(stats, Box::new(chart))
            }
            Self::Report(stats, period, author) => {
                let chart = statistics::Chart::build(&stats, period, author, token);
                Answer::Stats(stats, Box::new(chart))
            }
            Self::Save(entry, path) => {
                Answer::Saved(repo.export_revision_file(&entry, &path, token)?)
            }
            Self::PreviewZip(commit, folder, destination) => Answer::ZipReady(Box::new(
                repo.preview_archive(&commit, &folder, &destination, token)?,
            )),
            Self::SaveZip(plan) => Answer::ZipSaved(plan.publish(token)?),
        })
    }
}

const MAX_LINES: usize = 25_000;
const HEX_BYTES: usize = 4096;
struct FileView {
    raw: RevisionFile,
    lines: Vec<(String, String)>,
    hex: bool,
    limited: bool,
    lfs: bool,
    width: f32,
}

impl FileView {
    fn new(raw: RevisionFile) -> Self {
        let mut lines = Vec::new();
        let mut limited = raw.truncated();
        let mut hex = true;
        let bytes = raw.bytes.as_slice();
        let lfs = bytes.len() <= 1024
            && std::str::from_utf8(bytes).is_ok_and(|text| {
                let mut lines = text.lines();
                if lines.next() != Some("version https://git-lfs.github.com/spec/v1") {
                    return false;
                }
                let mut oid = false;
                let mut size = false;
                for line in lines {
                    if !oid
                        && line.strip_prefix("oid sha256:").is_some_and(|id| {
                            id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    {
                        oid = true;
                    } else if !size
                        && line
                            .strip_prefix("size ")
                            .is_some_and(|v| v.parse::<u64>().is_ok())
                    {
                        size = true;
                    } else if !line.starts_with("ext-") {
                        return false;
                    }
                }
                oid && size
            });
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => Some(text),
            Err(e) if e.error_len().is_none() && raw.truncated() => {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()
            }
            _ => None,
        };
        if let Some(text) = text
            && !raw.binary()
        {
            hex = false;
            'rows: for (line_number, line) in
                text.trim_start_matches('\u{feff}').lines().enumerate()
            {
                let mut remaining = line;
                let mut label = (line_number + 1).to_string();
                loop {
                    if lines.len() == MAX_LINES {
                        limited = true;
                        break 'rows;
                    }
                    // Break huge lines without splitting UTF-8 characters.
                    let split = remaining
                        .char_indices()
                        .nth(96)
                        .map_or(remaining.len(), |(i, _)| i);
                    let (part, tail) = remaining.split_at(split);
                    lines.push((label, part.replace('\t', "    ")));
                    if tail.is_empty() {
                        break;
                    }
                    remaining = tail;
                    label = "↪".into();
                }
            }
        } else {
            limited |= bytes.len() > HEX_BYTES;
            for (i, chunk) in bytes[..bytes.len().min(HEX_BYTES)].chunks(16).enumerate() {
                let values = chunk
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let ascii = chunk
                    .iter()
                    .map(|&b| {
                        if (32..127).contains(&b) {
                            b as char
                        } else {
                            '.'
                        }
                    })
                    .collect::<String>();
                lines.push((format!("{:06X}", i * 16), format!("{values:<47}   {ascii}")));
            }
        }
        let width = lines
            .iter()
            .map(|(_, text)| {
                text.chars()
                    .map(|ch| if ch.is_ascii() { 8 } else { 16 })
                    .sum::<usize>()
            })
            .max()
            .unwrap_or(0) as f32
            + 80.;
        Self {
            raw,
            lines,
            hex,
            limited,
            lfs,
            width,
        }
    }
}

impl Browser {
    fn panel(&self) -> RevisionControl {
        RevisionControl {
            tab: self.tab,
            page: self.page,
            panel: self.archive.as_ref().map_or_else(
                || self.filter.entity_id(),
                |dialog| dialog.field.entity_id(),
            ),
            target: None,
        }
    }

    fn painted(&self) -> RevisionControl {
        RevisionControl {
            target: Some(PaintedTarget {
                generation: self.request.generation,
                selected: self.selected,
                bucket: self.report.detail,
            }),
            ..self.panel()
        }
    }

    /// Keep the window and its generation alive until the worker reports
    /// whether the destination was published. The last cancel can race with
    /// a successful file creation, which must still be reported as a success.
    pub(crate) fn cancel_pending_save(&mut self) -> bool {
        if !self.saving {
            return false;
        }
        self.request.token.cancel();
        self.error = "正在取消，请等待文件操作结束…".into();
        true
    }

    fn query(&self) -> Option<Query> {
        match self.page {
            Page::Tree if self.recursive => {
                Some(Query::Catalog(self.commit.clone()?, self.catalog.clone()))
            }
            Page::Tree => Some(Query::Tree(self.commit.clone()?, self.folder.clone())),
            Page::Reflog => Some(Query::Log),
            Page::Stats => Some(Query::Stats(
                self.report.scope.clone(),
                self.report.path.clone(),
                self.report.period,
            )),
        }
    }

    fn visible_position(&self, index: usize) -> Option<usize> {
        if self.page == Page::Stats {
            // Sorted by period count, not by the full-sample row number.
            self.visible.iter().position(|&i| i == index)
        } else {
            self.visible.binary_search(&index).ok()
        }
    }

    fn filter_rows(&mut self) {
        let include = |s: &str| self.term.is_empty() || s.to_lowercase().contains(&self.term);
        self.visible = match self.page {
            Page::Tree => self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| include(&e.path.to_string_lossy()) || include(&e.oid))
                .map(|(i, _)| i)
                .collect(),
            Page::Reflog => self
                .log
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    [&e.selector, &e.id, &e.name, &e.email, &e.message]
                        .iter()
                        .any(|v| include(v))
                })
                .map(|(i, _)| i)
                .collect(),
            Page::Stats => self
                .report
                .chart
                .author_order
                .iter()
                .copied()
                .filter(|&i| {
                    let e = &self.stats.authors[i];
                    include(&e.name) || include(&e.email)
                })
                .collect(),
        };
        if self
            .selected
            .is_none_or(|i| self.visible_position(i).is_none())
        {
            self.selected = self.visible.first().copied();
            self.file = None;
        }
        self.list.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn selected_file(&self) -> Option<&TreeEntry> {
        if self.page != Page::Tree {
            return None;
        }
        self.entries
            .get(self.selected?)
            .filter(|e| e.kind == TreeKind::File)
    }

    // No author names, file contents, reflog messages or search strings are recorded.
    fn observe(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_REVISION_TRACE") else {
            return;
        };
        let item = serde_json::json!({
            "event":event,"commit":self.commit,"depth":self.folder.components().count(),
            "visible":self.visible.len(),"entries":self.entries.len(),
            "file":self.file.as_ref().map(|f|&f.raw.oid),
            "bytes":self.file.as_ref().map(|f|f.raw.size),
            "prefix":self.file.as_ref().is_some_and(|f|f.raw.truncated()),
            "hex": self.file.as_ref().is_some_and(|f|f.hex),
            "log":self.log.entries.len(),"authors":self.stats.authors.len(),
            "log_selection":self.selected.and_then(|i|self.log.entries.get(i)).map(|row| &row.id),
            "commits":self.stats.commits,"merges":self.stats.merges,"all":self.report.scope==HistoryScope::All,
            "statistics":self.report.trace(&self.stats),
            "archive":self.archive.as_ref().and_then(archive::Dialog::trace),
        });
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{item}");
        }
    }
}

impl Shell {
    pub fn open_revision(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        self.show_revision(Page::Tree, Some(id), w, cx);
    }

    pub fn open_reflog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_revision(Page::Reflog, None, w, cx);
    }

    pub fn open_stats(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_revision(Page::Stats, None, w, cx);
    }

    fn show_revision(
        &mut self,
        page: Page,
        commit: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.busy
            || self.actions.page.is_some()
            || self.revisions.as_ref().is_some_and(|b| b.saving)
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = tab.repo.clone() else { return };
        let commit = commit
            .or_else(|| {
                self.revisions
                    .as_ref()
                    .filter(|b| b.tab == tab.id)
                    .and_then(|b| b.commit.clone())
            })
            .or_else(|| {
                tab.selected
                    .and_then(|i| tab.history.commits.get(i))
                    .map(|c| c.id.clone())
            })
            .or_else(|| repo.head.clone());
        self.menu = None;
        let filter = TextInput::create(
            match page {
                Page::Tree => "筛选路径或对象 ID",
                Page::Reflog => "操作、操作者或提交 ID",
                Page::Stats => "作者姓名或邮箱",
            },
            cx,
        );
        cx.observe(&filter, |s, entity, cx| {
            let Some(browser) = &mut s.revisions else {
                return;
            };
            if entity != browser.filter || browser.saving || browser.archive.is_some() {
                return;
            }
            let term = entity.read(cx).content.trim().to_lowercase();
            if term == browser.term {
                return;
            }
            browser.term = term;
            if !browser.loading {
                let before = browser.selected;
                browser.filter_rows();
                if before != browser.selected {
                    browser.request.next();
                    browser.previewing = false;
                    s.load_selected_revision(cx);
                }
            }
            cx.notify();
        })
        .detach();
        let report =
            statistics::Dashboard::new(page, tab.selected_history_scope(), commit.as_deref(), cx);
        self.revisions = Some(Browser {
            tab: tab.id,
            repo,
            page,
            catalog: commit.as_deref().and_then(|id| tab.cached_catalog(id)),
            recursive: false,
            commit,
            filter,
            folder: PathBuf::new(),
            entries: Arc::default(),
            file: None,
            archive: None,
            log: Reflog::default(),
            stats: Arc::default(),
            report,
            visible: Vec::new(),
            selected: None,
            term: String::new(),
            list: UniformListScrollHandle::new(),
            content: UniformListScrollHandle::new(),
            request: Request::default(),
            loading: false,
            previewing: false,
            saving: false,
            error: String::new(),
            notice: String::new(),
        });
        self.focus.focus(w, cx);
        self.reload_revision(cx);
    }

    pub fn close_revision(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self
            .revisions
            .as_mut()
            .is_some_and(Browser::cancel_pending_save)
        {
            cx.notify();
            return;
        }
        if let Some(browser) = self.revisions.take() {
            browser.observe("closed");
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn reload_revision(&mut self, cx: &mut Context<Self>) {
        let Some(browser) = &mut self.revisions else {
            return;
        };
        if browser.saving {
            return;
        }
        if let Some(query) = browser.query() {
            self.query_revision(query, cx);
        } else {
            browser.error = "当前工作树没有可浏览的提交".into();
            cx.notify();
        }
    }

    fn query_revision(&mut self, query: Query, cx: &mut Context<Self>) {
        let Some(browser) = &mut self.revisions else {
            return;
        };
        if browser.saving {
            return;
        }
        browser.request.next();
        let token = browser.request.token.clone();
        let repo = browser.repo.clone();
        let tab = browser.tab;
        let generation = browser.request.generation;
        let preview = matches!(query, Query::File(_));
        let writing = match &query {
            Query::Save(..) => Some("另存历史文件"),
            Query::SaveZip(..) => Some("导出提交归档"),
            _ => None,
        };
        let saving = writing.is_some() || matches!(query, Query::PreviewZip(..));
        browser.saving = saving;
        browser.loading = !preview && !browser.saving;
        browser.previewing = preview;
        browser.error.clear();
        browser.notice.clear();
        if browser.loading {
            browser.entries = Arc::default();
            browser.log = Reflog::default();
            browser.stats = Arc::default();
            browser.report.clear_chart();
            browser.selected = None;
            browser.visible.clear();
        }
        if !browser.saving {
            browser.file = None;
            browser.content = UniformListScrollHandle::new();
        }
        let group =
            revgrove_git::journal::Request::new(tab, revgrove_git::journal::Task::Revisions);
        cx.spawn(async move |this, cx| {
            if preview {
                cx.background_executor()
                    .timer(Duration::from_millis(95))
                    .await;
            }
            if !saving && token.is_cancelled() {
                return;
            }
            let worker = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move { group.run(|| query.fetch(repo, &worker)) })
                .await;
            if !saving && token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                let Some(b) = &mut s.revisions else { return };
                if b.tab != tab
                    || b.request.generation != generation
                    || s.tabs.get(s.active).is_none_or(|t| t.id != tab)
                {
                    return;
                }
                b.loading = false;
                b.previewing = false;
                b.saving = false;
                b.error.clear();
                if let Some(label) = writing {
                    s.activity.record_request(
                        Some(group),
                        label,
                        activity::Outcome::from_result(&result),
                    );
                }
                let mut select = false;
                let event = match result {
                    Ok(Answer::Tree(entries)) => {
                        b.entries = entries.into();
                        b.filter_rows();
                        select = true;
                        "tree"
                    }
                    Ok(Answer::Catalog(tree)) => {
                        b.entries = tree.entries.clone();
                        b.catalog = Some(tree.clone());
                        s.tabs[s.active].remember_catalog(tree);
                        b.filter_rows();
                        select = true;
                        "catalog"
                    }
                    Ok(Answer::File(file)) => {
                        b.file = Some(file);
                        "file"
                    }
                    Ok(Answer::Log(log)) => {
                        b.log = log;
                        b.filter_rows();
                        "reflog"
                    }
                    Ok(Answer::Stats(stats, chart)) => {
                        b.stats = stats;
                        b.selected = chart.author;
                        b.report.chart = *chart;
                        b.filter_rows();
                        "stats"
                    }
                    Ok(Answer::Saved(size)) => {
                        b.notice = format!("已另存 {size} 字节");
                        "saved"
                    }
                    Ok(Answer::ZipReady(_)) if token.is_cancelled() => {
                        b.error = "已取消预览".into();
                        "cancelled"
                    }
                    Ok(Answer::ZipReady(plan)) => {
                        let Some(dialog) = &mut b.archive else { return };
                        dialog.plan = Some(plan);
                        "archive-ready"
                    }
                    Ok(Answer::ZipSaved(stats)) => {
                        let Some(dialog) = &mut b.archive else { return };
                        dialog.saved = Some(stats);
                        "archive-saved"
                    }
                    Err(e) if e.kind == revgrove_git::ErrorKind::Cancelled => {
                        b.error = "操作已取消".into();
                        "cancelled"
                    }
                    Err(e) => {
                        b.error = e.to_string();
                        "error"
                    }
                };
                b.observe(event);
                if select {
                    s.load_selected_revision(cx);
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify();
    }

    fn load_selected_revision(&mut self, cx: &mut Context<Self>) {
        if let Some(file) = self
            .revisions
            .as_ref()
            .and_then(Browser::selected_file)
            .cloned()
        {
            self.query_revision(Query::File(file), cx);
        }
    }

    fn select_revision_row(
        &mut self,
        index: usize,
        open: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(b) = &mut self.revisions else { return };
        if b.loading || b.saving || b.visible_position(index).is_none() {
            return;
        }
        let changed = b.selected != Some(index);
        if changed {
            b.request.next();
            b.file = None;
            b.previewing = false;
            b.selected = Some(index);
            b.error.clear();
            b.notice.clear();
            b.observe("selected");
        }
        if b.page == Page::Tree {
            let entry = &b.entries[index];
            if open && entry.kind == TreeKind::Directory {
                let folder = entry.path.clone();
                self.revision_folder(folder, w, cx);
            } else if changed || b.file.is_none() {
                self.load_selected_revision(cx);
            }
        } else if b.page == Page::Stats {
            let period = b.report.period;
            self.rechart(period, Some(index), cx);
        } else if b.page == Page::Reflog && open {
            let id = b.log.entries[index].id.clone();
            self.open_revision(id, w, cx);
        }
        cx.notify();
    }

    fn revision_folder(&mut self, folder: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = &mut self.revisions else { return };
        if b.saving {
            return;
        }
        b.folder = folder;
        b.recursive = false;
        b.term.clear();
        b.filter.update(cx, |input, cx| input.reset(w, cx));
        self.focus.focus(w, cx);
        self.reload_revision(cx);
    }

    fn toggle_tree_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self
            .revisions
            .as_mut()
            .filter(|b| b.page == Page::Tree && !b.saving && b.archive.is_none())
        else {
            return;
        };
        b.recursive = !b.recursive;
        b.filter.focus_handle(cx).focus(w, cx);
        self.reload_revision(cx);
    }

    fn save_revision(&mut self, cx: &mut Context<Self>) {
        let Some(b) = &mut self.revisions else { return };
        let Some(entry) = b.selected_file().cloned() else {
            return;
        };
        if b.saving
            || b.previewing
            || entry
                .size
                .is_some_and(|size| size > revgrove_git::REVISION_EXPORT_LIMIT)
        {
            return;
        }
        let shown = b.painted();
        let token = b.request.token.clone();
        let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("另存原始文件 · 请选择仓库外的新文件")
            .set_file_name(name.as_ref());
        cx.spawn(async move |this, cx| {
            let Some(dest) = dialog.save_file().await else {
                return;
            };
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if shown.live(s)
                    && s.revisions.as_ref().and_then(Browser::selected_file) == Some(&entry)
                {
                    s.query_revision(Query::Save(entry, dest.path().to_owned()), cx);
                }
            });
        })
        .detach();
    }

    pub fn revision_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(b) = &mut self.revisions else {
            return false;
        };
        let key = &e.keystroke;
        if b.archive.is_some() {
            match key.key.as_str() {
                "escape" => self.leave_archive(w, cx),
                "enter" => self.preview_archive(w, cx),
                _ => {}
            }
            return true;
        }
        if b.page == Page::Stats && self.stats_key(e, w, cx) {
            return true;
        }
        let Some(b) = &mut self.revisions else {
            return true;
        };
        let editing = b.filter.focus_handle(cx).is_focused(w);
        match key.key.as_str() {
            "escape" => self.close_revision(w, cx),
            "f" if key.modifiers.control => b.filter.focus_handle(cx).focus(w, cx),
            "f5" => self.reload_revision(cx),
            "backspace" | "left" if !editing && b.page == Page::Tree => {
                if let Some(parent) = b.folder.parent() {
                    let path = parent.to_owned();
                    self.revision_folder(path, w, cx);
                }
            }
            "enter" | "right" if !editing || key.key == "enter" => {
                if let Some(i) = b.selected {
                    self.select_revision_row(i, true, w, cx);
                }
            }
            "up" | "down" if !b.visible.is_empty() && !b.loading => {
                let pos = b.selected.and_then(|i| b.visible_position(i)).unwrap_or(0);
                let next = if key.key == "up" {
                    pos.saturating_sub(1)
                } else {
                    (pos + 1).min(b.visible.len() - 1)
                };
                let item = b.visible[next];
                b.list.scroll_to_item(next, ScrollStrategy::Nearest);
                self.select_revision_row(item, false, w, cx);
            }
            _ => {}
        }
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{FileView, MAX_LINES, RevisionFile};

    fn preview(bytes: Vec<u8>, omitted: u64) -> FileView {
        FileView::new(RevisionFile {
            oid: "f".repeat(40),
            size: bytes.len() as u64 + omitted,
            bytes,
        })
    }

    #[test]
    fn utf8_truncation_does_not_split_a_character_or_offer_incomplete_text() {
        let long = "中文字符".repeat(75);
        let mut raw = long.as_bytes().to_vec();
        raw.extend_from_slice(&[0xe7, 0xbb]);
        let file = preview(raw, 1);
        assert!(file.limited && !file.hex);
        assert_eq!(
            file.lines
                .iter()
                .map(|(_, s)| s.as_str())
                .collect::<String>(),
            long
        );
        assert_eq!(file.raw.complete_text(), None);
    }

    #[test]
    fn row_and_hex_limits_only_affect_the_visual_preview() {
        let file = preview(vec![b'\n'; MAX_LINES + 100], 0);
        assert!(file.limited && !file.hex);
        assert_eq!(file.lines.len(), MAX_LINES);
        assert_eq!(file.raw.complete_text().unwrap().len(), MAX_LINES + 100);
        let binary = preview(vec![0; 50_000], 0);
        assert!(binary.limited && binary.hex);
        assert_eq!(binary.lines.len(), 256);
        let malformed = preview(
            b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\n".to_vec(),
            0,
        );
        assert!(!malformed.lfs);
        let lfs = preview(
            format!(
                "version https://git-lfs.github.com/spec/v1\noid sha256:{}\nsize 9\n",
                "a".repeat(64)
            )
            .into_bytes(),
            0,
        );
        assert!(lfs.lfs && !lfs.hex);
    }
}
