//! History UI and background page construction. Sparse search results don't
//! have contiguous parents and deliberately have no connecting lanes.
use super::*;
use revgrove_git::{CancelToken, Commit, HistoryOrder, HistoryQuery, HistoryScope, HistorySearch};
use revgrove_graph::{Ancestry, CompactGraph as Graph, Frame, GraphBatch, Viewport};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
};
#[path = "history_appearance.rs"]
mod appearance;
#[path = "history_columns.rs"]
mod columns;
#[path = "history_directory.rs"]
mod directory;
#[path = "history_double.rs"]
mod double;
#[path = "history_head.rs"]
mod head;
#[path = "history_hints.rs"]
mod hints;
#[path = "history_graph.rs"]
mod lane_view;
#[path = "history_locator.rs"]
mod locator;
#[path = "history_marks.rs"]
mod marks;
#[path = "history_navigation.rs"]
mod navigation;
#[path = "history_page.rs"]
mod page;
#[path = "history_pan.rs"]
mod pan;
pub(crate) use locator::{id_candidate, resolve_local_commit};
use pan::PITCH;
#[path = "history_refs.rs"]
mod reference_picker;
#[path = "history_relations.rs"]
mod relations;
#[path = "history_reveal.rs"]
mod reveal;
#[path = "history_selection.rs"]
mod selection;
pub(crate) use navigation::ParkedComparison;
pub(crate) use reference_picker::Picker as ReferencePicker;
pub(crate) use relations::Inspector;
pub(crate) use selection::{CopyFormat, HistoryFrame};
use ui::*;

pub(super) const PAGE: usize = 20_000;
const PREVIEW: usize = 200;

// Index the existing interned object, so each checkout needs only a pointer
// and a row number per entry. Borrowed lookups still compare the full OID.
struct Oid(Arc<Commit>);
impl std::borrow::Borrow<str> for Oid {
    fn borrow(&self) -> &str {
        &self.0.id
    }
}
impl PartialEq for Oid {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}
impl Eq for Oid {}
impl Hash for Oid {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.id.hash(state)
    }
}

#[derive(Default)]
pub(crate) struct History {
    pub commits: Vec<Arc<Commit>>,
    pub graph: Graph,
    positions: HashMap<Oid, usize>,
    query: HistoryQuery,
    upstream: Option<revgrove_git::HistoryUpstream>,
    next: Option<String>,
}

fn traversal(query: &HistoryQuery) -> Ancestry {
    if query.first_parent {
        Ancestry::FirstParent
    } else {
        Ancestry::All
    }
}

impl History {
    pub(super) fn push(&mut self, c: Arc<Commit>) {
        if self.query.search.is_none() {
            self.graph
                .push_with(&c.id, &c.parents, traversal(&self.query));
        }
        self.positions.insert(Oid(c.clone()), self.commits.len());
        self.commits.push(c);
    }

    fn index(&self, id: &str) -> Option<usize> {
        self.positions.get(id).copied()
    }

    fn append(&mut self, mut tail: Page) -> bool {
        if self.commits.len() != tail.offset
            || self.upstream != tail.upstream
            || self.next.as_ref() != tail.commits.first().map(|c| &c.id)
            || tail.commits.is_empty()
            || tail
                .commits
                .iter()
                .any(|entry| self.positions.contains_key(entry.id.as_str()))
            || !self.graph.append_batch(tail.graph)
        {
            return false;
        }
        self.positions.extend(
            tail.commits
                .iter()
                .enumerate()
                .map(|(i, c)| (Oid(c.clone()), i + tail.offset)),
        );
        self.commits.append(&mut tail.commits);
        self.next = tail.next;
        true
    }
}

pub(crate) struct Page {
    offset: usize,
    upstream: Option<revgrove_git::HistoryUpstream>,
    commits: Vec<Arc<Commit>>,
    graph: GraphBatch,
    next: Option<String>,
}

/// No reference to the visible graph crosses the thread boundary.
pub(crate) struct Load {
    query: HistoryQuery,
    count: usize,
    tail: Option<Box<Page>>,
}

impl Load {
    pub(crate) fn initial(query: HistoryQuery, count: usize) -> Self {
        Self {
            query,
            count,
            tail: None,
        }
    }

    fn continuation(history: &History) -> Self {
        Self {
            query: history.query.clone(),
            count: PAGE,
            tail: Some(Box::new(Page {
                offset: history.commits.len(),
                upstream: None,
                commits: Vec::new(),
                graph: history.graph.begin_batch(),
                next: None,
            })),
        }
    }

