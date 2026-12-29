//! File-specific history and blame, kept separate from the main commit
//! walk. Historical actions use the path at that commit, including renames.

use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_diff::DiffEncoding;
use revgrove_git::{BlamePage, FileHistoryPage, PreviewSource};
use std::{
    borrow::Cow,
    cell::OnceCell,
    sync::atomic::{AtomicBool, Ordering},
};

const PAGE: usize = 2_000;
const HEIGHT: f32 = 28.;
mod blame;
mod revisions;
pub(crate) use revisions::RevisionResult;

enum Data {
    History(FileHistoryPage),
    Blame(BlamePage),
    Problem(String),
}

/// Sendable, so parked tabs can retire large histories on the worker.
#[derive(Default, Clone)]
pub(crate) struct Rows(Option<Arc<Data>>);

// A comparison retains the history allocation and can return to that same
// list. The file request still changes on both transitions. A callback from
// either old frame must not affect the hidden list or a different visit.
#[derive(Clone, Copy)]
struct InspectionOwner {
    visit: crate::history::HistoryVisit,
    request: worker::Key,
}

impl InspectionOwner {
    fn new(tab: &Tab) -> Self {
        Self {
            visit: tab.history_visit(),
            request: tab.key(Scope::File),
        }
    }

    fn matches(self, tab: &Tab) -> bool {
        self.visit == tab.history_visit()
            && self.request == tab.key(Scope::File)
            && tab.inspecting.is_some()
            && !tab.blame_pending()
            && !tab.showing_commit_details()
            && !tab.history_only
            && !tab.history_popup_open()
    }

    fn active(self, s: &Shell) -> Option<&Tab> {
        s.active_history_visit(self.visit)
            .filter(|t| self.matches(t))
    }

    fn click(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &ClickEvent, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |s, e, w, cx| {
            if self.active(s).is_some() {
                action(s, e, w, cx);
            }
        })
    }
}

fn history_origin<'a>(
    head: Option<&'a str>,
    change: &'a Change,
    target: &'a DiffTarget,
) -> (&'a Path, Option<&'a str>) {
    let old = change.old_path.as_deref().unwrap_or(&change.path);
    match target {
        // A comparison can span unrelated branches. For a deletion B
        // need never have contained the file. Walk its actual left source.
        DiffTarget::Range(base, _) if change.index == 'D' => (old, Some(base)),
        // A single commit's deletion is itself part of the file history.
        DiffTarget::Commit(tip) | DiffTarget::Range(_, tip) => (change.path.as_path(), Some(tip)),
        _ => (old, head),
    }
}

impl Rows {
    pub fn len(&self) -> usize {
        match self.0.as_deref() {
            Some(Data::History(data)) => data.entries.len(),
            Some(Data::Blame(data)) => data.lines.len(),
            _ => 0,
        }
    }
    pub fn clear(&mut self) {
        self.0 = None;
    }
    fn read(
        repo: &Repository,
        change: &Change,
        target: &DiffTarget,
        blame: bool,
        limit: usize,
        cancel: &revgrove_git::CancelToken,
    ) -> revgrove_git::Result<Data> {
        if blame {
            return repo.blame_change(target, change, cancel).map(Data::Blame);
        }
        let (path, rev) = history_origin(repo.head.as_deref(), change, target);
        repo.file_history_page(path, rev, limit, cancel)
            .map(Data::History)
    }
    fn get(&self, i: usize, encoding: DiffEncoding) -> Option<Entry<'_>> {
        match self.0.as_deref()? {
            Data::History(page) => {
                let change = page.entries.get(i)?;
                Some(Entry {
                    id: &change.id,
                    author: &change.author,
                    email: &change.email,
                    subject: &change.subject,
                    timestamp: change.timestamp,
                    path: &change.path,
                    previous: change.previous_path.as_deref(),
                    kind: Some(change.kind),
                    similarity: change.similarity,
                    original: None,
                    line: None,
                    text: Cow::Borrowed(""),
                })
            }
            Data::Blame(page) => {
                let row = page.lines.get(i)?;
                let text = match encoding {
                    DiffEncoding::Utf8 => Cow::Borrowed(row.text.as_str()),
                    DiffEncoding::Utf8Bom if row.line != 1 => Cow::Borrowed(row.text.as_str()),
                    _ => encoding.decode_bytes(row.raw_text()),
                };
                Some(Entry {
                    id: &row.id,
                    author: &row.author,
                    email: &row.email,
                    subject: &row.subject,
                    timestamp: row.timestamp,
                    path: &row.path,
                    previous: None,
                    kind: None,
                    similarity: None,
                    original: Some(row.original_line),
                    line: Some(row.line),
                    text,
                })
            }
            Data::Problem(_) => None,
        }
    }
}

struct Entry<'a> {
    id: &'a str,
    author: &'a str,
    email: &'a str,
    subject: &'a str,
    timestamp: i64,
    path: &'a Path,
    previous: Option<&'a Path>,
    kind: Option<char>,
    similarity: Option<u8>,
    original: Option<usize>,
    line: Option<usize>,
    text: Cow<'a, str>,
}

