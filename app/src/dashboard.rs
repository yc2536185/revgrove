//! Named workspaces and repository library. Status queries run only on the
//! background queue. Results belong to a generation, not to a tab position.
use super::*;
use crate::{
    catalog::{self, Item, Scan},
    glyph::{Glyph, draw, glyph},
    open_location::{Binding, Boundary, Location},
    ui::*,
};
use revgrove_git::{CancelToken, Summary};
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

#[path = "workspace_batch.rs"]
mod batch;
#[path = "workspace_checks.rs"]
mod checks;
#[path = "dashboard_groups.rs"]
mod groups;
#[path = "workspace_index.rs"]
mod index;
#[path = "workspace_manager.rs"]
mod manager;
#[path = "dashboard_register.rs"]
mod registration;
#[path = "relink.rs"]
mod relink;
#[path = "workspace_resume.rs"]
mod resume;
#[path = "dashboard_tools.rs"]
mod tools;
use resume::Destination;
#[path = "workspace_selection.rs"]
mod selection;
#[path = "workspace_transfer/mod.rs"]
mod transfer;
type TreeCell = OnceLock<revgrove_git::Result<Arc<Vec<Worktree>>>>;
type TreeBatch = Arc<Mutex<HashMap<PathBuf, Arc<TreeCell>>>>;
#[derive(Debug)]
pub(crate) struct Checkout {
    pub repo: Repository,
    pub summary: Summary,
    pub trees: Arc<Vec<Worktree>>,
}
fn summarize(
    path: &Path,
    known: Option<Binding>,
    location: Location,
    batch: &TreeBatch,
    token: &CancelToken,
) -> revgrove_git::Result<Checkout> {
    let repo = match known {
        // No extra Git process for an ordinary checkout whose directory
        // identities still match. Re-resolve linked or replaced roots.
        Some(Binding::Known(r)) if r.root == path && r.same_standard_worktree_dirs() => r,
        previous => {
            location
                .resolve(
                    crate::runtime::git(),
                    path.to_owned(),
                    previous.as_ref(),
                    token,
                )?
                .0
        }
    };
    let summary = repo.summary(token)?;
    let cell = batch
        .lock()
        .unwrap()
        .entry(repo.common_dir.clone())
        .or_default()
        .clone();
    let trees = cell
        .get_or_init(|| repo.worktrees(token).map(Arc::new))
        .clone()?;
    Ok(Checkout {
        repo,
        summary,
        trees,
    })
}
pub(crate) enum Update {
    Status(PathBuf, Box<Result<Checkout, String>>),
    Progress(usize, usize),
    Scan(Result<Scan, String>),
    Related(Box<batch::Related>),
}
#[derive(Default, PartialEq, Eq, Clone)]
enum Filter {
    #[default]
    All,
    Open,
    Pinned,
    Dirty,
    Remote,
    Conflict,
    Unavailable,
    Group(String),
}
#[derive(Clone, Copy, Default, PartialEq)]
enum Sort {
    #[default]
    Recent,
    Name,
    Group,
    Branch,
}
impl Sort {
    fn next(self) -> Self {
        match self {
            Self::Recent => Self::Name,
            Self::Name => Self::Group,
            Self::Group => Self::Branch,
            Self::Branch => Self::Recent,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Recent => "最近访问",
            Self::Name => "仓库名称",
            Self::Group => "分组",
            Self::Branch => "分支名称",
        }
    }
}
#[derive(Clone, Debug)]
pub(crate) enum Form {
    Create(bool),
    Rename,
    RemoveSpace,
    Group(String),
    RemoveGroup(String),
    Organize(PathBuf),
    Relocate(PathBuf),
    Forget(PathBuf),
    Scan,
    Register(String),
    GroupSelection(Vec<PathBuf>),
    Related,
}
impl Form {
    fn caption(&self) -> &'static str {
        match self {
            Self::Create(false) => "新建工作空间",
            Self::Create(true) => "复制当前工作空间",
            Self::Rename => "重命名工作空间",
            Self::RemoveSpace => "移除工作空间",
            Self::Group(name) if name.is_empty() => "新建分组",
            Self::Group(_) => "编辑分组",
            Self::RemoveGroup(_) => "解散分组",
            Self::Organize(_) => "编辑仓库",
            Self::Relocate(_) => "重新定位仓库",
            Self::Forget(_) => "从工作空间移除",
            Self::Scan => "扫描本地仓库",
            Self::Register(_) => "按路径登记仓库",
            Self::GroupSelection(_) => "批量调整分组",
            Self::Related => "添加关联工作树",
        }
    }
    fn title(&self) -> &'static str {
        match self {
            Self::Create(_) | Self::Rename => "工作空间名称",
            Self::Organize(_) => "自定义名称（留空恢复目录名）",
            Self::Group(_) => "分组名称",
            Self::Relocate(_) => "仓库或关联工作树的新位置",
            Self::Scan => "扫描根目录",
            Self::Register(_) => "每行一个文件或目录的绝对路径",
            _ => "",
        }
    }
}
struct Prompt {
    form: Form,
    bookmark: Option<u8>,
    relink: relink::Dialog,
    primary: Entity<TextInput>,
    secondary: Entity<TextInput>,
    error: String,
    roots: Vec<PathBuf>,
    registration: Option<Arc<registration::Preview>>,
    approval: registration::Approval,
    linked: Vec<Worktree>,
    selected: HashSet<PathBuf>,
    scroll: UniformListScrollHandle,
    progress: Option<(usize, usize)>,
    note: String,
    nested: bool,
    finished: bool,
    request: Request,
}
pub(crate) struct Dashboard {
    input: Entity<TextInput>,
    filter: Filter,
    picks: selection::Selection,
    sort: Sort,
    query: String,
    prompt: Option<Prompt>,
    manager: Option<manager::Dialog>,
    transfer: Option<transfer::Dialog>,
    launcher: tools::Launcher,
    pub(super) pending_tab: Option<u64>,
    outline: OnceCell<Vec<catalog::groups::Branch>>,
    group_scroll: UniformListScrollHandle,
    request: Request,
    states: HashMap<PathBuf, Result<Checkout, String>>,
    lookup: OnceCell<index::Index>,
    boundaries: OnceCell<HashSet<PathBuf>>,
    visible: OnceCell<Arc<[usize]>>,
    checks: checks::Checks,
    batch: TreeBatch,
    selected: usize,
    scroll: UniformListScrollHandle,
    pub(crate) sidebar: ScrollHandle,
    pub drafts: crate::draft_guard::Bank,
    pub selected_group: Option<String>,
}
impl Dashboard {
    pub fn new(cx: &mut App) -> Self {
        Self {
            input: TextInput::create("搜索仓库、分支或路径", cx),
            filter: Filter::All,
            picks: Default::default(),
            sort: Sort::default(),
            query: String::new(),
            prompt: None,
            manager: None,
            transfer: None,
            launcher: Default::default(),
            pending_tab: None,
            outline: Default::default(),
            group_scroll: Default::default(),
            request: Request::default(),
            states: HashMap::new(),
            lookup: OnceCell::new(),
            boundaries: OnceCell::new(),
            visible: OnceCell::new(),
            checks: Default::default(),
            batch: TreeBatch::default(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            sidebar: ScrollHandle::new(),
            drafts: Default::default(),
            selected_group: None,
        }
    }
    pub fn observe(&self, cx: &mut Context<Shell>) {
        cx.observe(&self.input, |s, e, cx| {
            let field = e.read(cx);
            if field.is_composing() {
                return;
            }
            let query = field.content.trim().to_lowercase();
            if query != s.dashboard.query {
                s.dashboard.query = query;
                s.dashboard.scroll_to_start();
                cx.notify();
            }
        })
        .detach();
    }
    fn scroll_to_start(&mut self) {
        self.visible.take();
        self.selected = 0;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }
    pub(super) fn catalog_changed(&mut self) {
        self.lookup.take();
        self.boundaries.take();
        self.outline.take();
        self.visible.take();
    }
    fn result(&self, p: &Path) -> Option<&Checkout> {
        self.states.get(p)?.as_ref().ok()
    }
    pub fn has_modal(&self) -> bool {
        self.prompt.is_some() || self.manager.is_some() || self.transfer.is_some()
    }
    pub fn cancel(&mut self) {
        self.launcher.cancel();
        self.transfer = None;
        self.pending_tab = None;
        self.picks.clear();
        self.request.next();
        self.checks = Default::default();
        self.batch = TreeBatch::default();
        if let Some(prompt) = self.prompt.take() {
            prompt.request.token.cancel();
        }
    }
    pub fn apply(&mut self, ticket: u64, event: Update) -> bool {
        match event {
            Update::Status(path, result) if self.request.generation == ticket => {
                if !self.checks.record(path, *result, &mut self.states) {
                    return false;
                }
                // Name, group and recency order do not depend on repository
                // status. Keep the already sorted rows for those redraws.
                if self.sort == Sort::Branch
                    || !self.query.is_empty()
                    || matches!(
                        self.filter,
                        Filter::Dirty | Filter::Conflict | Filter::Remote | Filter::Unavailable
                    )
                {
                    self.visible.take();
                }
            }
            Update::Progress(n, m)
                if self
                    .prompt
                    .as_ref()
                    .is_some_and(|p| p.request.generation == ticket) =>
            {
                if let Some(p) = &mut self.prompt {
                    p.progress = Some((n, m))
                }
            }
            Update::Related(related)
                if self.prompt.as_ref().is_some_and(|p| {
                    p.request.generation == ticket && matches!(p.form, Form::Related)
                }) =>
            {
                let p = self.prompt.as_mut().unwrap();
                p.progress = None;
                p.finished = true;
                p.note = related.note();
                p.linked = related.entries;
                p.roots = p.linked.iter().map(|t| t.path.clone()).collect();
                p.selected = p.roots.iter().cloned().collect();
                p.scroll = UniformListScrollHandle::new();
            }
            Update::Scan(scan)
                if self
                    .prompt
                    .as_ref()
                    .is_some_and(|p| p.request.generation == ticket) =>
            {
                let p = self.prompt.as_mut().unwrap();
                p.progress = None;
                match scan {
                    Ok(scan) => {
                        p.finished = true;
                        p.note = format!(
                            "找到 {} 项 · 扫描 {} 个目录 · 跳过 {} 个不可读目录{}",
                            scan.paths.len(),
                            scan.visited,
                            scan.skipped,
                            if scan.limited {
                                " · 已到扫描上限"
                            } else {
                                ""
                            }
                        );
                        p.roots = scan.paths;
                        p.selected = p.roots.iter().cloned().collect();
                        p.scroll = UniformListScrollHandle::new();
                    }
                    Err(e) => p.error = e,
                }
            }
            _ => return false,
        }
        true
    }
}
impl Shell {
    fn workspace_index(&self) -> &index::Index {
        self.dashboard.lookup.get_or_init(|| {
            let space = self.settings.library.active();
            index::Index::new(
                &space.repos,
                self.tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| !t.demo)
                    .map(|(i, t)| (i, t.path.as_path())),
                &self.settings.recent,
                &space.fixed,
            )
        })
    }
    pub(crate) fn pinned(&self, tab: &Tab) -> bool {
        !tab.demo && self.workspace_index().pinned(&tab.path)
    }
    pub(crate) fn item_for_tab(&self, tab: &Tab) -> Option<&Item> {
        if tab.demo {
            return None;
        }
        self.workspace_index()
            .item(&self.settings.library.active().repos, &tab.path)
    }
    pub(crate) fn title_for(&self, tab: &Tab) -> String {
        self.item_for_tab(tab)
            .map(Item::title)
            .unwrap_or_else(|| tab.title())
    }
    fn workspace_owner(&self, path: &Path) -> Option<Binding> {
        self.workspace_index()
            .tab(path)
            .and_then(|i| self.tabs.get(i))
            .filter(|t| t.path == path)
            .and_then(Tab::binding)
            .or_else(|| self.settings.library.active().checkouts.binding(path))
    }
    // Share one in-memory lookup across a batch of tabs or overview rows.
    pub(super) fn open_boundary(&self, path: &Path) -> Boundary {
        let roots = self
            .dashboard
            .boundaries
            .get_or_init(|| self.settings.registration_boundaries());
        Boundary::for_path(path, roots)
    }
    fn refresh_dashboard_item(&mut self, path: PathBuf) {
        let known = self.workspace_owner(&path).or_else(|| {
            self.dashboard
                .result(&path)
                .map(|state| &state.repo)
                .filter(|r| r.root == path)
                .map(|repo| Binding::Known(repo.clone()))
        });
        let item = self
            .workspace_index()
            .item(&self.settings.library.active().repos, &path);
        let location = if known.is_some() || self.settings.requires_root(&path, item) {
            Location::Exact
        } else {
            Location::Discover(self.open_boundary(&path))
        };
        let batch = self.dashboard.batch.clone();
        let key = (0, Scope::Summary, self.dashboard.request.generation);
        self.jobs
            .run(key, self.dashboard.request.token.clone(), move |c| {
                let result =
                    summarize(&path, known, location, &batch, c).map_err(|e| e.to_string());
                Ok(Payload::Dashboard(Update::Status(path, Box::new(result))))
            });
    }
    pub fn reload_dashboard(&mut self) {
        self.dashboard.launcher.cancel();
        self.dashboard.catalog_changed();
        self.dashboard.request.next();
        self.dashboard.checks = Default::default();
        self.dashboard.batch = Default::default();
        self.dashboard.states.clear();
        if self.settings.choices.manual_summary {
            self.dashboard.checks.pause();
            return;
        }
        // Only six requests can occupy the two summary workers and their
        // immediate queue. Rows in the viewport bypass the tail of a long list.
        if self.settings.library.active().repos.len() <= 100
            || matches!(
                self.dashboard.filter,
                Filter::Conflict | Filter::Unavailable | Filter::Remote | Filter::Dirty
            )
        {
            self.check_all();
        }
    }
    pub fn check_all(&mut self) {
        self.dashboard.checks.all();
        self.pump_dashboard();
    }
    fn refresh_selected(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.overview && !self.tabs.is_empty() {
            return;
        }
        let items = &self.settings.library.active().repos;
        paths.retain(|path| self.workspace_index().item(items, path).is_some());
        if paths.is_empty() {
            return;
        }
        trace(
            self.startup,
            &format!("summary-targeted count={}", paths.len()),
        );
        self.dashboard.batch = Default::default();
        self.dashboard.checks.request(paths);
        self.pump_dashboard();
        cx.notify();
    }
    pub fn pump_dashboard(&mut self) {
        while let Some(path) = self.dashboard.checks.take(
            &self.settings.library.active().repos,
            &self.dashboard.states,
        ) {
            self.refresh_dashboard_item(path)
        }
    }
    fn pause_checks(&mut self, cx: &mut Context<Self>) {
        if self.dashboard.checks.paused || !self.dashboard.checks.active() {
            self.dashboard.checks.paused = false;
            self.check_all();
            trace(self.startup, "summary-resume");
        } else {
            self.dashboard.checks.pause();
            self.dashboard.request.next();
            self.dashboard.batch = Default::default();
            trace(self.startup, "summary-paused");
        }
        cx.notify()
    }
    fn retry_checks(&mut self, cx: &mut Context<Self>) {
        let d = &mut self.dashboard;
        if d.checks.failed == 0 {
            return;
        }
        d.batch = Default::default();
        d.checks
            .retry(&self.settings.library.active().repos, &mut d.states);
        d.visible.take();
        self.pump_dashboard();
        trace(self.startup, "summary-retry");
        cx.notify()
    }
    pub fn dashboard_refresh(&mut self) {
        self.reload_dashboard();
        self.dashboard.checks.paused = false;
        if !self.dashboard.checks.active() {
            self.check_all();
        }
        trace(self.startup, "summary-refresh");
    }
    pub fn toggle_overview(&mut self) {
        if self.overview && !self.tabs.is_empty() {
            self.leave_overview();
        } else {
            self.overview = true;
            self.menu = None;
            self.reload_dashboard();
        }
    }
    pub(crate) fn leave_overview(&mut self) {
        if !self.overview {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if self.dashboard.pending_tab == Some(tab.id) || tab.visited == 0 || tab.parked {
            // Same route as clicking the successor explicitly, including its
            // checkout binding, cache budget and saved history selection.
            self.activate_tab(self.active);
        } else {
            // A round trip to the catalog alone must not reset a live review.
            self.overview = false;
            self.menu = None;
            self.dashboard.cancel();
        }
    }
    fn prompt(&mut self, form: Form, w: &mut Window, cx: &mut Context<Self>) {
        let space = self.settings.library.active();
        let first = match &form {
            Form::Rename => space.name.clone(),
            Form::Scan => space
                .clone_dir
                .as_deref()
                .map(|d| d.display().to_string())
                .unwrap_or_default(),
            Form::Create(true) => format!("{} 副本", space.name),
            Form::Organize(p) => space.get(p).map(|r| r.alias.clone()).unwrap_or_default(),
            Form::Group(name) => name.clone(),
            _ => String::new(),
        };
        let group = match &form {
            Form::Organize(p) => space.get(p).map(|r| r.group.clone()).unwrap_or_default(),
            Form::Scan => self.dashboard.selected_group.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let bookmark = if let Form::Organize(path) = &form {
            space
                .get(path)
                .filter(|i| i.pinned)
                .map(|i| if i.bookmark == 0 { 3 } else { i.bookmark })
        } else {
            None
        };
        let primary = TextInput::with_rows(
            form.title(),
            if matches!(&form, Form::Register(_)) {
                4
            } else {
                1
            },
            cx,
        );
        let secondary = TextInput::create("选择或输入分组（可选）", cx);
        primary.update(cx, |s, cx| {
            s.set_value(first, w, cx);
            s.select_all(w, cx);
        });
        secondary.update(cx, |s, cx| s.set_value(group, w, cx));
        if matches!(form, Form::GroupSelection(_) | Form::Related) {
            secondary.focus_handle(cx).focus(w, cx)
        } else if form.title().is_empty() {
            self.focus.focus(w, cx)
        } else {
            primary.focus_handle(cx).focus(w, cx)
        }
        if let Some(p) = self.dashboard.prompt.take() {
            p.request.token.cancel();
        }
        let mut request = Request::default();
        self.next += 1;
        request.generation = self.next;
        self.dashboard.prompt = Some(Prompt {
            form,
            bookmark,
            relink: Default::default(),
            primary,
            secondary,
            error: String::new(),
            roots: vec![],
            registration: None,
            approval: Default::default(),
            linked: vec![],
            selected: HashSet::new(),
            progress: None,
            note: String::new(),
            finished: false,
            nested: false,
            scroll: UniformListScrollHandle::new(),
            request,
        });
        cx.notify();
    }
    pub fn new_space(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.prompt(Form::Create(false), w, cx)
    }
    pub fn organize(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.prompt(Form::Organize(path), w, cx)
    }
    pub fn scan_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.prompt(Form::Scan, w, cx)
    }
    fn dismiss_prompt(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.dashboard.prompt.take() {
            p.request.token.cancel();
        }
        self.focus.focus(w, cx);
        cx.notify()
    }
    fn start_scan(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.dashboard.prompt else {
            return;
        };
        if p.progress.is_some() {
            return;
        }
        let root = PathBuf::from(p.primary.read(cx).content.trim().trim_matches('"'));
        if !root.is_absolute() {
            p.error = "请选择或输入绝对路径".into();
            cx.notify();
            return;
        }
        p.error.clear();
        p.progress = Some((0, 0));
        let nested = p.nested;
        let tx = self.jobs.tx.clone();
        let key = (0, Scope::Summary, p.request.generation);
        self.jobs.run(key, p.request.token.clone(), move |cancel| {
            let scan = catalog::scan(
                &root,
                8,
                nested,
                || cancel.is_cancelled(),
                |n, m| {
                    let _ = tx.try_send(Event(key, Payload::Dashboard(Update::Progress(n, m))));
                },
            )
            .map_err(|e| e.to_string());
            Ok(Payload::Dashboard(Update::Scan(scan)))
        });
        cx.notify();
    }
    fn choose_folder(&self, w: &mut Window, cx: &Context<Self>) {
        let Some(p) = &self.dashboard.prompt else {
            return;
        };
        let field = p.primary.clone();
        let ticket = p.request.generation;
        let picker = rfd::AsyncFileDialog::new()
            .set_title(if matches!(p.form, Form::Relocate(_)) {
                "选择新的工作树根目录"
            } else {
                "选择要扫描的根目录"
            })
            .pick_folder();
        cx.spawn_in(w, async move |this, cx| {
            if let Some(path) = picker.await {
                let _ = cx.update(|w, cx| {
                    let _ = this.update(cx, |s, cx| {
                        if s.dashboard.prompt.as_ref().is_some_and(|p| {
                            p.primary == field
                                && p.request.generation == ticket
                                && !p.finished
                                && p.progress.is_none()
                        }) {
                            field.update(cx, |e, cx| {
                                e.set_value(path.path().to_string_lossy().into_owned(), w, cx)
                            });
                            cx.notify();
                        }
                    });
                });
            }
        })
        .detach();
    }
    fn confirm_prompt(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.dashboard.prompt.as_ref() else {
            return;
        };
        if p.progress.is_some()
            || p.primary.read(cx).is_composing()
            || p.secondary.read(cx).is_composing()
        {
            return;
        }
        let name = p.primary.read(cx).content.to_string();
        let group = p.secondary.read(cx).content.to_string();
        let mut activate = None;
        let mut removed = false;
        let mut reload = false;
        let book = &mut self.settings.library;
        let result = match p.form.clone() {
            Form::Relocate(_) => {
                self.check_relink(w, cx);
                return;
            }
            Form::Create(copy) => {
                if copy && !self.demo_only {
                    // A copy needs its own identities before Catalog::add
                    // clones the original, including in a detached window.
                    book.active_mut()
                        .remember_open_tabs(&self.tabs, self.active);
                }
                book.add(&name, copy).map(|index| activate = Some(index))
            }
            Form::Rename => book.rename(&name),
            Form::RemoveSpace => book.remove_current().map(|_| removed = true),
            Form::Group(old) => book.active_mut().rename_group(&old, &name).map(|new_name| {
                self.dashboard.filter = Filter::Group(new_name.clone());
                self.dashboard.selected_group = Some(new_name);
            }),
            Form::RemoveGroup(old) => book.active_mut().remove_group(&old).map(|()| {
                self.dashboard.filter = Filter::All;
                self.dashboard.selected_group = None;
            }),
            Form::Organize(path) => book.active_mut().file(&path, &name, &group).map(|()| {
                let item = book.active_mut().ensure(&path);
                item.pinned = p.bookmark.is_some();
                item.bookmark = p.bookmark.unwrap_or(0);
            }),
            Form::GroupSelection(paths) => {
                book.active_mut().assign_group(&paths, &group).map(|n| {
                    self.dashboard.picks.clear();
                    self.notice = format!("已更新 {n} 个仓库的分组")
                })
            }
            Form::Related if !p.finished || p.selected.is_empty() => return,
            Form::Forget(path) => {
                book.active_mut().forget(&path);
                self.dashboard.states.remove(&path);
                reload = true;
                self.settings.recent.retain(|p| p != &path);
                if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
                    self.close(i);
                    self.overview = true;
                }
                Ok(())
            }
            Form::Register(_) => {
                self.registration_step(None, w, cx);
                return;
            }
            Form::Scan if !p.finished => {
                self.start_scan(cx);
                return;
            }
            Form::Scan | Form::Related => book
                .active_mut()
                .collect_roots(
                    p.roots
                        .iter()
                        .filter(|path| p.selected.contains(*path))
                        .cloned(),
                    &group,
                )
                .map(|n| {
                    for tab in &mut self.tabs {
                        if !tab.demo && !tab.root_only && p.selected.contains(&tab.path) {
                            tab.root_only = true;
                            if tab.loading && tab.repo.is_none() {
                                tab.suspend_checkout(&self.jobs, String::new());
                                tab.stale = true;
                            }
                        }
                    }
                    self.dashboard.picks.clear();
                    self.notice = format!("已加入 {n} 个仓库，自动跳过重复项");
                    reload = true;
                }),
        };
        if let Err(e) = result {
            if let Some(p) = &mut self.dashboard.prompt {
                p.error = e;
            }
            cx.notify();
            return;
        }
        self.dismiss_prompt(w, cx);
        if let Some(index) = activate {
            self.activate_space(index, w, cx);
        } else if removed {
            self.restore_space(Destination::Overview, w, cx)
        } else {
            if reload {
                self.reload_dashboard();
            }
            self.save();
            cx.notify();
        }
    }
    fn visible_items(&self) -> Arc<[usize]> {
        self.dashboard
            .visible
            .get_or_init(|| self.sorted_items().into())
            .clone()
    }
    fn sorted_items(&self) -> Vec<usize> {
        let d = &self.dashboard;
        let items = &self.settings.library.active().repos;
        let index = self.workspace_index();
        let mut result = items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let state = || d.result(&item.path);
                let include = match &d.filter {
                    Filter::All => true,
                    Filter::Pinned => item.pinned,
                    Filter::Open => index.tab(&item.path).is_some(),
                    Filter::Dirty => state().is_some_and(|s| s.summary.dirty),
                    Filter::Conflict => state().is_some_and(|s| s.summary.conflicts > 0),
                    Filter::Remote => {
                        state().is_some_and(|s| s.summary.ahead > 0 || s.summary.behind > 0)
                    }
                    Filter::Unavailable => d.states.get(&item.path).is_some_and(Result::is_err),
                    Filter::Group(name) => catalog::groups::belongs(&item.group, name),
                };
                if !include {
                    return None;
                }
                if !d.query.is_empty() {
                    let contains = |text: &str| text.to_lowercase().contains(&d.query);
                    if !contains(&item.title())
                        && !contains(&item.path.to_string_lossy())
                        && !contains(&item.group)
                        && !state()
                            .and_then(|r| r.summary.branch.as_deref())
                            .is_some_and(contains)
                    {
                        return None;
                    }
                }
                Some(i)
            })
            .collect::<Vec<_>>();
        result.sort_by_cached_key(|&i| {
            let item = &items[i];
            let (rank, key) = match d.sort {
                Sort::Name => (0, String::new()),
                Sort::Recent => (index.rank(&item.path), String::new()),
                Sort::Group => (0, item.group.to_lowercase()),
                Sort::Branch => (
                    0,
                    d.result(&item.path)
                        .and_then(|s| s.summary.branch.as_deref())
                        .unwrap_or("")
                        .to_lowercase(),
                ),
            };
            (!item.pinned, rank, key, item.title().to_lowercase())
        });
        result
    }
    pub fn dashboard_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = e.keystroke.key.as_str();
        if let Some(p) = &self.dashboard.prompt {
            match key {
                "escape" => self.dismiss_prompt(w, cx),
                "enter" if matches!(p.form, Form::Register(_)) => {
                    if !e.is_held && p.approval.accepts_enter(p.finished, e.keystroke.modifiers) {
                        self.confirm_prompt(w, cx);
                    }
                }
                "enter"
                    if !e.is_held
                        && !(matches!(p.form, Form::Relocate(_)) && p.finished)
                        && !matches!(
                            p.form,
                            Form::RemoveSpace | Form::RemoveGroup(_) | Form::Forget(_)
                        ) =>
                {
                    self.confirm_prompt(w, cx)
                }
                "tab" if matches!(p.form, Form::Organize(_) | Form::Scan) => {
                    if p.primary.focus_handle(cx).is_focused(w) {
                        p.secondary.focus_handle(cx).focus(w, cx)
                    } else {
                        p.primary.focus_handle(cx).focus(w, cx)
                    }
                }
                _ => {}
            }
            return true;
        }
        if !self.overview && !self.tabs.is_empty() {
            return false;
        }
        let typing = self.dashboard.input.focus_handle(cx).is_focused(w);
        if typing && self.dashboard.input.read(cx).is_composing() {
            return true;
        }
        match (e.keystroke.modifiers.control, key) {
            (true, "a") if !typing => {
                self.pick_all(w, cx);
                return true;
            }
            (false, "escape") if self.dashboard.picks.enabled => self.dashboard.picks.clear(),
            (false, "space") if self.dashboard.picks.enabled && !typing => {
                let visible = self.visible_items();
                if let Some(i) = visible.get(self.dashboard.selected) {
                    let path = self.settings.library.active().repos[*i].path.clone();
                    self.pick_repo(&path, e.keystroke.modifiers.shift, w, cx);
                }
            }
            (false, "enter") if self.dashboard.picks.enabled && !typing => {
                if !e.is_held {
                    self.picked_open(w, cx)
                }
            }
            (true, "f") => self.dashboard.input.focus_handle(cx).focus(w, cx),
            (true, "n") => self.new_space(w, cx),
            (_, "f5") => self.dashboard_refresh(),
            (false, "escape") if !self.dashboard.query.is_empty() => {
                self.dashboard.input.update(cx, |s, cx| s.reset(w, cx));
            }
            (false, "escape") if self.overview && !self.tabs.is_empty() => {
                // Do not let the repository's Escape handler clear a history
                // filter while dismissing the overview.
                if !e.is_held {
                    self.leave_overview();
                    self.focus.focus(w, cx);
                }
            }
            (false, "up" | "down" | "enter") => {
                let visible = self.visible_items();
                if visible.is_empty() {
                    return true;
                }
                self.dashboard.selected = self.dashboard.selected.min(visible.len() - 1);
                match key {
                    "enter" => {
                        let path = self.settings.library.active().repos
                            [visible[self.dashboard.selected]]
                            .path
                            .clone();
                        self.open(path);
                        self.focus.focus(w, cx);
                    }
                    "up" => self.dashboard.selected = self.dashboard.selected.saturating_sub(1),
                    _ => {
                        self.dashboard.selected =
                            (self.dashboard.selected + 1).min(visible.len() - 1)
                    }
                }
                self.dashboard
                    .scroll
                    .scroll_to_item(self.dashboard.selected, ScrollStrategy::Nearest)
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}

#[path = "dashboard_view.rs"]
mod view;

#[path = "welcome.rs"]
mod welcome;