    pub(crate) fn read(
        self,
        repo: &Repository,
        cancel: &CancelToken,
        mut intern: impl FnMut(Commit) -> Arc<Commit>,
        mut preview: impl FnMut(History),
    ) -> revgrove_git::Result<Payload> {
        if let Some(mut tail) = self.tail {
            let page =
                repo.history_page(&self.query, tail.offset, self.count, cancel, |entry| {
                    if self.query.search.is_none() {
                        tail.graph
                            .push(&entry.id, &entry.parents, traversal(&self.query));
                    }
                    tail.commits.push(intern(entry));
                })?;
            tail.next = page.next;
            tail.upstream = page.upstream;
            return Ok(Payload::HistoryPage(tail));
        }
        let mut history = History {
            query: self.query.clone(),
            ..Default::default()
        };
        let page = repo.history_page(&self.query, 0, self.count, cancel, |entry| {
            history.push(intern(entry));
            if history.commits.len() == PREVIEW && !cancel.is_cancelled() {
                let mut first = History {
                    query: history.query.clone(),
                    ..Default::default()
                };
                for c in &history.commits {
                    first.push(c.clone());
                }
                preview(first);
            }
        })?;
        history.next = page.next;
        history.upstream = page.upstream;
        Ok(Payload::History(Arc::new(history), true))
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Columns {
    /// Zero selects automatic width. Manual widths use whole lanes.
    graph_lanes: usize,
    hide_graph: bool,
    hide_refs: bool,
    pub(crate) hide_tags: bool,
    pub(crate) compact_branches: bool,
    pub(crate) date_mode: u8,
    pub(crate) date_format: u8,
    pub(crate) clock12: bool,
    /// Zero preserves the original 134-pixel default in existing profiles.
    author_width: u16,
    hide_author: bool,
    show_author_icon: bool,
    /// Retain hide_date for existing profiles. It controls only author time.
    hide_date: bool,
    show_committer_date: bool,
    hide_sha: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Search {
    #[default]
    Quick,
    Message,
    Words,
    Author,
    Committer,
    Path,
    Changes,
    Lines,
    LineRegex,
    Id,
}

impl Search {
    fn label(self) -> &'static str {
        match self {
            Self::Quick => "已加载",
            Self::Message => "提交消息",
            Self::Words => "消息多词",
            Self::Author => "作者",
            Self::Committer => "提交者",
            Self::Path => "路径",
            Self::Changes => "变更内容",
            Self::Lines => "改动行",
            Self::LineRegex => "改动行正则",
            Self::Id => "全仓 ID",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Self::Quick => "只在已加载的提交、作者、正文及引用中搜索",
            Self::Message => "在提交标题或正文中查找连续文字，不区分大小写",
            Self::Words => "空格分隔的词全部出现在同一条提交消息中，顺序不限，最多 32 个",
            Self::Author => "按提交作者姓名或邮箱查找",
            Self::Committer => "按实际提交者姓名或邮箱查找",
            Self::Path => "仓库相对路径，支持文件和目录，不跟随重命名",
            Self::Changes => "查找使字面文本出现次数改变的提交，区分大小写",
            Self::Lines => {
                "查找添加或删除包含指定文字的行，即使出现次数不变。按字面匹配，区分大小写"
            }
            Self::LineRegex => {
                "Git -G 扩展正则，区分大小写。输入单行表达式后按 Enter 查询，例如 ^fix[0-9]+$"
            }
            Self::Id => "输入至少 7 位的唯一提交 ID，在整个仓库中定位，不受分支或首父筛选限制",
        }
    }

    fn backend(self, text: &str) -> Option<HistorySearch> {
        if text.is_empty() {
            return None;
        }
        match self {
            Self::Quick => None,
            Self::Message => Some(HistorySearch::Message(text.into())),
            Self::Words => Some(HistorySearch::MessageWords(text.into())),
            Self::Author => Some(HistorySearch::Author(text.into())),
            Self::Committer => Some(HistorySearch::Committer(text.into())),
            Self::Path => Some(HistorySearch::Path(text.into())),
            Self::Changes => Some(HistorySearch::Changes(text.into())),
            Self::Lines => Some(HistorySearch::ChangedLines(text.into())),
            Self::LineRegex => Some(HistorySearch::ChangedLinesRegex(text.into())),
            Self::Id => Some(HistorySearch::Id(text.trim().into())),
        }
    }
}

/// Only an explicit submit may start a new expression. A continuation
/// has a verified prefix that can survive cancellation.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum RegexState {
    #[default]
    Ready,
    Editing,
    Reading {
        more: bool,
    },
    Failed,
}

impl RegexState {
    fn waiting(self) -> bool {
        matches!(self, Self::Editing | Self::Failed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Emphasis {
    #[default]
    Off,
    Selected,
    First,
    Head,
    Both,
}

impl Emphasis {
    fn label(self) -> &'static str {
        match self {
            Self::Off => "高亮",
            Self::Selected => "所选祖先",
            Self::First => "所选首父",
            Self::Head => "当前分支",
            Self::Both => "分支与所选",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Search,
    Columns,
    Emphasis,
    Neighbours,
}

#[derive(Default)]
pub(super) struct Panel {
    pub request: Request,
    pub filter: Request,
    locator: Request,
    desired: HistoryQuery,
    scope: HistoryScope,
    tip_label: Option<String>,
    pins: relations::Pins,
    candidate_positions: relations::CandidatePositions,
    ancestor: Option<relations::AncestryView>,
    hints: hints::Suggestions,
    directory: Option<directory::Directory>,
    trail: navigation::Trail,
    picker: Option<reference_picker::Picker>,
    selection: Option<marks::Selection>,
    first_parent: bool,
    search: Search,
    regex: RegexState,
    quick: String,
    due: Option<Instant>,
    fetch: bool,
    opening: bool,
    // Row callbacks can outlive a refresh that reuses interned commits.
    graph_generation: u64,
    accepting_preload: bool,
    filtering: bool,
    emphasis: Emphasis,
    menu: Option<Menu>,
    first_column: usize,
    pan_remainder: Option<(HistoryFrame, pan::Remainder)>,
    page_focus: Option<HistoryFrame>,
    viewport_focus: Option<HistoryFrame>,
    commit_click: Option<double::Gesture>,
    lane_limit: usize,
    drag_left: f32,
    author_drag: Option<columns::AuthorDrag>,
    jump: Option<String>,
    width: f32,
    pub density: preferences::Density,
    pairing: appearance::Pairing,
}

impl Panel {
    fn set_first_column(&mut self, start: usize) {
        self.first_column = start;
        self.pan_remainder = None;
    }

    fn max_lanes(&self) -> usize {
        ((self.width * 0.57 - 10.) / PITCH).clamp(6., 64.) as usize
    }

    fn lane_capacity(&self) -> usize {
        if self.lane_limit == 0 {
            ((self.width * 0.28 - 10.) / PITCH).clamp(6., 24.) as usize
        } else {
            self.lane_limit.clamp(6, self.max_lanes())
        }
    }

    fn graph_width(&self, view: Viewport) -> Pixels {
        let n = if self.lane_limit == 0 {
            view.columns().len()
        } else {
            self.lane_capacity()
        };
        px((n as f32 * PITCH + 10.).max(38.))
    }

    pub fn reset_requests(&mut self) {
        self.locator.next();
        self.cancel_commit_click();
        self.page_focus = None;
        self.viewport_focus = None;
        self.author_drag = None;
        self.jump = None;
        self.hints = Default::default();
        self.pairing = Default::default();
        self.picker = None;
        self.selection = None;
        self.trail.cancel();
        self.request.next();
        self.filter.next();
        self.due = None;
        self.fetch = false;
        self.opening = true;
        self.accepting_preload = false;
        self.filtering = false;
    }

    pub fn cancel(&self) {
        self.locator.token.cancel();
        self.hints.cancel();
        self.request.token.cancel();
        self.filter.token.cancel();
    }

    fn query(&self, text: &str, topo: bool) -> HistoryQuery {
        HistoryQuery {
            order: if topo {
                HistoryOrder::Topo
            } else {
                HistoryOrder::Date
            },
            first_parent: self.first_parent,
            scope: self.scope.clone(),
            search: self.search.backend(text),
        }
    }
}

fn matches_quick(c: &Commit, needle: &str) -> bool {
    c.id.contains(needle)
        || [&c.subject, &c.author, &c.email, &c.body]
            .into_iter()
            .chain(&c.decorations)
            .any(|s| s.to_lowercase().contains(needle))
}

/// A fixed toolbar command follows live selection within the same tab visit.
/// History queries do not change the checkout load key. A refresh or a trip
/// through another tab invalidates a handler captured by the previous frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HistoryVisit(worker::Key, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryAction {
    FileTree,
    Locate,
    Relations,
}

impl Tab {
    pub(crate) fn history_visit(&self) -> HistoryVisit {
        HistoryVisit(self.key(Scope::Load), self.visited)
    }

    pub(crate) fn current_history_id(&self) -> Option<&str> {
        if let Some(DiffTarget::Range(_, right)) = &self.target
            && self.custom_compare.is_some()
        {
            // A pinned B can be outside the visible filter or the loaded page.
            return Some(right);
        }
        self.selected
            .and_then(|i| self.history.commits.get(i))
            .map(|row| row.id.as_str())
    }

    fn history_action_id(&self, visit: HistoryVisit, action: HistoryAction) -> Option<&str> {
        if self.history_visit() != visit
            || self.demo
            || self.loading
            || self.panel.filtering
            || self.panel.due.is_some()
            || self.panel.trail.restoring()
            || self.panel.jump.is_some()
        {
            return None;
        }
        if action != HistoryAction::FileTree
            && (self.show_local || self.panel.selection.is_some() || self.panel.menu.is_some())
        {
            return None;
        }
        if action == HistoryAction::Locate
            && self.panel.quick.is_empty()
            && self.history.query.search.is_none()
        {
            return None;
        }
        self.current_history_id().or_else(|| {
            if action == HistoryAction::FileTree && self.selected.is_none() {
                self.repo.as_ref()?.head.as_deref()
            } else {
                None
            }
        })
    }
}

impl Shell {
    pub(crate) fn active_history_visit(&self, visit: HistoryVisit) -> Option<&Tab> {
        if self.overview || !self.can_open() {
            return None;
        }
        self.tabs
            .get(self.active)
            .filter(|t| t.history_visit() == visit && !t.demo && t.repo.is_some())
    }

    pub(crate) fn run_history_action(
        &mut self,
        visit: HistoryVisit,
        action: HistoryAction,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_history_visit(visit) else {
            return;
        };
        let Some(oid) = tab.history_action_id(visit, action).map(str::to_owned) else {
            self.notice = "提交选择已变化或正在加载，请等待定位后再试".into();
            cx.notify();
            return;
        };
        match action {
            HistoryAction::FileTree => self.open_revision(oid, w, cx),
            HistoryAction::Relations => self.open_relations(oid, w, cx),
            HistoryAction::Locate => {
                self.jump(&oid, w, cx);
                self.tabs[self.active].report_history("locate");
            }
        }
    }
}

impl Tab {
    /// Explicit comparisons from the commit menu, references, worktrees,
    /// parent rows and the relationship inspector all bind to the same IDs.
    /// Swapping or changing the base adjusts this visit in place.
    pub(crate) fn begin_snapshot(
        &mut self,
        left: String,
        right: String,
        title: String,
        jobs: &Jobs,
    ) -> bool {
        if self.repo.is_none() {
            return false;
        }
        if self.custom_compare.is_none() {
            self.remember_position();
        }
        self.history_only = false;
        self.bind_snapshot_rows(&left, &right);
        self.show_snapshot(DiffTarget::Range(left, right), title, jobs)
    }

    // All snapshot callers invalidate the old file list and patch together,
    // including history navigation back to an explicitly selected base.
    fn show_snapshot(&mut self, target: DiffTarget, title: String, jobs: &Jobs) -> bool {
        let Some(repo) = self.repo.clone() else {
            return false;
        };
        self.requests[1].next();
        self.requests[2].next();
        self.panel.ancestor = None;
        self.show_local = false;
        self.detail_open = false;
        self.metadata.clear();
        self.target = Some(target.clone());
        self.custom_compare = Some(title);
        self.files.clear();
        self.change_list.reset(&self.files);
        self.clear_patch();
        jobs.files(
            self.key(Scope::Detail),
            self.requests[1].token.clone(),
            repo,
            target,
        );
        true
    }

    pub(crate) fn selected_history_scope(&self) -> HistoryScope {
        self.panel.scope.clone()
    }

    pub fn history_input(&mut self, text: &str, topo: bool, jobs: &Jobs, debounce: bool) {
        if !text.is_empty() {
            self.panel.jump = None;
        }
        let query = if self.demo {
            HistoryQuery::default()
        } else {
            self.panel.query(text, topo)
        };
        let quick = if query.search.is_none() {
            text.to_lowercase()
        } else {
            String::new()
        };
        if self
            .panel
            .directory
            .as_ref()
            .is_some_and(|d| !d.matches(&query))
        {
            self.panel.directory = None;
        }
        if self.panel.desired == query && self.panel.quick == quick {
            return;
        }
        self.panel.trail.cancel();
        self.panel.locator.next();
        self.panel.hints.clear();
        self.panel.picker = None;
        if self.panel.selection.take().is_some() {
            self.highlight_selection();
        }
        if self.panel.desired != query {
            self.panel.regex = if !matches!(query.search, Some(HistorySearch::ChangedLinesRegex(_)))
            {
                RegexState::Ready
            } else if self.panel.desired.search != query.search {
                RegexState::Editing
            } else {
                self.panel.regex
            };
            self.panel.request.next();
            self.panel.accepting_preload = false;
            self.panel.fetch = true;
            self.panel.desired = query;
            self.loading = true;
            self.limit = PAGE;
        }
        self.panel.quick = quick;
        if self.panel.regex.waiting() {
            self.hold_expression(jobs);
            return;
        }
        self.panel.filter.next();
        self.panel.filtering = false;
        self.panel.due = Some(Instant::now() + Duration::from_millis(180));
        if !debounce || text.is_empty() {
            self.run_history_input(jobs);
        }
    }

    pub fn history_due(&mut self, jobs: &Jobs) -> bool {
        if self.panel.due.is_none_or(|time| Instant::now() < time) {
            return false;
        }
        self.run_history_input(jobs);
        true
    }

    fn run_history_input(&mut self, jobs: &Jobs) {
        self.panel.due = None;
        if self.panel.opening {
            return;
        }
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        if self.panel.fetch {
            self.start_load(jobs, false);
        } else if self.history.query == self.panel.desired {
            self.filter_loaded(0, jobs);
        }
    }

    pub fn history_opened(&mut self, jobs: &Jobs, early: bool, topo: bool) {
        self.panel.opening = false;
        self.panel.due = None;
        self.panel.fetch = false;
        self.panel.accepting_preload = early && self.panel.desired == default_query(topo);
        if self.panel.regex.waiting() {
            // No history payload will arrive to consume a parked comparison.
            // A warm refresh also cancelled the previous file / patch reads.
            let saved = self.saved.take();
            let resume = match saved {
                Some(view) => view.comparison,
                None => self.parked_comparison(),
            };
            self.hold_expression(jobs);
            if !self.show_local
                && let Some(comparison) = resume
            {
                self.queue_comparison(comparison);
                self.finish_recall(jobs);
            }
        } else if !self.panel.accepting_preload {
            self.start_load(jobs, false);
        }
    }

    fn start_load(&mut self, jobs: &Jobs, more: bool) {
        if self.panel.regex.waiting() {
            self.loading = false;
            return;
        }
        let Some(repo) = self.repo.clone() else {
            return;
        };
        let load = if more {
            if self.loading
                || self.panel.filtering
                || self.history.next.is_none()
                || self.panel.desired != self.history.query
            {
                return;
            }
            Load::continuation(&self.history)
        } else {
            Load::initial(self.panel.desired.clone(), self.limit)
        };
        if matches!(
            self.panel.desired.search,
            Some(HistorySearch::ChangedLinesRegex(_))
        ) {
            self.panel.regex = RegexState::Reading { more };
        }
        self.panel.request.next();
        self.panel.accepting_preload = false;
        self.panel.fetch = false;
        self.loading = true;
        self.problem.clear();
        jobs.load_history(
            self.key(Scope::History),
            self.panel.request.token.clone(),
            repo,
            load,
        );
    }

    pub fn install_history(
        &mut self,
        history: Arc<History>,
        done: bool,
        preloaded: bool,
        jobs: &Jobs,
    ) -> bool {
        if self.panel.regex.waiting()
            || preloaded && !self.demo && !self.panel.accepting_preload
            || history.query != self.panel.desired
            || (!done
                && (self.panel.jump.is_some()
                    || self.panel.trail.restoring()
                    || self.custom_compare.is_some()
                    || !self.history.commits.is_empty()
                    || self.saved.is_some()))
        {
            return false;
        }
        // When leaving a sparse search, first try a single ordinary page
        // in the original scope. Never render an unrelated top row while
        // the explicit fallback to an out-of-page commit is in flight.
        if done
            && history.query.search.is_none()
            && let Some(id) = self.panel.jump.as_deref()
            && history.index(id).is_none()
            && !matches!(&history.query.scope,HistoryScope::Tip(tip) if tip==id)
        {
            self.panel.scope = HistoryScope::Tip(id.to_owned());
            self.panel.tip_label = Some(format!("从 {} 开始", short(id)));
            self.panel.desired.scope = self.panel.scope.clone();
            self.limit = PAGE;
            jobs.retire_checkout(self.repo.as_ref().map(|r| r.common_dir.clone()), history);
            self.start_load(jobs, false);
            return false;
        }
        self.panel.opening = false;
        self.loading = !done;
        if done {
            self.panel.regex = RegexState::Ready;
        }
        self.panel.selection = None;
        let saved = self.saved.take();
        let selected = self
            .selected
            .and_then(|n| self.history.commits.get(n))
            .map(|c| c.id.clone())
            .or_else(|| saved.as_ref()?.selected.clone());
        let base = self
            .base
            .and_then(|n| self.history.commits.get(n))
            .and_then(|c| history.index(&c.id))
            .or_else(|| history.index(saved.as_ref()?.base.as_ref()?));
        let keep = selected.as_deref().and_then(|id| history.index(id));
        let jump = self.panel.jump.as_deref().and_then(|id| history.index(id));
        let base = base.filter(|_| keep.is_some() && jump.is_none());
        let index = jump
            .or(keep)
            .or_else(|| {
                self.repo
                    .as_ref()?
                    .head
                    .as_deref()
                    .and_then(|id| history.index(id))
            })
            .unwrap_or(0);
        let path_changed = self.history.query != history.query
            && (matches!(self.history.query.search, Some(HistorySearch::Path(_)))
                || matches!(history.query.search, Some(HistorySearch::Path(_))));
        if done && !self.show_local && jump.is_none() && !self.panel.trail.restoring() {
            // A same-query refresh can also hide an endpoint (e.g. a moving
            // branch). Rebind only after the new rows and quick filter settle.
            let resume = match saved {
                Some(view) => view.comparison,
                None if self.history.query == history.query => self.parked_comparison(),
                None => None,
            };
            if let Some(comparison) = resume {
                self.queue_comparison(comparison);
            }
        }
        let retired = std::mem::replace(&mut self.history, history);
        self.panel.graph_generation = self.panel.graph_generation.wrapping_add(1);
        if !retired.commits.is_empty() {
            jobs.retire_checkout(self.repo.as_ref().map(|r| r.common_dir.clone()), retired);
        }
        if done && self.panel.trail.restoring() {
            self.preview = false;
            self.clear_history_selection();
            self.filter_loaded(0, jobs);
            if !self.panel.filtering {
                self.finish_recall(jobs);
            }
            return true;
        }
        if self.history.commits.is_empty() {
            self.clear_history_selection();
        } else if self.show_local
            || (jump.is_none()
                && !path_changed
                && keep == Some(index)
                && self.target.is_some()
                && self.base.is_some() == base.is_some()
                && (self.patch.is_some() || self.preview))
        {
            self.selected = Some(index);
            self.base = base;
            self.highlight_selection();
        } else {
            self.selected = base;
            self.choose(index, base.is_some(), jobs);
        }
        self.preview = !done;
        self.filter_loaded(0, jobs);
        if jump.is_some() {
            self.panel.jump = None;
            self.list_scroll
                .scroll_to_item(index, ScrollStrategy::Center);
        }
        self.report_history(if done { "complete" } else { "preview" });
        true
    }

    pub fn append_history(&mut self, page: Page, jobs: &Jobs) -> bool {
        self.panel.regex = RegexState::Ready;
        self.loading = false;
        let start = self.history.commits.len();
        if let Some(history) = Arc::get_mut(&mut self.history)
            && history.append(page)
        {
            self.limit = self.history.commits.len().max(PAGE);
            self.filter_loaded(start, jobs);
            let viewport = self.panel.first_column;
            self.highlight_selection();
            self.panel.set_first_column(viewport);
            self.report_history("appended");
            true
        } else {
            // A ref or HEAD changed while the next page was being read.
            // Keep the old drawing intact until re-opening has succeeded.
            self.refresh(jobs);
            false
        }
    }

    fn filter_loaded(&mut self, start: usize, jobs: &Jobs) {
        // A query can change during a page read. Re-run it on the prefix too
        // if its previous result was still queued or being computed.
        let start = if self.panel.filtering || self.panel.due.is_some() {
            0
        } else {
            start
        };
        self.panel.due = None;
        self.panel.filter.next();
        self.panel.filtering = false;
        if start == 0 {
            self.visible.clear();
        }
        if self.panel.quick.is_empty() {
            self.visible.extend(start..self.history.commits.len());
            if self.show_local || self.panel.trail.restoring() || self.sync_snapshot_rows() {
                return;
            }
            if self.selected.is_none() && !self.visible.is_empty() {
                let head = self
                    .repo
                    .as_ref()
                    .and_then(|r| r.head.as_deref())
                    .and_then(|id| self.history.index(id))
                    .unwrap_or(0);
                self.choose(head, false, jobs);
            }
            return;
        }
        // A cloned commit pointer list lets the UI append pages while a
        // cancelled filter is unwinding, without copying graph geometry.
        let records = self.history.commits[start..].to_vec();
        let needle = self.panel.quick.clone();
        self.panel.filtering = true;
        jobs.run(
            self.key(Scope::HistoryFilter),
            self.panel.filter.token.clone(),
            move |cancel| {
                let mut matches = Vec::new();
                for (index, c) in records.iter().enumerate() {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if matches_quick(c, &needle) {
                        matches.push(start + index);
                    }
                }
                Ok(Payload::HistoryMatches(matches))
            },
        );
    }

    pub fn accept_matches(&mut self, matches: Vec<usize>, jobs: &Jobs) {
        self.panel.filtering = false;
        self.visible.extend(matches);
        if self.panel.trail.restoring() {
            self.finish_recall(jobs);
            return;
        }
        if !self.show_local && !self.sync_snapshot_rows() {
            let visible = |index: &usize| self.visible.binary_search(index).is_ok();
            let keep = self.selected.filter(visible);
            if keep.is_none() || self.base.is_some_and(|b| !visible(&b)) {
                if let Some(index) = keep.or_else(|| self.visible.first().copied()) {
                    self.choose(index, false, jobs);
                } else {
                    self.clear_history_selection();
                }
            }
        }
        self.report_history("filtered");
    }

    fn clear_history_selection(&mut self) {
        self.selected = None;
        self.base = None;
        self.high = None;
        self.custom_compare = None;
        self.panel.ancestor = None;
        if !self.show_local && !self.demo {
            self.requests[1].next();
            self.requests[2].next();
            self.target = None;
            self.files.clear();
            self.change_list.reset(&self.files);
            self.clear_patch();
        }
    }

    fn clear_query_results(&mut self, jobs: &Jobs) {
        self.panel.filter.next();
        self.panel.filtering = false;
        self.panel.selection = None;
        self.panel.hints.clear();
        self.panel.graph_generation = self.panel.graph_generation.wrapping_add(1);
        self.preview = false;
        self.visible.clear();
        let empty = Arc::new(History {
            query: self.panel.desired.clone(),
            ..Default::default()
        });
        let old = std::mem::replace(&mut self.history, empty);
        if !old.commits.is_empty() {
            jobs.retire_checkout(self.repo.as_ref().map(|r| r.common_dir.clone()), old);
        }
        self.clear_history_selection();
        self.metadata.clear();
        self.detail_open = false;
        self.inspect_target = None;
    }

    fn hold_expression(&mut self, jobs: &Jobs) {
        // An edit during a cold open invalidates any older pending view.
        self.saved = None;
        self.panel.fetch = false;
        self.panel.due = None;
        self.panel.accepting_preload = false;
        self.loading = self.panel.opening;
        if self.panel.regex == RegexState::Editing {
            self.problem.clear();
        }
        self.clear_query_results(jobs);
    }

    fn expression_action(&mut self, jobs: &Jobs) {
        let Some(HistorySearch::ChangedLinesRegex(pattern)) = &self.panel.desired.search else {
            return;
        };
        match self.panel.regex {
            RegexState::Editing | RegexState::Failed => {
                if let Err(error) = HistorySearch::validate_changed_lines_regex(pattern) {
                    self.problem = error.to_string();
                    self.panel.regex = RegexState::Failed;
                    self.report_history("query-failed");
                    return;
                }
                if self.panel.opening || self.repo.is_none() {
                    return;
                }
                self.panel.regex = RegexState::Ready;
                self.start_load(jobs, false);
            }
            RegexState::Reading { more } => {
                self.panel.request.next();
                self.panel.trail.cancel();
                self.loading = false;
                if more {
                    self.panel.regex = RegexState::Ready;
                } else {
                    self.panel.regex = RegexState::Editing;
                    self.hold_expression(jobs);
                }
                self.report_history("query-cancelled");
            }
            RegexState::Ready => {}
        }
    }

    pub fn history_error(&mut self, scope: Scope, jobs: &Jobs) {
        // A failure for a different walk must not leave the previous
        // selection actionable under the new query. Keep the validated
        // prefix on an ordinary continuation error.
        if scope == Scope::History
            && (self.history.query != self.panel.desired
                || matches!(self.panel.regex, RegexState::Reading { more: false })
                || self.preview
                || self.panel.desired.scope == HistoryScope::CurrentWithUpstream)
        {
            if matches!(self.panel.regex, RegexState::Reading { .. }) {
                self.panel.regex = RegexState::Failed;
            }
            self.clear_query_results(jobs);
            self.report_history("query-failed");
        } else if scope == Scope::History
            && matches!(self.panel.regex, RegexState::Reading { more: true })
        {
            self.panel.regex = RegexState::Ready;
        }
        if matches!(scope, Scope::History | Scope::HistoryFilter | Scope::Load) {
            self.panel.trail.cancel();
            self.panel.jump = None;
        }
        match scope {
            Scope::History | Scope::Load => {
                self.panel.opening = false;
                self.loading = false;
            }
            Scope::HistoryFilter => self.panel.filtering = false,
            _ => {}
        }
    }

    pub fn fit_history(&mut self, width: f32, columns: Columns) {
        self.panel
            .pairing
            .update(&self.refs, columns.compact_branches && !columns.hide_refs);
        if columns.hide_graph {
            self.panel.pan_remainder = None;
        }
        if self.panel.width == width && self.panel.lane_limit == columns.graph_lanes {
            return;
        }
        let previously = self.viewport().columns();
        self.panel.width = width;
        self.panel.lane_limit = columns.graph_lanes;
        let mut view = self.viewport();
        if let Some(node) = self.selected.and_then(|i| self.history.graph.row(i))
            && previously.contains(&node.column)
        {
            view = view.reveal(node.column);
        }
        self.panel.set_first_column(view.columns().start);
    }

    fn viewport(&self) -> Viewport {
        self.history
            .graph
            .viewport(self.panel.first_column, self.panel.lane_capacity())
    }

    // A quick filter may still be sparse for a frame while being cleared.
    // Only pan a graph whose rows are the rows we will actually paint.
    fn displayed_graph(&self, hidden: bool) -> Option<Viewport> {
        (!hidden
            && self.panel.quick.is_empty()
            && self.history.query.search.is_none()
            && self.visible.len() == self.history.graph.len())
        .then(|| self.viewport())
    }

    // Passive acceptance probe. No search text, author or file paths are logged.
    fn report_history(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_HISTORY_TRACE") else {
            return;
        };
        let h = &self.history;
        let tip = match &h.query.scope {
            HistoryScope::Tip(id) => Some(id),
            _ => None,
        };
        let compared = match &self.target {
            Some(DiffTarget::Range(a, b)) => Some([a, b]),
            _ => None,
        };
        let oid = |i: usize| h.commits.get(i).map(|c| c.id.as_str());
        let marked = self.panel.selection.as_ref();
        let report = serde_json::json!({
            "event": event, "rows": h.commits.len(), "visible": self.visible.len(),
            "graph": h.graph.len(), "width": h.graph.width(), "pending": h.graph.pending().len(),
            "column": self.viewport().columns().start,
            "columns": self.viewport().columns().len(), "manual_lanes": self.panel.lane_limit,
            "first": self.visible.first().copied().and_then(oid),
            "last": self.visible.last().copied().and_then(oid), "next": h.next,
            "selected": self.selected.and_then(oid), "base": self.base.and_then(oid),
            "compared": compared, "tip": tip,
            "ancestor_mode": self.ancestor_comparison(),
            "tracked": h.upstream.as_ref().map(|u|[&u.head,&u.id]),
            "detail_files": self.files.len(),
            "directory_all": self.panel.directory.as_ref().map(|d|d.all),
            "travel":self.panel.trail.counts(),
            "marked": marked.map(|m| m.rows.len()),
            "marked_cursor": marked.and_then(|m| m.cursor).and_then(oid),
            // Allow exact ID checks on small fixtures without dumping a large selection.
            "marked_ids": marked.filter(|m| m.rows.len() <= 128)
                .map(|m| m.rows.iter().copied().map(oid).collect::<Vec<_>>()),
            "reference_filter": match &h.query.scope {HistoryScope::References{exclude,names}=>Some((*exclude,names.len())),_=>None},
            "highlighted": self.high.as_ref().map(|mask| (0..h.graph.len()).filter(|&i| mask.node(i)).count()),
            "first_parent": h.query.first_parent, "current": h.query.scope == HistoryScope::Current,
            "topo": h.query.order == HistoryOrder::Topo,
        });
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{report}");
        }
    }

    pub fn highlight_selection(&mut self) {
        let graph = &self.history.graph;
        if let Some(selected) = self.selected.and_then(|i| graph.row(i)) {
            self.panel
                .set_first_column(self.viewport().reveal(selected.column).columns().start);
        }
        self.high = None;
        if self.panel.emphasis == Emphasis::Off || graph.is_empty() {
            return;
        }
        let mut seeds = Vec::with_capacity(3);
        if self.panel.emphasis != Emphasis::Head {
            if let Some(marked) = &self.panel.selection {
                seeds.extend(marked.rows.iter().copied());
            } else {
                seeds.extend(self.selected);
                seeds.extend(self.base);
            }
        }
        if matches!(self.panel.emphasis, Emphasis::Head | Emphasis::Both)
            && let Some(id) = self.repo.as_ref().and_then(|r| r.head.as_deref())
            && let Some(head) = self.history.index(id)
        {
            seeds.push(head);
        }
        if !seeds.is_empty() {
            let ancestry = if self.panel.emphasis == Emphasis::First {
                Ancestry::FirstParent
            } else {
                Ancestry::All
            };
            self.high = Some(graph.highlight(&seeds, ancestry));
        }
    }
}

pub(crate) fn default_query(topo: bool) -> HistoryQuery {
    HistoryQuery {
        order: if topo {
            HistoryOrder::Topo
        } else {
            HistoryOrder::Date
        },
        ..Default::default()
    }
}

const SHA_WIDTH: f32 = 70.;

fn field(width: f32) -> Div {
    cut().w(px(width)).flex_shrink_0()
}

fn commit_row(
    t: &Tab,
    i: usize,
    p: Colors,
    columns: Columns,
    drawing: Option<(Viewport, Frame)>,
    allow_hints: bool,
    cx: &Context<Shell>,
) -> Stateful<Div> {
    let commit = &t.history.commits[i];
    let current = t.row_selected(i);
    let mut item = probe::instrument(row().id(("commit", i)), &("commit", i).into())
        .h(px(t.panel.density.height()))
        .w_full()
        .px_2()
        .gap_2()
        .cursor_pointer()
        .bg(rgb(if current { p.sel } else { p.bg }))
        .hover(move |s| s.bg(rgb(if current { p.sel } else { p.hover })));
    let graph = if let Some((view, frame)) = drawing {
        let (cell, target) = lane_view::graph(t, i, view, frame, p, allow_hints, cx);
        item = item.child(cell);
        Some(target)
    } else {
        None
    };
    let target = double::Row::new(t, i, graph);
    let mut summary = row().flex_1().min_w_0().overflow_hidden().gap_1();
    if let Some(label) = t.panel.pins.label(&commit.id) {
        summary = summary.child(badge(p, label).flex_shrink_0());
    }
    if !columns.hide_refs && !commit.decorations.is_empty() {
        let refs = &commit.decorations;
        let oid = commit.id.clone();
        let labels_target = target.clone();
        let id: ElementId = ("graph-label", i).into();
        let mut details = refs.iter().take(10).cloned().collect::<Vec<_>>().join("\n");
        if refs.len() > 10 {
            details.push_str(&format!("\n另有 {} 个引用", refs.len() - 10));
        }
        details.push_str("\n点击查看父子关系、分支与标签");
        let mut labels = probe::instrument(row().id(id.clone()), &id)
            .gap_1()
            .max_w(relative(0.55))
            .min_w_0()
            .overflow_hidden()
            .when(allow_hints, |d| d.tooltip(tip(details, p)))
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                if e.modifiers().shift || e.modifiers().control || e.is_right_click() {
                    return;
                }
                if labels_target.active(s) && s.tabs[s.active].panel.selection.is_none() {
                    s.open_relations(oid.clone(), w, cx);
                    cx.stop_propagation();
                }
            }));
        let max = if t.panel.width < 780. { 1 } else { 2 };
        let displayed = t.panel.pairing.badges(&commit.id, refs, columns, max);
        let has_labels = !displayed.is_empty();
        for entry in displayed {
            let (label, remotes) = match entry {
                appearance::Badge::More(n) => {
                    labels = labels.child(badge(p, format!("+{n}")).flex_shrink_0());
                    continue;
                }
                appearance::Badge::Name(name, remote) => (name, remote),
            };
            let (mut name, ink) = if let Some(tag) = label.strip_prefix("tag: ") {
                (format!("标签 {tag}"), p.text)
            } else if let Some(head) = label.strip_prefix("HEAD -> ") {
                (format!("● {head}"), p.green)
            } else {
                (label.to_owned(), p.accent)
            };
            if let Some(first) = remotes.first() {
                name.push_str("  ⇄ ");
                name.push_str(first);
                if remotes.len() > 1 {
                    name.push_str(&format!(" +{}", remotes.len() - 1));
                }
            }
            labels = labels.child(
                badge(p, name)
                    .text_color(rgb(ink))
                    .when(ink == p.green, |d| d.bg(rgb(p.add)))
                    .max_w(px(160.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap(),
            );
        }
        if has_labels {
            summary = summary.child(labels);
        }
    }
    let subject: ElementId = ("history-subject", i).into();
    let bounds = target.clone();
    item = item.child(
        summary
            .child(
                cut()
                    .id(subject.clone())
                    .when(!t.topology_pending, |d| probe::instrument(d, &subject))
                    .flex_1()
                    .child(commit.subject.clone()),
            )
            .on_children_prepainted(move |children, w, _| {
                // The subject is last, after pins and reference badges.
                if let Some(region) = children.last() {
                    bounds
                        .subject
                        .set(region.intersect(&w.content_mask().bounds));
                }
            }),
    );
    if !columns.hide_author {
        item = item.child(columns::author_cell(commit, i, columns, allow_hints, p));
    }
    for role in columns.times() {
        item = item.child(role.cell(commit, i, columns, allow_hints, p));
    }
    if !columns.hide_sha {
        item = item.child(
            field(SHA_WIDTH)
                .font_family("Consolas")
                .text_color(rgb(p.accent))
                .child(short(&commit.id).to_owned()),
        );
    }
    target.bind(item, cx)
}

impl Tab {
    pub(crate) fn focus_history_pages(&mut self) {
        self.panel.page_focus = Some(self.history_frame());
    }