impl Entry<'_> {
    fn local(&self) -> bool {
        self.id.bytes().all(|b| b == b'0')
    }
    fn author(&self) -> &str {
        if self.local() {
            "未提交"
        } else {
            self.author
        }
    }
    fn date(&self) -> String {
        if self.local() {
            return String::new();
        }
        chrono::DateTime::from_timestamp(self.timestamp, 0)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d")
                    .to_string()
            })
            .unwrap_or_default()
    }
    fn matches(&self, terms: &[String]) -> bool {
        terms.iter().all(|term| {
            let has = |s: &str| s.to_lowercase().contains(term);
            self.id.contains(term)
                || has(self.author())
                || has(self.email)
                || has(self.subject)
                || has(&self.path.to_string_lossy())
                || self
                    .previous
                    .is_some_and(|path| has(&path.to_string_lossy()))
                || has(&self.text)
                || self.line.is_some_and(|n| n.to_string() == *term)
        })
    }
    fn label(&self) -> String {
        let mut path = self.path.display().to_string();
        if let Some(old) = self.previous {
            path = format!(
                "{} → {}  {}%",
                old.display(),
                path,
                self.similarity.unwrap_or_default()
            );
        }
        if let (Some(source), Some(current)) = (self.original, self.line) {
            path = format!("{path}   原第 {source} 行 → 当前第 {current} 行");
        }
        if self.local() {
            return format!("尚未提交\n{path}");
        }
        format!(
            "{}  ·  {}\n{} <{}>    {}\n{}",
            self.id,
            self.subject,
            self.author,
            self.email,
            self.date(),
            path
        )
    }
    fn jump(&self) -> Option<Location> {
        (!self.local()).then(|| Location {
            id: self.id.to_owned(),
            path: self.path.to_owned(),
            line: self.original.and_then(|n| u32::try_from(n).ok()),
        })
    }
}

pub(crate) struct Location {
    id: String,
    path: PathBuf,
    line: Option<u32>,
}

impl Location {
    pub fn matches(&self, target: Option<&DiffTarget>) -> bool {
        matches!(target,Some(DiffTarget::Commit(id)) if id==&self.id)
    }
}

#[derive(Default)]
pub(crate) struct State {
    limit: usize,
    input: Option<Entity<TextInput>>,
    query: String,
    author_only: Option<String>,
    pinned: Option<String>,
    filtered: Option<Arc<[usize]>>,
    pending: Option<Arc<AtomicBool>>,
    focus: OnceCell<FocusHandle>,
    cursor: Option<usize>,
    // A history reader can replace the preview with any other media type.
    // Only a known text preview of the original file enables its blame.
    source_can_blame: bool,
    blame: blame::Navigation,
    revision_a: Option<revgrove_git::FileRevision>,
    comparison: Option<Box<revisions::Comparison>>,
}