    fn owns_history_list(&self) -> bool {
        self.panel
            .page_focus
            .is_some_and(|f| self.accepts_history_frame(f))
            && self.panel.menu.is_none()
            && self.panel.jump.is_none()
            && self.inspecting.is_none()
            && self.paged.is_none()
    }

    fn can_page_history(&self) -> bool {
        self.panel.selection.is_none() && self.owns_history_list()
    }

    fn history_page_view(&self) -> page::PageView {
        let list = self.list_scroll.0.borrow();
        page::PageView {
            height: list.base_handle.bounds().size.height.into(),
            pitch: self.panel.density.height(),
            offset_y: list.base_handle.offset().y.into(),
        }
    }
}

fn history_motion_key(event: &KeyDownEvent) -> bool {
    let k = &event.keystroke;
    let m = k.modifiers;
    !m.control
        && !m.alt
        && !m.platform
        && !m.function
        && !event.prefer_character_input
        && k.key_char.is_none()
}

impl Shell {
    fn history_motion_ready(&self, cx: &Context<Self>) -> bool {
        !self.overview
            && !self.nav.zen
            && self.can_open()
            && !self.search.read(cx).is_composing()
            && self.drag == 0
            && self.scroll_drag.is_none()
            && !cx.has_active_drag()
    }

    // The commit list and the Diff body share the shell's focus handle.
    // A valid selection in this exact list is also required at each call site.
    fn accepts_history_motion(&self, event: &KeyDownEvent, w: &Window, cx: &Context<Self>) -> bool {
        history_motion_key(event) && self.focus.is_focused(w) && self.history_motion_ready(cx)
    }

    // Plain PageUp/PageDown only visit commits outside multi-selection.
    pub(crate) fn page_history(
        &mut self,
        event: &KeyDownEvent,
        w: &Window,
        cx: &mut Context<Self>,
    ) {
        let k = &event.keystroke;
        if k.modifiers.shift || !self.accepts_history_motion(event, w, cx) {
            return;
        }
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if !t.can_page_history() {
            return;
        }
        let movement = t
            .history_page_view()
            .movement(&t.visible, t.selected, k.key == "pagedown");
        if let Some(next) = movement {
            t.visit_commit(t.visible[next.row], false, &self.jobs);
            t.focus_history_pages();
            t.list_scroll.scroll_to_item_strict_with_offset(
                next.row,
                ScrollStrategy::Top,
                next.slot,
            );
            cx.notify();
        }
    }

    /// Each live tab owns its input, composition history and backend query.
    /// Bind by stable ID, so a delayed notification cannot filter a new tab.
    pub fn bind_history_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let field = if let Some(field) = &t.history_search {
            field.clone()
        } else {
            let id = t.id;
            let field = TextInput::prefilled("搜索历史", &t.query, 1, cx);
            cx.subscribe(
                &field,
                move |s, input, _: &crate::input::RejectedLine, cx| {
                    if s.search == input
                        && s.tabs.get(s.active).is_some_and(|tab| {
                            tab.id == id && tab.panel.search == Search::LineRegex
                        })
                    {
                        s.notice = "已拒绝多行或包含 NUL 的输入，正则表达式保持不变。".into();
                        cx.notify();
                    }
                },
            )
            .detach();
            cx.observe(&field, move |s, input, cx| {
                if input.read(cx).is_composing() {
                    return;
                }
                let Some((index, t)) = s.tabs.iter_mut().enumerate().find(|(_, t)| t.id == id)
                else {
                    return;
                };
                let text = input.read(cx).content.as_ref();
                if text != t.query {
                    t.panel.picker = None;
                    if !text.is_empty()
                        && (t.query.is_empty()
                            || (t.panel.search == Search::LineRegex
                                && (t.panel.regex == RegexState::Ready
                                    || t.custom_compare.is_some())))
                    {
                        t.remember_position();
                    }
                    t.query = text.to_owned();
                    if s.active == index {
                        t.history_input(text, s.settings.topo, &s.jobs, true);
                        s.request_history_hints(cx);
                        cx.notify()
                    }
                }
            })
            .detach();
            t.history_search = Some(field.clone());
            field
        };
        // Rebind this option with the tab's own mode, including on Back
        // and Forward. Never mark a shared command or Diff field strict.
        TextInput::set_strict_line(&field, t.panel.search == Search::LineRegex, cx);
        if field != self.search {
            if self.search.focus_handle(cx).is_focused(w) {
                self.focus.focus(w, cx)
            }
            self.search = field;
        }
    }