impl State {
    pub(crate) fn list_focused(&self, w: &Window) -> bool {
        self.focus.get().is_some_and(|f| f.is_focused(w))
    }
    fn focus(&self, cx: &App) -> &FocusHandle {
        self.focus.get_or_init(|| cx.focus_handle())
    }
    fn cancel(&mut self) {
        if let Some(token) = self.pending.take() {
            token.store(true, Ordering::Relaxed);
        }
    }
    fn count(&self, data: &Rows) -> usize {
        self.filtered
            .as_ref()
            .map_or_else(|| data.len(), |m| m.len())
    }
    fn source(&self, visual: usize) -> Option<usize> {
        match &self.filtered {
            Some(map) => map.get(visual).copied(),
            None => Some(visual),
        }
    }
    // Unlike an explicit row, the footer follows the cursor at the time
    // of activation, but only within the same inspection result.
    fn footer_cursor(&self, painted: &Rows, live: &Rows) -> Option<usize> {
        if self.pending.is_some() || !Arc::ptr_eq(painted.0.as_ref()?, live.0.as_ref()?) {
            return None;
        }
        let visual = self.cursor?;
        (self.source(visual)? < live.len()).then_some(visual)
    }
    // A background filter can finish after mouse-down, but before the
    // previous frame is replaced. Never interpret an old row as a new one.
    fn accepts(&self, visual: usize, source: usize) -> bool {
        self.pending.is_none() && self.source(visual) == Some(source)
    }
    fn active_filter(&self) -> bool {
        !self.query.is_empty() || self.pinned.is_some() || self.author_only.is_some()
    }
}
impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Tab {
    pub(crate) fn file_allows_blame(&self) -> bool {
        if self.inspecting.is_some() || self.comparing_file_revisions() {
            return self.inspector.source_can_blame;
        }
        // History can be opened while a preview is in flight. Starting it
        // cancels the preview, so the absence of an image proves nothing.
        self.file.is_some() && self.patch.is_some() && self.media.is_none() && self.paged.is_none()
    }

    pub(crate) fn inspect(&mut self, blame: bool, jobs: &Jobs) {
        let source_can_blame = self.file_allows_blame();
        if blame && !source_can_blame && self.inspecting != Some(true) {
            return;
        }
        if self.comparing_file_revisions() {
            self.leave_revision_pair();
            // Restore the saved list for History. Blame must start a fresh
            // read of the selected change, never either historical endpoint.
            if !blame {
                return;
            }
        }
        if self.inspecting == Some(blame) {
            self.requests[2].next();
            self.inspected.clear();
            self.inspector = State::default();
            self.inspecting = None;
            self.offset = 0.;
            if self.patch.is_none()
                && self.media.is_none()
                && self.paged.is_none()
                && let Some(i) = self.file
            {
                self.select_file(i, jobs);
            }
            return;
        }
        self.inspecting = Some(blame);
        self.inspector = State::default();
        self.inspector.limit = PAGE;
        self.inspector.source_can_blame = source_can_blame;
        self.inspect_scroll = UniformListScrollHandle::new();
        self.diff.switch_layout();
        self.anchor = None;
        self.line = None;
        self.offset = 0.;
        self.request_inspection(jobs);
    }

    fn request_inspection(&mut self, jobs: &Jobs) {
        let Some(blame) = self.inspecting else { return };
        self.requests[2].next();
        self.inspector.cancel();
        self.inspected.clear();
        let (Some(repo), Some(file), Some(target)) = (
            self.repo.clone(),
            self.file.and_then(|i| self.files.get(i).cloned()),
            self.target.clone(),
        ) else {
            return;
        };
        let limit = self.inspector.limit;
        let key = self.key(Scope::File);
        let token = self.requests[2].token.clone();
        jobs.run(key, token, move |cancel| {
            let data = Rows::read(&repo, &file, &target, blame, limit, cancel)
                .unwrap_or_else(|e| Data::Problem(e.to_string()));
            Ok(Payload::Inspect(Rows(Some(Arc::new(data)))))
        });
    }

    pub(crate) fn receive_inspection(&mut self, rows: Rows, cx: &Context<Shell>) {
        let more = self.inspector.limit > PAGE;
        self.inspected = rows;
        if self.inspector.active_filter() {
            self.filter_inspection(cx);
        } else if !more {
            self.inspector.cursor = (self.inspected.len() != 0).then_some(0);
        }
    }

    fn selected_inspection(&self) -> Option<Entry<'_>> {
        self.inspected.get(
            self.inspector.source(self.inspector.cursor?)?,
            self.encoding,
        )
    }

    fn filter_inspection(&mut self, cx: &Context<Shell>) {
        self.filter_inspection_at(cx, None);
    }

    fn filter_inspection_at(&mut self, cx: &Context<Shell>, preferred: Option<usize>) {
        self.inspector.cancel();
        self.inspector.cursor = None;
        self.inspect_scroll.scroll_to_item(0, ScrollStrategy::Top);
        if !self.inspector.active_filter() {
            self.inspector.filtered = None;
            self.inspector.cursor = preferred
                .filter(|&i| i < self.inspected.len())
                .or_else(|| (self.inspected.len() != 0).then_some(0));
            if let Some(i) = preferred.filter(|&i| self.inspector.cursor == Some(i)) {
                self.inspect_scroll
                    .scroll_to_item(i, ScrollStrategy::Center);
            }
            return;
        }
        let id = self.id;
        let rows = self.inspected.clone();
        let encoding = self.encoding;
        let pin = self.inspector.pinned.clone();
        let author = self.inspector.author_only.clone();
        let query = self.inspector.query.clone();
        let token = Arc::new(AtomicBool::new(false));
        self.inspector.pending = Some(token.clone());
        cx.spawn(async move |this, cx| {
            if !query.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
            }
            if token.load(Ordering::Relaxed) {
                return;
            }
            let stop = token.clone();
            let matched = cx
                .background_executor()
                .spawn(async move {
                    let terms = query
                        .split_whitespace()
                        .map(|v| v.to_lowercase())
                        .collect::<Vec<_>>();
                    let mut result = vec![];
                    for i in 0..rows.len() {
                        if stop.load(Ordering::Relaxed) {
                            return None;
                        }
                        let item = rows.get(i, encoding)?;
                        if pin.as_ref().is_none_or(|v| v == item.id)
                            && author.as_ref().is_none_or(|v| v == item.email)
                            && item.matches(&terms)
                        {
                            result.push(i);
                        }
                    }
                    Some(Arc::<[usize]>::from(result))
                })
                .await;
            let Some(matched) = matched else { return };
            let _ = this.update(cx, |shell, cx| {
                let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.id == id) else {
                    return;
                };
                if tab
                    .inspector
                    .pending
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &token))
                {
                    trace(
                        shell.startup,
                        &format!("inspect-filter matches={}", matched.len()),
                    );
                    tab.inspector.pending = None;
                    let restored = preferred.and_then(|i| matched.binary_search(&i).ok());
                    tab.inspector.cursor = restored.or_else(|| (!matched.is_empty()).then_some(0));
                    if let Some(i) = restored {
                        tab.inspect_scroll.scroll_to_item(i, ScrollStrategy::Center);
                    }
                    tab.inspector.filtered = Some(matched);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn preferred_inspected_file(&mut self) -> Result<Option<usize>, String> {
        let Some(location) = self.inspect_target.as_ref() else {
            return Ok(None);
        };
        if !location.matches(self.target.as_ref()) {
            self.inspect_target = None;
            return Ok(None);
        }
        let index = self
            .files
            .iter()
            .position(|f| f.path == location.path)
            .or_else(|| {
                self.files
                    .iter()
                    .position(|f| f.old_path.as_ref() == Some(&location.path))
            });
        if index.is_none() {
            let message = format!("此提交的差异中没有目标路径 {}", location.path.display());
            self.inspect_target = None;
            return Err(message);
        }
        Ok(index)
    }

    pub(crate) fn position_inspected_line(&mut self) -> bool {
        let Some(location) = self.inspect_target.take() else {
            return false;
        };
        if location.matches(self.target.as_ref())
            && let Some(file) = self.file.and_then(|i| self.files.get(i))
            && (file.path == location.path || file.old_path.as_ref() == Some(&location.path))
            && let Some(line) = location.line
            && let Some(index) = self
                .patch
                .as_ref()
                .and_then(|doc| doc.source_index(revgrove_diff::Side::Right, line))
        {
            self.diff.inspect_position(index);
            return true;
        }
        false
    }
}

impl Shell {
    fn follow_file_origin(&mut self, visual: usize, w: &mut Window, cx: &mut Context<Self>) {
        let t = &mut self.tabs[self.active];
        if t.inspector.pending.is_some() {
            return;
        }
        t.inspector.cursor = Some(visual);
        let Some(location) = t.selected_inspection().and_then(|r| r.jump()) else {
            self.notice = "此行尚未提交，没有可定位的提交".into();
            cx.notify();
            return;
        };
        self.jump(&location.id, w, cx);
        self.tabs[self.active].inspect_target = Some(location);
        trace(self.startup, "inspect-jump");
        cx.notify();
    }

    fn bind_inspect_filter(tab: &mut Tab, cx: &mut Context<Self>) {
        let id = tab.id;
        if tab.inspector.input.is_none() {
            let field =
                TextInput::prefilled("筛选作者、提交、路径或内容", &tab.inspector.query, 1, cx);
            cx.observe(&field, move |shell, input, cx| {
                let Some(tab) = shell.tabs.iter_mut().find(|t| t.id == id) else {
                    return;
                };
                if tab.inspecting.is_none()
                    || tab.blame_pending()
                    || tab.inspector.input.as_ref() != Some(&input)
                {
                    return;
                }
                let text = input.read(cx).content.trim();
                if tab.inspector.query != text {
                    tab.inspector.query = text.to_owned();
                    tab.filter_inspection(cx);
                    cx.notify();
                }
            })
            .detach();
            tab.inspector.input = Some(field);
        }
    }

    fn inspect_filter_field(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        Self::bind_inspect_filter(tab, cx);
        tab.inspector
            .input
            .as_ref()
            .unwrap()
            .focus_handle(cx)
            .focus(w, cx);
        cx.notify();
    }

    fn clear_inspect_filter(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        tab.inspector.query.clear();
        tab.inspector.input = None;
        tab.inspector.author_only = None;
        tab.inspector.pinned = None;
        tab.filter_inspection(cx);
        tab.inspector.focus(cx).focus(w, cx);
        trace(self.startup, "inspect-cleared");
        cx.notify();
    }

    fn inspect_copy(&mut self, identifier: bool, cx: &mut Context<Self>) {
        let t = &self.tabs[self.active];
        if t.inspecting.is_none() || t.inspector.pending.is_some() {
            return;
        }
        let Some(row) = t.selected_inspection() else {
            return;
        };
        let value = if identifier {
            if row.local() {
                return;
            }
            row.id.to_owned()
        } else if row.line.is_some() {
            row.text.into_owned()
        } else {
            row.subject.to_owned()
        };
        cx.write_to_clipboard(ClipboardItem::new_string(value));
        self.notice = "已复制".into();
        cx.notify();
    }

    pub(crate) fn inspection_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(t) = self.tabs.get(self.active) else {
            return false;
        };
        if t.comparing_file_revisions() {
            if event.keystroke.key == "escape"
                && !self.overview
                && self.can_open()
                && !self.search.focus_handle(cx).is_focused(w)
                && t.revision_escape_returns(self.focus.is_focused(w))
            {
                self.return_to_file_history(w, cx);
                return true;
            }
            return false;
        }
        let Some(blame) = t.inspecting else {
            return false;
        };
        if self.overview || self.actions.page.is_some() {
            return false;
        }
        let k = &event.keystroke;
        let key = k.key.as_str();
        let ctrl = k.modifiers.control;
        if t.blame_pending() && t.inspector.list_focused(w) {
            if key == "escape" {
                self.tabs[self.active].cancel_blame();
                trace(self.startup, "blame-nav-cancel");
                cx.notify();
            }
            return crate::diff_view::reader_field_keeps_key(ctrl, key);
        }
        let typing = t
            .inspector
            .input
            .as_ref()
            .filter(|f| f.focus_handle(cx).is_focused(w));
        if ctrl && k.modifiers.shift && key == "f" {
            self.inspect_filter_field(w, cx);
            return true;
        }
        if !t.inspector.focus(cx).is_focused(w) && typing.is_none() {
            return false;
        }
        if typing.is_some_and(|field| field.read(cx).is_composing()) {
            return true;
        }
        let count = t.inspector.count(&t.inspected);
        let cursor = t.inspector.cursor;
        match (ctrl, key) {
            (_, "escape") => {
                if t.inspector.active_filter() || t.inspector.input.is_some() {
                    self.clear_inspect_filter(w, cx);
                } else {
                    self.tabs[self.active].inspect(blame, &self.jobs);
                    self.focus.focus(w, cx);
                }
            }
            (_, "enter") => {
                if let Some(i) = cursor {
                    self.follow_file_origin(i, w, cx);
                }
            }
            (false, "up" | "down" | "pageup" | "pagedown") => {
                if count > 0 {
                    let step = if key.starts_with("page") { 10 } else { 1 };
                    let i = if matches!(key, "up" | "pageup") {
                        cursor.unwrap_or(0).saturating_sub(step)
                    } else {
                        cursor.map_or(0, |i| (i + step).min(count - 1))
                    };
                    let t = &mut self.tabs[self.active];
                    t.inspector.cursor = Some(i);
                    t.inspect_scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                }
            }
            _ if typing.is_some() => {
                return crate::diff_view::reader_field_keeps_key(ctrl, key);
            }
            (true, "c") => self.inspect_copy(k.modifiers.shift, cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(crate) fn toggle_inspection(
        &mut self,
        blame: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[self.active];
        if !blame && tab.comparing_file_revisions() {
            trace(self.startup, "file-revisions-back");
        }
        tab.inspect(blame, &self.jobs);
        if tab.inspecting.is_some() {
            tab.inspector.focus(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        cx.notify();
    }

    fn inspection_row(
        &self,
        tab: &Tab,
        idx: usize,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let source = tab.inspector.source(idx)?;
        let item = tab.inspected.get(source, tab.encoding)?;
        let owner = InspectionOwner::new(tab);
        let rows = tab.inspected.0.clone()?;
        let valid = move |s: &Shell| {
            owner.active(s).is_some_and(|t| {
                t.inspected
                    .0
                    .as_ref()
                    .is_some_and(|now| Arc::ptr_eq(&rows, now))
                    && t.inspector.accepts(idx, source)
            })
        };
        let shift = tab.offset;
        let narrow_history = item.kind.is_some() && self.nav.panels.reader < 680.;
        let mut result = btn(("entry", idx), p, tab.inspector.cursor == Some(idx))
            .rounded_none()
            .w_full()
            .h(px(HEIGHT))
            .gap_2()
            .tooltip(tip(item.label(), p))
            .child(badge(
                p,
                if item.local() {
                    "本地"
                } else {
                    short(item.id)
                }
                .to_owned(),
            ))
            .when(!narrow_history, |entry| {
                entry
                    .child(
                        cut()
                            .w(px(104.))
                            .flex_shrink_0()
                            .child(item.author().to_owned()),
                    )
                    .child(
                        cut()
                            .w(px(83.))
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(rgb(p.dim))
                            .child(item.date()),
                    )
            });
        if let Some(line) = item.line {
            let width = f32::from(
                tab.inspect_scroll
                    .0
                    .borrow()
                    .base_handle
                    .bounds()
                    .size
                    .width,
            )
            .max(600.);
            let left = (shift / 7.4) as usize;
            let cut = revgrove_diff::TextMetrics::default().window(
                source,
                &item.text,
                left.saturating_sub(10)..left + (width / 6.) as usize + 12,
            );
            let visible = revgrove_diff::RenderedText::new(&item.text, &cut)?;
            let gap = left.saturating_sub(cut.column) as f32 * 7.4;
            let previous = source
                .checked_sub(1)
                .and_then(|i| tab.inspected.get(i, tab.encoding));
            let first = previous.is_none_or(|v| v.id != item.id);
            result = result
                .when(first, |d| d.border_t_1().border_color(rgb(p.line)))
                .child(
                    div()
                        .w(px(48.))
                        .text_right()
                        .text_color(rgb(p.dim))
                        .child(line.to_string()),
                )
                .child(
                    div().flex_1().overflow_hidden().child(
                        div()
                            .font_family("Consolas")
                            .whitespace_nowrap()
                            .relative()
                            .left(px(-gap))
                            .child(visible.text),
                    ),
                );
        } else {
            let (color, mark) = match item.kind {
                Some('A') => (p.green, "A"),
                Some('D') => (p.red, "D"),
                Some('R') => (p.accent, "R"),
                Some('C') => (p.accent, "C"),
                Some('T') => (p.accent, "T"),
                Some(' ') => (p.dim, "—"),
                _ => (p.dim, "M"),
            };
            result = result
                .child(
                    div()
                        .text_color(rgb(color))
                        .font_family("Consolas")
                        .child(mark),
                )
                .child(cut().flex_1().child(item.subject.to_owned()));
            let path = item.path.to_owned();
            let id = item.id.to_owned();
            let can_export = valid.clone();
            let can_read = valid.clone();
            let can_choose = valid.clone();
            let selected = tab.inspector.revision_a.as_ref();
            let marked = selected.is_some_and(|a| a.commit == item.id && a.path == item.path);
            let role = if marked {
                "取消 A"
            } else if selected.is_some() {
                "与 A 比较"
            } else {
                "设为 A"
            };
            let expected = selected.cloned();
            result = result
                .child(
                    cut()
                        .max_w(px(145.))
                        .text_color(rgb(p.dim))
                        .text_size(px(11.))
                        .child(path.display().to_string()),
                )
                .child(
                    btn(("history-read", idx), p, false)
                        .px_1()
                        .child("阅读")
                        .tooltip(tip("在此查看当时文件和该次改动，保留原提交选择", p))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            if can_read(s) {
                                s.show_file_revision(idx, source, w, cx);
                            }
                        })),
                )
                .child(
                    btn(("history-compare", idx), p, marked)
                        .px_1()
                        .child(role)
                        .tooltip(tip("固定一个版本作为 A，再选另一条作为 B。只比较该文件，按各自提交时的路径读取。", p))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            if can_choose(s)
                                && s.tabs[s.active].inspector.revision_a == expected
                            {
                                s.choose_file_revision(idx, source, w, cx);
                            }
                        })),
                )
                .child(
                    btn(("history-patch", idx), p, false)
                        .child("补丁")
                        .tooltip(tip("按这个提交当时的文件名导出补丁", p))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            if !can_export(s) {
                                trace(s.startup, "inspect-stale");
                                s.notice = "筛选结果已变化，请重新选择要导出的版本".into();
                                cx.notify();
                                return;
                            }
                            s.open_patch_dialog(Some((id.clone(), path.clone())), w, cx);
                        })),
                );
        }
        let history = item.kind.is_some();
        Some(result.on_click(cx.listener(move |s, _, w, cx| {
            if !valid(s) {
                return;
            }
            if history {
                s.follow_file_origin(idx, w, cx);
            } else {
                let t = &mut s.tabs[s.active];
                t.inspector.cursor = Some(idx);
                t.inspector.focus(cx).focus(w, cx);
                trace(s.startup, "inspect-line");
                let m = w.modifiers();
                if m.control && !m.alt && !m.shift && !m.platform {
                    trace(s.startup, "inspect-follow-line");
                    s.open_line_blame(w, cx);
                }
                cx.notify();
            }
        })))
    }

    pub(crate) fn inspection_view(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        if t.blame_pending()
            && let Some(actions) = self.blame_controls(p, cx)
        {
            // Keep the same focus target in the interface while the
            // worker runs. Esc must still reach the current inspection.
            return col()
                .track_focus(t.inspector.focus(cx))
                .flex_1()
                .child(actions);
        }
        let id = t.id;
        let owner = InspectionOwner::new(t);
        let state = &t.inspector;
        let count = state.count(&t.inspected);
        let mut controls = bar(p).text_size(px(12.));
        let label = match t.inspected.0.as_deref() {
            Some(Data::Blame(page)) => match &page.source {
                PreviewSource::Index => "暂存区".to_owned(),
                PreviewSource::WorkingTree => "工作区".to_owned(),
                PreviewSource::Tree(id) => format!("提交 {}", short(id)),
            },
            _ => "文件历史".into(),
        };
        controls = controls
            .child(badge(p, label))
            .child(if state.pending.is_some() {
                "筛选中…".into()
            } else if state.active_filter() {
                format!("{count}/{}", t.inspected.len())
            } else {
                count.to_string()
            });
        if let Some(field) = &state.input {
            controls = controls.child(
                crate::probe::instrument(div().id("inspect-query"), &"inspect-query".into())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .child(input_field(field, p)),
            );
        } else {
            controls = controls.child(div().flex_1()).child(
                btn("inspect-find", p, false)
                    .child(glyph(Glyph::Search))
                    .child("筛选")
                    .tooltip(tip("筛选作者、提交、路径或内容   Ctrl+Shift+F", p))
                    .on_click(owner.click(cx, |s, _, w, cx| s.inspect_filter_field(w, cx))),
            );
        }
        if state.active_filter() || state.input.is_some() {
            controls = controls.child(
                btn("inspect-clear", p, false)
                    .child("清除")
                    .on_click(owner.click(cx, |s, _, w, cx| s.clear_inspect_filter(w, cx))),
            );
        }
        if t.inspecting == Some(true) {
            let label = match t.encoding {
                DiffEncoding::Utf8 => "UTF-8",
                DiffEncoding::Utf8Bom => "UTF-8 BOM",
                DiffEncoding::Gb18030 => "GB18030",
            };
            controls = controls.child(
                btn("inspect-encoding", p, t.encoding != DiffEncoding::Utf8)
                    .child(label)
                    .on_click(owner.click(cx, |s, _, _, cx| {
                        let tab = &mut s.tabs[s.active];
                        tab.encoding = match tab.encoding {
                            DiffEncoding::Utf8 => DiffEncoding::Gb18030,
                            DiffEncoding::Gb18030 => DiffEncoding::Utf8Bom,
                            DiffEncoding::Utf8Bom => DiffEncoding::Utf8,
                        };
                        if tab.inspector.active_filter() {
                            tab.filter_inspection(cx);
                        }
                        cx.notify();
                    })),
            );
            for (id, label, move_by) in [("inspect-left", "←", -144.), ("inspect-right", "→", 144.)]
            {
                controls = controls.child(btn(id, p, t.offset > 0.).child(label).on_click(
                    owner.click(cx, move |s, _, _, cx| {
                        let t = &mut s.tabs[s.active];
                        t.offset = (t.offset + move_by).max(0.);
                        cx.notify();
                    }),
                ));
            }
        } else if let Some(Data::History(page)) = t.inspected.0.as_deref()
            && page.has_more
        {
            controls = controls.child(btn("inspect-more", p, false).child("更多").on_click(
                owner.click(cx, |s, _, _, cx| {
                    let tab = &mut s.tabs[s.active];
                    tab.inspector.limit = tab.inspector.limit.saturating_mul(2);
                    tab.request_inspection(&s.jobs);
                    cx.notify();
                }),
            ));
        }
        let mut view = col()
            .track_focus(state.focus(cx))
            .flex_1()
            .overflow_hidden()
            .child(controls);
        if let Some(actions) = self.blame_controls(p, cx) {
            view = view.child(actions);
        }
        if let Some(a) = &state.revision_a {
            view = view.child(self.file_revision_anchor(a, p, cx));
        }
        let note = match t.inspected.0.as_deref() {
            None => Some("正在读取文件记录…"),
            Some(Data::Problem(error)) => Some(error.as_str()),
            _ if count == 0 && state.pending.is_some() => Some("正在筛选…"),
            _ if count == 0 && state.active_filter() => Some("没有匹配的行"),
            _ if count == 0 => Some("当前版本没有可显示的记录"),
            _ => None,
        };
        if let Some(note) = note {
            return view.child(div().p_3().text_color(rgb(p.dim)).child(note.to_owned()));
        }
        view = view.child(scroll_list(
            "rail-inspect",
            uniform_list(
                ("inspect", id as usize),
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(t) = s.tabs.get(s.active).filter(|t| t.id == id) else {
                        return vec![];
                    };
                    range
                        .filter_map(|i| s.inspection_row(t, i, p, cx))
                        .collect()
                }),
            ),
            &t.inspect_scroll,
            p,
            cx,
        ));
        let mut footer = bar(p).text_size(px(12.));
        if let Some(row) = t.selected_inspection() {
            let hint = match row.original {
                Some(n) if !row.local() => {
                    format!("{} · 原第 {n} 行 · {}", row.path.display(), row.subject)
                }
                Some(_) => "当前内容尚未提交".into(),
                None => format!("{} · {}", row.path.display(), row.subject),
            };
            let painted = t.inspected.clone();
            footer = footer.child(cut().flex_1().text_color(rgb(p.dim)).child(hint));
            if !row.local() {
                if row.line.is_some() {
                    footer = footer.child(
                        btn("inspect-pin", p, state.pinned.is_some())
                            .child("同提交")
                            .on_click(owner.click(cx, |s, _, _, cx| {
                                let t = &mut s.tabs[s.active];
                                t.inspector.pinned = if t.inspector.pinned.is_none() {
                                    t.selected_inspection().map(|r| r.id.to_owned())
                                } else {
                                    None
                                };
                                t.filter_inspection(cx);
                                cx.notify();
                            })),
                    );
                }
                footer = footer
                    .child(
                        btn("inspect-author", p, state.author_only.is_some())
                            .child("同作者")
                            .on_click(owner.click(cx, |s, _, _, cx| {
                                let t = &mut s.tabs[s.active];
                                t.inspector.author_only = if t.inspector.author_only.is_none() {
                                    t.selected_inspection().map(|r| r.email.to_owned())
                                } else {
                                    None
                                };
                                t.filter_inspection(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        btn("inspect-origin", p, false)
                            .child("定位变更")
                            .tooltip(tip("按原始路径定位提交和对应变更行   Enter", p))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(index) = owner.active(s).and_then(|tab| {
                                    tab.inspector.footer_cursor(&painted, &tab.inspected)
                                }) {
                                    s.follow_file_origin(index, w, cx)
                                }
                            })),
                    )
                    .child(
                        btn("inspect-copy-id", p, false)
                            .child("复制 ID")
                            .on_click(owner.click(cx, |s, _, _, cx| s.inspect_copy(true, cx))),
                    );
            }
            footer = footer.child(
                btn("inspect-copy-text", p, false)
                    .child(if row.line.is_some() {
                        "复制行"
                    } else {
                        "复制摘要"
                    })
                    .on_click(owner.click(cx, |s, _, _, cx| s.inspect_copy(false, cx))),
            );
        } else {
            footer = footer.child("选择记录后可定位或复制");
        }
        view.child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, Cow, DiffTarget, Entry, Path, State, history_origin};

    #[test]
    fn deleted_ranges_walk_left_but_commits_and_renames_keep_their_own_tip() {
        let mut change = Change {
            path: "later".into(),
            old_path: Some("earlier".into()),
            index: 'D',
            worktree: ' ',
        };
        let branches = DiffTarget::Range("left".into(), "right".into());
        assert_eq!(
            history_origin(None, &change, &branches),
            (Path::new("earlier"), Some("left"))
        );
        let delete_commit = DiffTarget::Commit("delete".into());
        assert_eq!(
            history_origin(None, &change, &delete_commit),
            (Path::new("later"), Some("delete"))
        );
        change.index = 'R';
        assert_eq!(
            history_origin(None, &change, &branches),
            (Path::new("later"), Some("right"))
        );
        assert_eq!(
            history_origin(Some("head"), &change, &DiffTarget::Staged),
            (Path::new("earlier"), Some("head"))
        );
    }
    #[test]
    fn footer_follows_current_cursor_but_never_a_different_read() {
        use super::{Arc, Data, FileHistoryPage, Rows};
        let page = FileHistoryPage {
            entries: (0..3)
                .map(|n| revgrove_git::FileHistoryEntry {
                    id: n.to_string(),
                    parents: vec![],
                    author: String::new(),
                    email: String::new(),
                    timestamp: 0,
                    subject: String::new(),
                    path: "p".into(),
                    previous_path: None,
                    kind: 'M',
                    similarity: None,
                })
                .collect(),
            has_more: false,
        };
        let painted = Rows(Some(Arc::new(Data::History(page.clone()))));
        let latest = painted.clone();
        let mut viewer = State::default();
        assert_eq!(viewer.footer_cursor(&painted, &latest), None);
        viewer.cursor = Some(0);
        assert_eq!(viewer.footer_cursor(&painted, &latest), Some(0));
        viewer.cursor = Some(1);
        assert_eq!(viewer.footer_cursor(&painted, &latest), Some(1));
        let refreshed = Rows(Some(Arc::new(Data::History(page))));
        assert_eq!(viewer.footer_cursor(&painted, &refreshed), None);
        viewer.pending = Some(Default::default());
        assert_eq!(viewer.footer_cursor(&painted, &latest), None);
        viewer.pending = None;
        viewer.filtered = Some(vec![0].into());
        assert_eq!(viewer.footer_cursor(&painted, &latest), None);
    }

    #[test]
    fn a_click_must_keep_its_original_row_across_filter_completion() {
        let mut filter = State::default();
        assert!(filter.accepts(1, 1));
        filter.pending = Some(Default::default());
        assert!(!filter.accepts(1, 1));
        filter.pending = None;
        filter.filtered = Some(vec![2, 3].into());
        assert!(!filter.accepts(1, 1));
        assert!(filter.accepts(1, 3));
        assert!(!filter.accepts(2, 2));
    }
    #[test]
    fn filters_follow_old_paths_case_and_line_numbers_without_inventing_commits() {
        let mut item = Entry {
            id: "abc123",
            author: "Alice",
            email: "test@example.invalid",
            subject: "修复寄存器",
            timestamp: 1,
            path: Path::new("new.rs"),
            previous: Some(Path::new("OLD.rs")),
            kind: None,
            similarity: None,
            original: Some(27),
            line: Some(33),
            text: Cow::Borrowed("let VAR = 3;"),
        };
        assert!(item.matches(&[
            "alice".into(),
            "修复".into(),
            "old.rs".into(),
            "var".into(),
            "33".into()
        ]));
        assert!(!item.matches(&["unrelated".into()]));
        assert_eq!(item.jump().unwrap().line, Some(27));
        item.id = "0000000000000000000000000000000000000000";
        assert!(item.jump().is_none());
    }
}