    pub fn enter_history(&mut self) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if !t.show_local {
            return;
        }
        t.show_local = false;
        if let Some(index) = t
            .selected
            .filter(|i| t.visible.binary_search(i).is_ok())
            .or_else(|| t.visible.first().copied())
        {
            t.choose(index, false, &self.jobs);
        } else {
            t.clear_history_selection();
        }
    }

    pub fn focus_history(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.overview = false;
        self.enter_history();
        self.search.focus_handle(cx).focus(w, cx);
    }

    pub fn close_history_menu(&mut self) -> bool {
        self.tabs
            .get_mut(self.active)
            .is_some_and(|t| t.panel.menu.take().is_some() || t.panel.picker.take().is_some())
    }

    pub fn submit_history(&mut self) -> bool {
        if let Some(t) = self.tabs.get_mut(self.active) {
            if t.panel.search == Search::LineRegex {
                if t.panel.regex == RegexState::Editing {
                    t.expression_action(&self.jobs);
                    return true;
                }
                // Held Enter cannot re-run an invalid query or select a
                // stale row. The retry button is an explicit new request.
                if t.panel.regex == RegexState::Failed || t.query.is_empty() {
                    return true;
                }
            }
            if t.panel.due.is_some() {
                t.run_history_input(&self.jobs);
                return true;
            }
            return t.panel.filtering || t.loading;
        }
        false
    }

    pub fn jump(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        let t = &mut self.tabs[self.active];
        t.panel.picker = None;
        t.remember_position();
        // A Shift comparison can still show B's metadata. Jumping out of
        // the range should open the selected commit's files and patch.
        if t.detail_open && matches!(t.target, Some(DiffTarget::Range(..))) {
            t.detail_open = false;
            t.metadata.clear();
        }
        t.panel.selection = None;
        t.panel.jump = None;
        self.search.update(cx, |s, cx| s.reset(w, cx));
        t.query.clear();
        t.panel.menu = None;
        if let Some(i) = t.history.index(id)
            && t.history.query.search.is_none()
        {
            t.history_input("", self.settings.topo, &self.jobs, false);
            t.choose(i, false, &self.jobs);
            t.list_scroll.scroll_to_item(i, ScrollStrategy::Center);
        } else {
            t.show_local = false;
            if t.history.query.search.is_none() {
                // The visible graph already proved the target is outside
                // its loaded prefix. No reason to read that prefix again.
                t.panel.scope = HistoryScope::Tip(id.to_owned());
                t.panel.tip_label = Some(format!("从 {} 开始", short(id)));
            } else if t.panel.search == Search::Path {
                t.panel.tip_label = None;
            }
            t.panel.jump = Some(id.to_owned());
            t.history_input("", self.settings.topo, &self.jobs, false);
            if !t.loading {
                t.start_load(&self.jobs, false);
            }
        }
        t.report_history("jump");
        self.focus.focus(w, cx);
        cx.notify()
    }

    fn history_menu(&mut self, menu: Menu) {
        self.enter_history();
        let tab = &mut self.tabs[self.active];
        tab.panel.picker = None;
        if tab.panel.selection.take().is_some() {
            tab.highlight_selection();
        }
        tab.panel.menu = (tab.panel.menu != Some(menu)).then_some(menu);
    }

    fn refresh_history_options(&mut self) {
        self.enter_history();
        let tab = &mut self.tabs[self.active];
        tab.panel.menu = None;
        tab.panel.jump = None;
        tab.panel.picker = None;
        tab.history_input(&tab.query.clone(), self.settings.topo, &self.jobs, false);
    }

    pub fn history_toolbar(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let panel = &t.panel;
        let small =
            self.nav.width < 1080. || (!self.actions.readonly && !t.demo && self.nav.width < 1320.);
        let global_id = panel.search == Search::Id && !t.query.is_empty();
        let scope = match &panel.scope {
            HistoryScope::All => (if small { "全部" } else { "全部分支" }).to_owned(),
            HistoryScope::Current => (if small { "当前" } else { "当前分支" }).to_owned(),
            HistoryScope::CurrentWithUpstream => "当前＋上游".to_owned(),
            HistoryScope::References { exclude, names } => {
                format!("{} {}", if *exclude { "排除" } else { "包含" }, names.len())
            }
            HistoryScope::Tip(id) => t
                .panel
                .tip_label
                .clone()
                .unwrap_or_else(|| format!("引用 {}", short(id))),
        };
        row()
            .flex_1()
            .min_w_0()
            .gap_1()
            .when(!t.demo, |d| d.child(self.travel_controls(t, p, cx)))
            .when(global_id, |d| d.child(badge(p, "全仓定位")))
            .when(!t.demo && !global_id, |d| {
                d.child(
                    btn("history-scope", p, panel.scope != HistoryScope::All)
                        .when(small, |b| b.px_1())
                        .child(
                            cut()
                                .max_w(px(if self.nav.width < 1000. {
                                    56.
                                } else if small {
                                    84.
                                } else {
                                    147.
                                }))
                                .child(scope.clone()),
                        )
                        .tooltip(tip(
                            match &panel.scope {
                                HistoryScope::Tip(id) => {
                                    format!("{scope}  ·  {}\n点击恢复全部分支", short(id))
                                }
                                HistoryScope::References { .. } => {
                                    "点击恢复全部分支，点漏斗编辑筛选".to_owned()
                                }
                                HistoryScope::CurrentWithUpstream => {
                                    t.history.upstream.as_ref().map_or_else(
                                        || {
                                            "查看当前分支和已配置的本地上游。点击恢复全部分支"
                                                .into()
                                        },
                                        |u| {
                                            format!(
                                                "HEAD {}\n{} {}\n仅读本地引用，点击恢复全部分支",
                                                u.head, u.name, u.id
                                            )
                                        },
                                    )
                                }
                                _ => "切换当前分支或全部分支".to_owned(),
                            },
                            p,
                        ))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.tabs[s.active].remember_position();
                            let scope = &mut s.tabs[s.active].panel.scope;
                            *scope = if *scope == HistoryScope::All {
                                HistoryScope::Current
                            } else {
                                HistoryScope::All
                            };
                            s.refresh_history_options();
                            cx.notify();
                        })),
                )
                .child(
                    btn(
                        "history-ref-picker",
                        p,
                        panel.picker.is_some()
                            || matches!(panel.scope, HistoryScope::References { .. }),
                    )
                    .px_1()
                    .child(crate::glyph::draw(crate::glyph::Glyph::Filter, 15.))
                    .aria_label("筛选分支与标签")
                    .tooltip(tip(
                        "选择当前分支与上游，或指定多个本地分支、远程跟踪分支和标签",
                        p,
                    ))
                    .on_click(cx.listener(|s, _, w, cx| s.toggle_history_refs(w, cx))),
                )
                .child(
                    btn("first-parent", p, panel.first_parent)
                        .when(small, |b| b.px_1())
                        .child(if small { "首父" } else { "仅首父" })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.tabs[s.active].remember_position();
                            let panel = &mut s.tabs[s.active].panel;
                            panel.first_parent = !panel.first_parent;
                            s.refresh_history_options();
                            cx.notify();
                        })),
                )
                .child(
                    btn("topo", p, self.settings.topo)
                        .when(small, |b| b.px_1())
                        .child(if self.settings.topo {
                            if small { "拓扑" } else { "拓扑顺序" }
                        } else {
                            if small { "日期" } else { "日期顺序" }
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.settings.topo = !s.settings.topo;
                            s.refresh_history_options();
                            s.save();
                            cx.notify();
                        })),
                )
            })
            .child(
                btn("highlight", p, panel.emphasis != Emphasis::Off)
                    .when(small, |b| b.px_1())
                    .child(if small {
                        "高亮"
                    } else {
                        panel.emphasis.label()
                    })
                    .child(crate::glyph::draw(crate::glyph::Glyph::Down, 12.))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.history_menu(Menu::Emphasis);
                        cx.notify();
                    })),
            )
            .child(
                btn("history-columns", p, panel.menu == Some(Menu::Columns))
                    .when(small, |b| b.px_1())
                    .child("列")
                    .child(crate::glyph::draw(crate::glyph::Glyph::Down, 12.))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.history_menu(Menu::Columns);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                row()
                    .w(px(340.))
                    .min_w(px(155.))
                    .gap_1()
                    .rounded_md()
                    .bg(rgb(p.bg))
                    .border_1()
                    .border_color(rgb(p.line))
                    .when(!t.demo, |d| {
                        d.child(
                            btn("history-search-mode", p, panel.menu == Some(Menu::Search))
                                .when(small, |b| b.px_1())
                                .child(if small && panel.search == Search::LineRegex {
                                    "行正则"
                                } else {
                                    panel.search.label()
                                })
                                .tooltip(tip(panel.search.help(), p))
                                .child(crate::glyph::draw(crate::glyph::Glyph::Down, 12.))
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.history_menu(Menu::Search);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!small, |d| d.child(icon("\u{e721}").text_color(rgb(p.dim))))
                    .child(
                        probe::instrument(div().id("history-search"), &"history-search".into())
                            .tooltip(tip(
                                if self.settings.choices.classic_keys {
                                    "搜索提交历史   Ctrl+Shift+F"
                                } else {
                                    "搜索提交历史   Ctrl+F"
                                },
                                p,
                            ))
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(self.search.clone()),
                    )
                    .when(!t.query.is_empty(), |d| {
                        d.child(
                            btn("history-clear", p, false)
                                .when(small, |b| b.px_1())
                                .aria_label("清空搜索")
                                .tooltip(tip("清空搜索", p))
                                .child(icon("\u{e711}"))
                                .on_click(cx.listener(|s, _, w, cx| {
                                    s.search.update(cx, |input, cx| input.reset(w, cx))
                                })),
                        )
                    }),
            )
    }

    fn option_row(&self, menu: Menu, p: Colors, cx: &Context<Self>) -> Div {
        let panel = &self.tabs[self.active].panel;
        // Let actual label widths determine the number of rows so both
        // time controls remain reachable in a narrow side-by-side graph.
        let mut options = if matches!(menu, Menu::Search | Menu::Columns | Menu::Neighbours) {
            row()
                .w_full()
                .min_h(px(28.))
                .flex_shrink_0()
                .flex_wrap()
                .px_2()
                .py(px(2.))
                .gap_1()
                .text_size(p.font(12.))
                .bg(rgb(p.panel))
                .border_b_1()
                .border_color(rgb(p.line))
        } else {
            bar(p).h(px(28.)).text_size(p.font(12.))
        };
        match menu {
            Menu::Neighbours => options = options.child(self.listed_neighbour_controls(p, cx)),
            Menu::Search => {
                for mode in [
                    Search::Quick,
                    Search::Message,
                    Search::Words,
                    Search::Author,
                    Search::Committer,
                    Search::Path,
                    Search::Changes,
                    Search::Lines,
                    Search::LineRegex,
                    Search::Id,
                ] {
                    options = options.child(
                        btn(mode.label(), p, mode == panel.search)
                            .px_1()
                            .h(px(23.))
                            .child(mode.label())
                            .tooltip(tip(mode.help(), p))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.tabs[s.active].panel.search = mode;
                                s.refresh_history_options();
                                s.focus_history(w, cx);
                                cx.notify();
                            })),
                    );
                }
            }
            Menu::Emphasis => {
                for mode in [
                    Emphasis::Off,
                    Emphasis::Selected,
                    Emphasis::First,
                    Emphasis::Head,
                    Emphasis::Both,
                ] {
                    let label = if mode == Emphasis::Off {
                        "关闭"
                    } else {
                        mode.label()
                    };
                    options = options.child(
                        btn(label, p, mode == panel.emphasis)
                            .h(px(23.))
                            .child(label)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let t = &mut s.tabs[s.active];
                                t.panel.emphasis = mode;
                                t.panel.menu = None;
                                t.highlight_selection();
                                t.report_history("highlight");
                                cx.notify();
                            })),
                    );
                }
            }
            Menu::Columns => {
                let columns = self.settings.history_columns;
                let visit = self.tabs[self.active].history_visit();
                for (key, label, enabled) in [
                    ("图", "图", !columns.hide_graph),
                    ("引用", "引用", !columns.hide_refs),
                    ("作者", "作者", !columns.hide_author),
                    ("column-author-icon", "作者图案", columns.show_author_icon),
                    ("日期", "作者时间", !columns.hide_date),
                    (
                        "column-committer-time",
                        "提交者时间",
                        columns.show_committer_date,
                    ),
                    ("SHA", "SHA", !columns.hide_sha),
                ] {
                    options = options.child(
                        btn(key, p, enabled)
                            .px_1()
                            .h(px(23.))
                            .child(label)
                            .when(key == "column-author-icon", |d| {
                                d.tooltip(tip("在本机按作者邮箱生成图案，无邮箱时使用姓名。作者列太窄时自动隐藏图案。", p))
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if !s.can_open()
                                    || s.overview
                                    || s.tabs.get(s.active).is_none_or(|t| {
                                        t.history_visit() != visit
                                            || t.panel.menu != Some(Menu::Columns)
                                    })
                                {
                                    return;
                                }
                                let c = &mut s.settings.history_columns;
                                let field = match key {
                                    "图" => &mut c.hide_graph,
                                    "引用" => &mut c.hide_refs,
                                    "作者" => &mut c.hide_author,
                                    "column-author-icon" => &mut c.show_author_icon,
                                    "日期" => &mut c.hide_date,
                                    "column-committer-time" => &mut c.show_committer_date,
                                    _ => &mut c.hide_sha,
                                };
                                *field = !*field;
                                s.save();
                                cx.notify();
                            })),
                    );
                }
                if panel.width >= 346. {
                    options = options.child(
                        btn("history-appearance", p, false)
                            .px_1()
                            .h(px(23.))
                            .child(crate::glyph::glyph(crate::glyph::Glyph::Settings))
                            .tooltip(tip("提交图布局、标签与时间格式", p))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.close_history_menu();
                                s.preferences(preferences::Page::Graph, w, cx)
                            })),
                    );
                }
                if panel.width >= 480. && !columns.hide_graph {
                    let lanes = panel.lane_capacity();
                    let wider = (lanes + 2).min(panel.max_lanes());
                    for (id, label, n) in [
                        ("graph-less", "−", lanes.saturating_sub(2).max(6)),
                        ("graph-auto", "自动图宽", 0),
                        ("graph-more", "+", wider),
                    ] {
                        options = options.child(
                            btn(id, p, n == 0 && panel.lane_limit == 0)
                                .h(px(23.))
                                .child(label)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.set_graph_lanes(n);
                                    s.save();
                                    cx.notify();
                                })),
                        );
                    }
                }
            }
        }
        options.child(div().flex_1()).child(
            btn("history-options-close", p, false)
                .h(px(23.))
                .child(icon("\u{e711}"))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.close_history_menu();
                    cx.notify();
                })),
        )
    }

    fn set_graph_lanes(&mut self, lanes: usize) {
        self.settings.history_columns.graph_lanes = lanes;
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.fit_history(t.panel.width, self.settings.history_columns);
            t.focus_history_viewport();
            t.report_history("graph-width");
        }
    }

    pub fn resize_history_graph(&mut self, x: f32) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let lanes = ((x - t.panel.drag_left - 10.) / PITCH).round();
        let lanes = (lanes as usize).clamp(6, t.panel.max_lanes());
        if lanes != t.panel.lane_limit {
            self.set_graph_lanes(lanes);
        }
    }

    fn lane_header(&self, view: Viewport, p: Colors, cx: &Context<Self>) -> Div {
        let columns = view.columns();
        let width = self.tabs[self.active].panel.graph_width(view);
        let grip = probe::instrument(div().id("graph-resize"), &"graph-resize".into())
            .absolute()
            .right(px(-6.))
            .w(px(5.))
            .h(px(22.))
            .cursor_col_resize()
            .rounded_sm()
            .bg(rgb(p.line))
            .hover(move |s| s.bg(rgb(p.accent)))
            .tooltip(tip("拖动调整图宽，双击恢复自动宽度", p))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, _, cx| {
                    if e.click_count >= 2 {
                        s.set_graph_lanes(0);
                        s.save();
                        cx.notify();
                    } else {
                        s.drag = 4;
                        s.tabs[s.active].panel.drag_left = f32::from(e.position.x - width);
                    }
                    cx.stop_propagation();
                }),
            );
        let header = row()
            .relative()
            .w(width)
            .flex_shrink_0()
            .justify_center()
            .child(grip);
        if columns.len() == self.tabs[self.active].history.graph.width() {
            return header.child(if columns.len() < 3 {
                "图"
            } else {
                "提交图"
            });
        }
        let step = (columns.len() / 2).max(1) as isize;
        let arrow = |id: &'static str, label: &'static str, amount: isize| {
            btn(id, p, false)
                .px_1()
                .h(px(23.))
                .child(icon(label))
                .on_click(cx.listener(move |s, _, _, cx| {
                    let t = &mut s.tabs[s.active];
                    t.panel
                        .set_first_column(t.viewport().pan(amount).columns().start);
                    t.focus_history_viewport();
                    t.report_history("pan");
                    cx.notify()
                }))
        };
        header
            .child(arrow("graph-left", "\u{e76b}", -step))
            .child(cut().flex_1().text_center().child(format!(
                "{}–{}",
                columns.start + 1,
                columns.end
            )))
            .child(arrow("graph-right", "\u{e76c}", step))
    }

    fn regex_controls(&self, t: &Tab, p: Colors, cx: &Context<Self>) -> Div {
        let stage = t.panel.regex;
        let (id, label, note) = match stage {
            RegexState::Ready => {
                return bar(p).child(
                    cut()
                        .flex_1()
                        .child("Git -G 扩展正则，输入后按 Enter 查询新增或删除的行。"),
                );
            }
            RegexState::Editing => (
                "history-regex-run",
                "查询",
                "按 Enter 查询 · 区分大小写 · 例如 ^fix[0-9]+$",
            ),
            RegexState::Failed => (
                "history-regex-retry",
                "重试",
                "查询失败，请检查表达式和查询范围。修改后按 Enter。",
            ),
            RegexState::Reading { .. } => (
                "history-regex-cancel",
                "取消查询",
                "正在查找符合表达式的改动行…",
            ),
        };
        let owner = t.key(Scope::History);
        bar(p)
            .gap_2()
            .child(
                btn(id, p, true)
                    .child(label)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if !s.can_open() || s.overview || s.search.read(cx).is_composing() {
                            return;
                        }
                        if let Some(t) = s.tabs.get_mut(s.active).filter(|t| {
                            t.key(Scope::History) == owner
                                && t.panel.regex == stage
                                && t.panel.search == Search::LineRegex
                        }) {
                            t.expression_action(&s.jobs);
                            cx.notify();
                        }
                    })),
            )
            .child(cut().flex_1().text_size(p.font(12.)).child(note))
    }

    pub fn history_view(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        if let Some(picker) = &t.panel.picker {
            return picker.view(p, cx);
        }
        let n = t.visible.len();
        let columns = self.settings.history_columns;
        let filtered = !t.panel.quick.is_empty() || t.history.query.search.is_some();
        let view = t.displayed_graph(columns.hide_graph);
        let text_space = t.panel.width
            - view
                .map(|v| f32::from(t.panel.graph_width(v)))
                .unwrap_or(0.);
        let columns = columns.fitted(t.panel.width, text_space);
        let loading = t.loading || t.panel.filtering || t.panel.due.is_some();
        let allow_hints = self.can_open() && self.menu.is_none() && t.panel.selection.is_none();
        let visit = t.history_visit();
        let shown = t.history_frame();
        let has_target = !t.demo && t.current_history_id().is_some();
        let header = if let Some(marked) = &t.panel.selection {
            self.history_selection_bar(marked, p, cx)
        } else if let Some(menu) = t.panel.menu {
            self.option_row(menu, p, cx)
        } else {
            let title = if filtered {
                "搜索结果"
            } else {
                "提交摘要"
            };
            let compact = columns.compact_scroll_buttons(
                text_space,
                view.is_some(),
                filtered,
                t.history.next.is_some(),
            );
            bar(p)
                .gap_2()
                .h(px(28.))
                .text_size(p.font(12.))
                .text_color(rgb(p.dim))
                .when_some(view, |d, v| d.child(self.lane_header(v, p, cx)))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .gap_1()
                        .when(text_space >= 310., |d| {
                            d.child(cut().child(format!("{title}   {n}")))
                        })
                        .when(!loading && n > 0, |d| {
                            d.child(self.history_scroll_buttons(shown, compact, p, cx))
                        })
                        .when(!t.demo && !loading && n > 0, |d| {
                            d.child(
                                btn("history-select", p, false)
                                    .h(px(23.))
                                    .px_1()
                                    .child("多选")
                                    .tooltip(tip(
                                        "多选提交或按范围选择，比较所选两端   Ctrl+点击",
                                        p,
                                    ))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if s.accepts_history_frame(shown) {
                                            s.toggle_history_selection(w, cx)
                                        }
                                    })),
                            )
                        })
                        .when(loading, |d| d.child("读取中…"))
                        .when(!loading && t.history.next.is_some(), |d| {
                            d.child(
                                btn("more", p, false)
                                    .h(px(23.))
                                    .aria_label("加载更多提交")
                                    .when(compact, |b| b.px_1().tooltip(tip("加载更多提交", p)))
                                    .child(if compact { "更多" } else { "加载更多" })
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.tabs[s.active].start_load(&s.jobs, true);
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(has_target && filtered && !loading, |d| {
                            d.child(
                                btn("history-locate", p, false)
                                    .h(px(23.))
                                    .px_1()
                                    .child("定位到图")
                                    .tooltip(tip("在提交图中定位，可用后退恢复搜索结果", p))
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        s.run_history_action(visit, HistoryAction::Locate, w, cx);
                                    })),
                            )
                        })
                        .when(has_target, |d| {
                            d.child(
                                btn("graph-relations", p, false)
                                    .h(px(23.))
                                    .px_1()
                                    .child("关系")
                                    .when(allow_hints, |d| {
                                        d.tooltip(tip(
                                            "父子提交、分支、标签和固定 A/B 比较\n右键在当前列表中查找父子提交",
                                            p,
                                        ))
                                    })
                                    .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                                        if !e.is_right_click() {
                                            s.run_history_action(
                                                visit,
                                                HistoryAction::Relations,
                                                w,
                                                cx,
                                            );
                                        }
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |s, _, w, cx| {
                                            s.open_listed_neighbours(visit, w, cx)
                                        }),
                                    ),
                            )
                        }),
                )
                .when(columns.has_metadata(), |d| {
                    d.child(self.metadata_header(t, columns, text_space, p, cx))
                })
        };
        let top = self.mouse_navigation(
            col()
                .flex_1()
                .overflow_hidden()
                .child(header)
                .when(
                    !t.demo
                        && t.panel.menu.is_none()
                        && t.panel.search == Search::LineRegex
                        && (t.query.is_empty() || t.panel.regex != RegexState::Ready),
                    |d| d.child(self.regex_controls(t, p, cx)),
                )
                .when_some(self.history_hint_row(t, p, cx), |d, bar| d.child(bar)),
            preferences::SideButtons::History,
            cx,
        );
        if n == 0 {
            return top.child(div().p_5().text_color(rgb(p.dim)).child(
                if t.panel.regex == RegexState::Editing {
                    "表达式尚未执行。"
                } else if t.panel.regex == RegexState::Failed {
                    "本次改动行正则查询未完成。"
                } else if loading {
                    "正在读取提交历史…"
                } else if filtered {
                    "没有匹配的提交"
                } else {
                    "暂无提交"
                },
            ));
        }
        let cursor = t
            .history_list_cursor()
            .and_then(|chosen| t.visible.binary_search(&chosen).ok())
            .map(|row| (row, t.panel.density.height()));
        let list = crate::scroll::scroll_list_with_rail_press(
            "rail-history",
            uniform_list(
                ("history", t.id as usize),
                n,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    viewer::scroll_trace("history", &range);
                    let t = &s.tabs[s.active];
                    let mut frames = view.map(|v| t.history.graph.frames(range.clone(), v));
                    range
                        .filter_map(|r| {
                            let i = *t.visible.get(r)?;
                            let drawing = view.zip(frames.as_mut().and_then(Iterator::next));
                            Some(commit_row(t, i, p, columns, drawing, allow_hints, cx))
                        })
                        .collect()
                }),
            ),
            &t.list_scroll,
            cursor,
            p,
            cx,
            move |s, w, cx| s.note_history_scroll(shown, w, cx),
        )
        .on_mouse_down_out(cx.listener(move |s, _, _, _| {
            if let Some(t) = s.tabs.get_mut(s.active)
                && shown.same_list(t.history_frame())
            {
                t.panel.page_focus = None;
                t.panel.viewport_focus = None;
                t.panel.cancel_commit_click();
            }
        }));
        let wide = view.is_some_and(|v| v.columns().len() < t.history.graph.width());
        top.child(list)
            .relative()
            .child(lane_view::scroll_surface(shown, wide, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Ancestry, Arc, Commit, Emphasis, History, HistoryQuery, HistoryScope, HistorySearch, Jobs,
        Load, Panel, RegexState, Scope, Search, Tab, matches_quick,
    };

    fn commit(id: &str, parents: &[&str]) -> Arc<Commit> {
        Arc::new(Commit {
            id: id.to_owned(),
            parents: parents.iter().map(|s| (*s).to_owned()).collect(),
            author: "Alice".into(),
            email: "author@example.invalid".into(),
            timestamp: 0,
            committer_timestamp: 1,
            subject: format!("Test {id}"),
            body: "Second line\n测试说明".into(),
            decorations: vec!["tag: Version-X".into()],
        })
    }

    pub(super) fn history(rows: &[(&str, &[&str])]) -> History {
        let mut h = History::default();
        for (id, parents) in rows {
            h.push(commit(id, parents));
        }
        h
    }

    #[test]
    fn page_focus_is_bound_to_a_settled_history_selection() {
        let mut t = Tab::new(8, "fixture".into(), false);
        t.history = Arc::new(history(&[("a", &["b"]), ("b", &[])]));
        t.visible = vec![0, 1];
        t.selected = Some(0);
        t.loading = false;
        t.show_local = false;
        t.panel.opening = false;
        assert!(!t.can_page_history());
        t.focus_history_pages();
        assert!(t.can_page_history());
        t.panel.menu = Some(super::Menu::Columns);
        assert!(!t.can_page_history());
        t.panel.menu = None;
        t.show_local = true;
        assert!(!t.can_page_history());
        t.show_local = false;
        t.panel.filtering = true;
        assert!(!t.can_page_history());
        t.panel.filtering = false;
        t.panel.filter.next();
        assert!(!t.can_page_history());
        t.focus_history_pages();
        t.visited += 1;
        assert!(!t.can_page_history());
        t.focus_history_pages();
        t.pick_history_row(1, false);
        assert!(t.owns_history_list());
        assert!(!t.can_page_history());
        t.inspecting = Some(false);
        assert!(!t.owns_history_list());
        t.inspecting = None;
        t.visited += 1;
        assert!(!t.owns_history_list());
        t.focus_history_pages();
        let (jobs, _) = Jobs::new();
        t.history_input("other", false, &jobs, true);
        assert!(!t.owns_history_list() && t.marked_rows().is_none());
    }

    #[test]
    fn page_and_range_keys_leave_control_alt_and_text_events_alone() {
        use gpui::{KeyDownEvent, Keystroke, Modifiers};
        let mut event = KeyDownEvent {
            keystroke: Keystroke {
                key: "pageup".into(),
                key_char: None,
                modifiers: Modifiers::default(),
            },
            is_held: true,
            prefer_character_input: false,
        };
        for key in ["home", "end", "pageup", "pagedown"] {
            event.keystroke.key = key.into();
            for mask in 0..32 {
                event.keystroke.modifiers = Modifiers {
                    shift: mask & 1 != 0,
                    control: mask & 2 != 0,
                    alt: mask & 4 != 0,
                    platform: mask & 8 != 0,
                    function: mask & 16 != 0,
                };
                assert_eq!(super::history_motion_key(&event), mask < 2);
            }
        }
        event.keystroke.modifiers = Modifiers::default();
        event.prefer_character_input = true;
        assert!(!super::history_motion_key(&event));
        event.prefer_character_input = false;
        event.keystroke.key_char = Some("中".into());
        assert!(!super::history_motion_key(&event));
    }

    #[test]
    fn regex_edits_and_failed_queries_never_schedule_an_unfiltered_or_repeated_search() {
        let (jobs, _) = Jobs::new();
        let mut t = Tab::new(8, "fixture".into(), false);
        t.history = Arc::new(history(&[("old", &[])]));
        t.visible = vec![0];
        t.selected = Some(0);
        t.target = Some(revgrove_git::DiffTarget::Commit("old".into()));
        let before = t.panel.request.token.clone();
        t.panel.search = Search::LineRegex;
        t.history_input("[", false, &jobs, true);
        assert!(before.is_cancelled() && t.panel.regex == RegexState::Editing);
        assert!(!t.loading && t.panel.due.is_none() && !t.panel.fetch);
        assert!(
            t.history.commits.is_empty()
                && t.visible.is_empty()
                && t.selected.is_none()
                && t.target.is_none()
        );
        assert!(!t.history_due(&jobs));
        assert!(!t.install_history(Arc::new(history(&[("stale", &[])])), true, false, &jobs));
        t.panel.regex = RegexState::Reading { more: false };
        t.history_error(Scope::History, &jobs);
        assert!(t.panel.regex == RegexState::Failed && t.visible.is_empty());
        let failed = t.key(Scope::History);
        t.history_input("[", false, &jobs, false);
        t.history_opened(&jobs, false, false);
        assert_eq!(t.key(Scope::History), failed);
        assert!(t.panel.regex == RegexState::Failed && !t.loading);
        t.history_input("[ab]", false, &jobs, true);
        assert!(t.panel.regex == RegexState::Editing);
        assert_ne!(t.key(Scope::History), failed);
        assert_eq!(
            t.panel.desired.search,
            Some(HistorySearch::ChangedLinesRegex("[ab]".into()))
        );
        t.history_input("   ", false, &jobs, true);
        t.expression_action(&jobs);
        assert!(t.panel.regex == RegexState::Failed && !t.problem.is_empty());
        assert!(t.panel.desired.search.is_some() && t.visible.is_empty());
        t.panel.search = Search::Lines;
        t.history_input(" [ab] ", false, &jobs, true);
        assert!(t.panel.regex == RegexState::Ready && t.panel.due.is_some());
        assert_eq!(
            t.panel.desired.search,
            Some(HistorySearch::ChangedLines(" [ab] ".into()))
        );
    }

    #[test]
    fn cancelling_a_regex_page_preserves_only_a_verified_prefix() {
        let (jobs, _) = Jobs::new();
        let mut t = Tab::new(9, "fixture".into(), false);
        t.panel.search = Search::LineRegex;
        t.panel.desired = t.panel.query("^abc$", false);
        let mut prefix = history(&[("first", &[])]);
        prefix.query = t.panel.desired.clone();
        prefix.next = Some("next".into());
        t.history = Arc::new(prefix);
        t.visible = vec![0];
        t.selected = Some(0);
        t.loading = true;
        t.panel.regex = RegexState::Reading { more: true };
        let tail = t.panel.request.token.clone();
        t.expression_action(&jobs);
        assert!(tail.is_cancelled() && !t.loading && t.panel.regex == RegexState::Ready);
        assert_eq!(t.visible, [0]);
        assert_eq!(t.history.next.as_deref(), Some("next"));
        let first = t.panel.request.token.clone();
        t.panel.regex = RegexState::Reading { more: false };
        t.preview = true;
        t.expression_action(&jobs);
        assert!(first.is_cancelled() && t.panel.regex == RegexState::Editing && !t.preview);
        assert!(t.visible.is_empty() && t.selected.is_none() && t.history.next.is_none());
        assert_eq!(
            Search::LineRegex.backend(" ^a$ "),
            Some(HistorySearch::ChangedLinesRegex(" ^a$ ".into()))
        );
        assert!(Search::LineRegex.backend("").is_none());
    }

    #[test]
    fn fixed_history_tools_follow_the_recalled_selection_before_repaint() {
        use super::HistoryAction::*;
        let mut tab = Tab::new(9, "sample".into(), false);
        tab.history = Arc::new(history(&[("current", &["previous"]), ("previous", &[])]));
        tab.visible = vec![1];
        tab.selected = Some(1);
        tab.panel.quick = "previous".into();
        let visit = tab.history_visit();
        for action in [FileTree, Locate, Relations] {
            assert_eq!(tab.history_action_id(visit, action), Some("previous"));
        }
        // Change the query and selection without rebuilding the old callback.
        tab.panel.request.next();
        tab.visible = vec![0, 1];
        tab.selected = Some(0);
        tab.panel.quick.clear();
        assert_eq!(tab.history_action_id(visit, FileTree), Some("current"));
        assert_eq!(tab.history_action_id(visit, Relations), Some("current"));
        assert_eq!(tab.history_action_id(visit, Locate), None);
        tab.panel.quick = "cur".into();
        assert_eq!(tab.history_action_id(visit, Locate), Some("current"));
        tab.loading = true;
        assert_eq!(tab.history_action_id(visit, FileTree), None);
        tab.loading = false;
        tab.panel.filtering = true;
        assert_eq!(tab.history_action_id(visit, Relations), None);
    }

    #[test]
    fn hidden_b_is_not_replaced_and_toolbar_actions_never_cross_visits() {
        use super::{DiffTarget, HistoryAction::*};
        let mut tab = Tab::new(4, "repo".into(), false);
        tab.history = Arc::new(history(&[("visible", &[])]));
        tab.visible = vec![0];
        tab.panel.quick = "visible".into();
        tab.custom_compare = Some("pinned".into());
        tab.target = Some(DiffTarget::Range("a".into(), "hidden-b".into()));
        let visit = tab.history_visit();
        for action in [FileTree, Locate, Relations] {
            assert_eq!(tab.history_action_id(visit, action), Some("hidden-b"));
        }
        tab.visited += 1;
        assert_eq!(tab.history_action_id(visit, FileTree), None);
        let again = tab.history_visit();
        tab.requests[0].next();
        assert_eq!(tab.history_action_id(again, Relations), None);
        let fresh = tab.history_visit();
        tab.id += 1;
        assert_eq!(tab.history_action_id(fresh, Locate), None);
    }

    #[test]
    fn failed_new_search_drops_stale_rows_but_failed_continuation_keeps_the_prefix() {
        let (jobs, _events) = Jobs::new();
        let mut tab = Tab::new(1, "fixture".into(), false);
        tab.history = Arc::new(history(&[("left", &[])]));
        tab.visible = vec![0];
        tab.selected = Some(0);
        tab.target = Some(revgrove_git::DiffTarget::Commit("left".into()));
        tab.history_error(Scope::History, &jobs);
        assert_eq!(tab.visible, [0]);
        assert_eq!(tab.selected, Some(0));
        tab.panel.desired.search = Some(HistorySearch::Id("not-an-id".into()));
        tab.history_error(Scope::History, &jobs);
        assert!(tab.history.commits.is_empty() && tab.visible.is_empty());
        assert!(tab.selected.is_none() && tab.target.is_none() && !tab.loading);
    }

    #[test]
    fn quick_search_includes_body_email_and_refs_and_keeps_path_case() {
        let c = commit("fedcba", &[]);
        for needle in [
            "fed",
            "second line",
            "测试说明",
            "version-x",
            "alice",
            "@example",
            "test fed",
        ] {
            assert!(matches_quick(&c, needle));
        }
        assert!(!matches_quick(&c, "unknown"));
        let panel = Panel {
            search: Search::Path,
            ..Default::default()
        };
        assert_eq!(
            panel.query("Folder/-A [b]", false).search,
            Some(HistorySearch::Path("Folder/-A [b]".into()))
        );
    }

    #[test]
    fn sparse_search_does_not_invent_edges_or_lose_parent_ids() {
        let mut h = History {
            query: HistoryQuery {
                search: Some(HistorySearch::Author("Alice".into())),
                ..Default::default()
            },
            ..Default::default()
        };
        h.push(commit("tip", &["hidden"]));
        h.push(commit("root", &[]));
        assert!(h.graph.is_empty());
        assert_eq!(h.commits[0].parents, ["hidden"]);
    }

    #[test]
    fn moved_tracking_tip_rejects_even_an_unchanged_page_boundary() {
        let mut prefix = history(&[("tip", &["older"])]);
        prefix.next = Some("older".into());
        prefix.upstream = Some(revgrove_git::HistoryUpstream {
            head: "tip".into(),
            name: "refs/remotes/origin/topic".into(),
            id: "tracked-a".into(),
        });
        let mut page = Load::continuation(&prefix).tail.unwrap();
        page.commits.push(commit("older", &[]));
        page.graph.push("older", &[], Ancestry::All);
        page.upstream = prefix.upstream.clone();
        page.upstream.as_mut().unwrap().id = "tracked-b".into();
        assert!(!prefix.append(*page));
        assert_eq!(prefix.commits.len(), 1);
    }

    #[test]
    fn reject_changed_page_boundary_before_publishing_graph() {
        let mut prefix = history(&[("tip", &["old"])]);
        prefix.next = Some("old".into());
        let mut page = Load::continuation(&prefix).tail.unwrap();
        page.commits.push(commit("old", &[]));
        page.commits.push(commit("tip", &[]));
        page.graph.push("old", &[], Ancestry::All);
        page.graph.push("tip", &[], Ancestry::All);
        assert!(!prefix.append(*page));
        assert_eq!(prefix.index("tip"), Some(0));
        assert_eq!(prefix.index("old"), None);
        let mut page = Load::continuation(&prefix).tail.unwrap();
        page.commits.push(commit("new", &[]));
        page.graph.push("new", &[], Ancestry::All);
        assert!(!prefix.append(*page));
        assert_eq!(prefix.graph.pending().next().unwrap().oid, "old");
        assert_eq!(prefix.commits.len(), 1);
        assert_eq!(prefix.graph.len(), 1);
        let mut page = Load::continuation(&prefix).tail.unwrap();
        page.commits.push(commit("old", &[]));
        page.graph.push("old", &[], Ancestry::All);
        assert!(prefix.append(*page));
        assert_eq!(prefix.index("old"), Some(1));
        assert_eq!(prefix.commits.len(), 2);
        assert_eq!(prefix.graph.pending().len(), 0);
        assert!(prefix.graph.highlight(&[0], Ancestry::All).node(1));
    }

    #[test]
    fn indexed_positions_never_coalesce_similar_or_partial_commit_ids() {
        let history = history(&[("abcdef12345", &["abcdef12346"]), ("abcdef12346", &[])]);
        assert_eq!(history.index("abcdef12345"), Some(0));
        assert_eq!(history.index("abcdef12346"), Some(1));
        assert_eq!(history.index("abcdef1234"), None);
        assert_eq!(
            Search::Id.backend("  abCDeF1234 "),
            Some(HistorySearch::Id("abCDeF1234".into()))
        );
        assert_eq!(
            Search::Changes.backend(" A "),
            Some(HistorySearch::Changes(" A ".into()))
        );
    }

    #[test]
    fn selection_comparison_and_emphasis_follow_oids_on_refresh() {
        let (jobs, _events) = Jobs::new();
        let mut t = Tab::new(4, "demo".into(), true);
        let rows: &[(&str, &[&str])] = &[
            ("new", &["merge"]),
            ("merge", &["left", "right"]),
            ("left", &["base"]),
            ("right", &["base"]),
            ("base", &[]),
        ];
        t.panel.emphasis = Emphasis::Selected;
        assert!(t.install_history(Arc::new(history(&rows[1..])), true, true, &jobs));
        t.choose(1, false, &jobs);
        t.choose(2, true, &jobs);
        assert_eq!((t.selected, t.base), (Some(2), Some(1)));
        assert!(t.install_history(Arc::new(history(rows)), true, true, &jobs));
        assert_eq!((t.selected, t.base), (Some(3), Some(2)));
        let mask = t.high.as_ref().unwrap();
        assert!(mask.node(2) && mask.node(3) && mask.node(4) && !mask.node(1));
        let smaller = history(&[("left", &["base"]), ("base", &[])]);
        assert!(t.install_history(Arc::new(smaller), true, true, &jobs));
        assert_eq!((t.selected, t.base), (Some(0), None));
        t.visible.clear();
        t.accept_matches(vec![1], &jobs);
        assert_eq!(t.selected, Some(1));
        assert!(!t.high.as_ref().unwrap().node(0));
        t.visible.clear();
        t.accept_matches(vec![], &jobs);
        assert_eq!(t.selected, None);
        t.filter_loaded(0, &jobs);
        assert_eq!(t.selected, Some(0));
    }

    #[test]
    fn append_and_quick_filters_only_rebind_the_requested_snapshot_ids() {
        use revgrove_git::DiffTarget;
        let (jobs, _events) = Jobs::new();
        let mut tab = Tab::new(1, "snapshot".into(), true);
        let mut prefix = history(&[("left", &["unrelated"])]);
        prefix.next = Some("unrelated".into());
        tab.history = Arc::new(prefix);
        tab.visible = vec![0];
        let range = DiffTarget::Range("left".into(), "right".into());
        tab.target = Some(range.clone());
        tab.custom_compare = Some("left to right".into());
        tab.bind_snapshot_rows("left", "right");
        let original = tab.key(Scope::Detail);
        let mut middle = Load::continuation(&tab.history).tail.unwrap();
        middle.commits.push(commit("unrelated", &["right"]));
        middle
            .graph
            .push("unrelated", &["right".into()], Ancestry::All);
        middle.next = Some("right".into());
        assert!(tab.append_history(*middle, &jobs));
        assert_eq!((tab.selected, tab.base), (None, Some(0)));
        let mut tail = Load::continuation(&tab.history).tail.unwrap();
        tail.commits.push(commit("right", &[]));
        tail.graph.push("right", &[], Ancestry::All);
        assert!(tab.append_history(*tail, &jobs));
        assert_eq!((tab.selected, tab.base), (Some(2), Some(0)));
        for (matches, expected) in [
            (vec![1], (None, None)),
            (vec![], (None, None)),
            (vec![2], (Some(2), None)),
            (vec![0], (None, Some(0))),
        ] {
            tab.visible.clear();
            tab.accept_matches(matches, &jobs);
            assert_eq!((tab.selected, tab.base), expected);
            assert_eq!(tab.target.as_ref(), Some(&range));
            assert!(tab.custom_compare.is_some());
        }
        tab.filter_loaded(0, &jobs);
        assert_eq!((tab.selected, tab.base), (Some(2), Some(0)));
        assert_eq!(tab.key(Scope::Detail), original);
        assert_eq!(tab.panel.trail.counts(), [0, 0]);
    }

    #[test]
    fn an_obsolete_preload_cannot_replace_a_newer_history_query() {
        let (jobs, _events) = Jobs::new();
        let mut t = Tab::new(7, "repo".into(), false);
        t.panel.accepting_preload = true;
        t.panel.scope = HistoryScope::Current;
        let old = t.key(Scope::History);
        let status = t.key(Scope::Status);
        t.history_input("", false, &jobs, true);
        assert_ne!(old, t.key(Scope::History));
        assert_eq!(status, t.key(Scope::Status));
        assert!(!t.install_history(Arc::new(history(&[("stale", &[])])), true, true, &jobs));
        assert!(t.history.commits.is_empty());
    }
}
