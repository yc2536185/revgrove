//! Repository-wide navigation with worktree-specific status. Loading one
//! manager page never starts a history load for a different checkout.
use super::*;
use crate::{
    glyph::{Glyph, glyph},
    plans::{Intent, Start},
    ui::*,
};
use revgrove_git::{CancelToken, RefKind, Summary};
use revgrove_operations::{
    BranchDirectory, FlagList, Operations, StashAction, StashEntry,
    sequence::{self, Action},
};
use std::cell::OnceCell;
#[path = "hub_branches.rs"]
mod branches;
#[path = "hub_distance.rs"]
mod distance;
#[path = "hub_gitflow.rs"]
mod gitflow;
#[path = "hub_maintenance.rs"]
mod maintenance;
#[path = "open_worktree.rs"]
mod open_worktree;
#[path = "hub_reveal.rs"]
mod reveal;
#[path = "hub_tree.rs"]
mod tree;
use branches::{Links, Picks, ScopeFilter};
pub(crate) use open_worktree::TreeList;
use revgrove_operations::gitflow::FlowState;
use tree::{TreeChecks, TreeOrder, TreeStatus};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Trees,
    Branches,
    Tags,
    Stashes,
    Index,
    Flow,
    State,
    Objects,
}
impl Page {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trees => "工作树",
            Self::Branches => "分支",
            Self::Tags => "标签",
            Self::Stashes => "储藏",
            Self::Index => "索引标记",
            Self::Flow => "Git Flow",
            Self::State => "当前操作",
            Self::Objects => "对象统计与提交图缓存",
        }
    }
    fn id(self) -> &'static str {
        match self {
            Self::Trees => "hub-trees",
            Self::Branches => "hub-branches",
            Self::Tags => "hub-tags",
            Self::Stashes => "hub-stashes",
            Self::Index => "hub-index",
            Self::Flow => "hub-flow",
            Self::State => "hub-state",
            Self::Objects => "hub-objects",
        }
    }
    fn symbol(self) -> Glyph {
        match self {
            Self::Trees => Glyph::Worktree,
            Self::Branches => Glyph::Branch,
            Self::Tags => Glyph::Tag,
            Self::Stashes => Glyph::Stash,
            Self::Index => Glyph::Filter,
            Self::Flow => Glyph::Split,
            Self::State => Glyph::Merge,
            Self::Objects => Glyph::Layers,
        }
    }
}
pub enum Data {
    Trees(TreeList),
    Ref(
        sidebar::TopologyRead,
        sidebar::Topology,
        Option<BranchDirectory>,
    ),
    OpenTree(Box<Repository>, worker::Key, u64),
    Stashes(Vec<StashEntry>),
    Index(FlagList),
    Flow(Arc<FlowState>),
    Objects(Arc<revgrove_git::ObjectReport>),
    ReviewFlag(usize, Result<String, String>),
    State(Box<sequence::State>, Vec<PathBuf>),
    Status(usize, TreeStatus),
}
pub enum Target {
    Tree(PathBuf),
    NoTree,
    Reference(String),
    IndexPath(PathBuf),
}
pub struct Hub {
    target: Option<Target>,
    tab: u64,
    source: Repository,
    page: Page,
    request: Request,
    trees: Arc<TreeList>,
    references: Arc<Vec<Ref>>,
    links: Links,
    distances: distance::Distances,
    scope: ScopeFilter,
    visible: OnceCell<Arc<[usize]>>,
    picks: Option<Picks>,
    pick_counts: OnceCell<(usize, usize)>,
    compare_picker: Option<history::ReferencePicker>,
    upstream_notice: Option<&'static str>,
    flags: FlagList,
    flow: Option<Arc<FlowState>>,
    objects: Option<Arc<revgrove_git::ObjectReport>>,
    flow_edit: Option<gitflow::Editor>,
    reviewed: Option<(usize, Result<String, String>)>,
    reviewing: bool,
    stashes: Vec<StashEntry>,
    statuses: TreeChecks,
    tree_order: TreeOrder,
    last_tree_click: Option<view::Detail>,
    last_branch_click: Option<view::Detail>,
    tree_reveal: Option<view::Reveal>,
    state: Option<sequence::State>,
    undoable: Vec<PathBuf>,
    selected: usize,
    selection_revision: u64,
    rows_revision: u64,
    loading: bool,
    error: String,
    filter: String,
    // The graph supplies a commit ID. Names, notes and checkout paths that
    // happen to contain that ID must not become switch candidates.
    exact_tip: bool,
    query: Entity<TextInput>,
    scroll: UniformListScrollHandle,
}
impl Drop for Hub {
    fn drop(&mut self) {
        self.request.token.cancel()
    }
}
// A mapping check may take place between two loads. Use the same counter
// for all three jobs, including when a new manager replaces the current one.
fn renew_request(request: &mut Request, next: &mut u64) {
    *next = (*next).max(request.generation) + 1;
    request.next();
    request.generation = *next;
}

fn current_reply(request: &Request, tab: u64, key: worker::Key, generation: u64) -> bool {
    tab == key.0
        && request.generation == generation
        && key.2 == generation
        && !request.token.is_cancelled()
}

impl Hub {
    pub(crate) fn cancel_branch_click(&mut self) {
        self.last_branch_click = None;
    }

    fn select(&mut self, position: usize) {
        if self.selected != position {
            self.upstream_notice = None;
            self.selected = position;
            self.selection_revision += 1;
        }
    }

    fn has_checkout(&self, tab: &Tab) -> bool {
        self.tab == tab.id && tab.repo.as_ref() == Some(&self.source)
    }
    fn has_source(&self, tab: &Tab) -> bool {
        self.has_checkout(tab)
            && (!matches!(self.page, Page::Branches | Page::Tags)
                || Arc::ptr_eq(&self.references, &tab.refs))
    }

    fn indexes(&self) -> Arc<[usize]> {
        self.visible.get_or_init(|| self.rows().into()).clone()
    }
    fn rows(&self) -> Vec<usize> {
        let matches =
            |text: &str| self.filter.is_empty() || text.to_lowercase().contains(&self.filter);
        match self.page {
            Page::Flow | Page::Objects => vec![],
            Page::Trees => {
                self.statuses
                    .rows(&self.trees, self.scope, self.tree_order, &self.filter)
            }
            Page::Branches | Page::Tags => self
                .references
                .iter()
                .enumerate()
                .filter(|(_, r)| {
                    if self.exact_tip && r.id != self.filter {
                        return false;
                    }
                    (r.kind == RefKind::Tag) == (self.page == Page::Tags)
                        && self.links.matches(self.scope, r)
                        && (matches(&r.name)
                            || matches(&r.id)
                            || matches(&r.full_name)
                            || r.upstream.as_deref().is_some_and(matches)
                            || self.links.note(r).is_some_and(matches)
                            || (r.kind == RefKind::Local
                                && self
                                    .links
                                    .occupied(&r.name)
                                    .and_then(|idx| self.trees.get(idx))
                                    .is_some_and(|t| matches(&t.path.to_string_lossy()))))
                })
                .map(|(i, _)| i)
                .collect(),
            Page::Stashes => self
                .stashes
                .iter()
                .enumerate()
                .filter(|(_, e)| matches(&e.message) || matches(&e.selector) || matches(&e.oid))
                .map(|(i, _)| i)
                .collect(),
            Page::Index => self
                .flags
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    self.scope.flag(entry.flag)
                        && (matches(&entry.path.to_string_lossy())
                            || matches(entry.flag.label())
                            || matches(&entry.object))
                })
                .map(|(i, _)| i)
                .collect(),
            Page::State => self
                .state
                .iter()
                .flat_map(|s| s.conflicts.iter().enumerate())
                .filter(|(_, entry)| matches(&entry.path.to_string_lossy()))
                .map(|(i, _)| i)
                .collect(),
        }
    }
    fn load(&mut self, jobs: &Jobs, tab: &Tab, next: &mut u64) {
        let repo = self.source.clone();
        let read = tab.topology_read();
        self.distances.reset();
        renew_request(&mut self.request, next);
        self.visible.take();
        self.picks = None;
        self.pick_counts.take();
        self.compare_picker = None;
        self.upstream_notice = None;
        self.tree_reveal = None;
        self.flow = None;
        self.objects = None;
        self.flow_edit = None;
        self.reviewed = None;
        self.reviewing = false;
        self.error.clear();
        self.loading = true;
        let page = self.page;
        let id = self.request.generation;
        jobs.run(
            (self.tab, Scope::Load, id),
            self.request.token.clone(),
            move |c| {
                let ops = Operations::new(&repo, c);
                let fetch = || -> revgrove_git::Result<Data> {
                    Ok(match page {
                        Page::Trees => {
                            Data::Trees(TreeList::load(&repo, c)?.bind_writes(&repo, c, true))
                        }
                        Page::Branches | Page::Tags => Data::Ref(
                            read,
                            sidebar::Topology::load(&repo, c)?,
                            if page == Page::Branches {
                                ops.branch_directory().ok()
                            } else {
                                None
                            },
                        ),
                        Page::Stashes => Data::Stashes(ops.stashes_with_recovery()?),
                        Page::Index => Data::Index(ops.index_flags()?),
                        Page::Flow => Data::Flow(Arc::new(ops.gitflow_state()?)),
                        Page::Objects => Data::Objects(Arc::new(repo.object_report(c)?)),
                        Page::State => Data::State(
                            Box::new(ops.sequence_state()?),
                            ops.undoable_resolutions().unwrap_or_default(),
                        ),
                    })
                };
                Ok(Payload::Hub(
                    id,
                    fetch().map(Box::new).map_err(|e| e.to_string()),
                ))
            },
        );
    }
    fn queue_tree_checks(&mut self, jobs: &Jobs) {
        if self.statuses.checked() == self.trees.len() {
            return;
        }
        let selected = self.indexes().get(self.selected).copied();
        let id = self.request.generation;
        while let Some(index) = self.statuses.take(selected, &self.request.token) {
            let listed = self.trees.clone();
            let owner = self.source.common_dir.clone();
            jobs.run(
                (self.tab, Scope::Summary, id),
                self.request.token.clone(),
                move |cancel| {
                    let status = TreeStatus::read(&listed, index, &owner, cancel);
                    Ok(Payload::Hub(id, Ok(Box::new(Data::Status(index, status)))))
                },
            );
        }
    }
}
impl Shell {
    fn review_index_flag(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(h) = self
            .hub
            .as_mut()
            .filter(|h| h.page == Page::Index && !h.loading && !h.reviewing)
        else {
            return;
        };
        let Some(entry) = h
            .flags
            .entries
            .get(index)
            .filter(|entry| entry.regular())
            .cloned()
        else {
            return;
        };
        let Some(repo) = self
            .tabs
            .get(self.active)
            .filter(|tab| tab.id == h.tab)
            .and_then(|tab| tab.repo.clone())
        else {
            return;
        };
        h.reviewing = true;
        h.reviewed = None;
        let id = h.request.generation;
        self.jobs.run(
            (h.tab, Scope::Summary, id),
            h.request.token.clone(),
            move |token| {
                let result = Operations::new(&repo, token)
                    .review_flag(&entry)
                    .map_err(|e| e.to_string());
                Ok(Payload::Hub(
                    id,
                    Ok(Box::new(Data::ReviewFlag(index, result))),
                ))
            },
        );
        cx.notify()
    }
    fn open_hub_tree(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(h) = self.hub.as_mut().filter(|h| !h.loading) else {
            return;
        };
        if h.page == Page::Trees && h.indexes().get(h.selected) != Some(&index) {
            return;
        }
        let Some(expected) = h.trees.get(index).cloned() else {
            return;
        };
        if !h.tree_status(index).can_open(&expected) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| h.has_source(t)) else {
            return;
        };
        let owner = tab.key(Scope::Load);
        let selection = h.selection_revision;
        let repo = h.source.clone();
        let listed = h.trees.clone();
        if h.page == Page::Trees {
            // F5 may replace verification before the worker responds.
            h.target = Some(Target::Tree(expected.path.clone()));
        }
        renew_request(&mut h.request, &mut self.next);
        let generation = h.request.generation;
        h.loading = true;
        self.focus.focus(w, cx);
        self.jobs.run(
            (h.tab, Scope::Summary, generation),
            h.request.token.clone(),
            move |cancel| {
                let checked = listed
                    .verify_open(&repo, &expected, cancel)
                    .map(|actual| Box::new(Data::OpenTree(Box::new(actual), owner, selection)));
                Ok(Payload::Hub(generation, checked))
            },
        );
        cx.notify()
    }
    pub fn open_hub(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview || self.actions.busy || self.plan.is_some() {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = t.repo.clone() else { return };
        self.menu = None;
        self.actions.page = None;
        let search = TextInput::create(
            match page {
                Page::Branches => "搜索分支、说明、上游或路径",
                Page::Trees => "搜索路径、分支、锁定原因或提交",
                Page::Index => "搜索路径、标记或暂存对象",
                _ => "按名称、路径或提交 ID 筛选",
            },
            cx,
        );
        let tab = t.id;
        let subscription = cx.observe(&search, |s, input, cx| {
            let Some(h) = &mut s.hub else { return };
            if h.query != input || input.read(cx).is_composing() {
                return;
            }
            let filter = input.read(cx).content.trim().to_lowercase();
            if filter != h.filter {
                h.filter = filter;
                h.exact_tip = false;
                h.reset_rows();
                cx.notify();
            }
        });
        subscription.detach();
        self.hub = Some(Hub {
            target: None,
            tab,
            source: repo,
            page,
            trees: Arc::default(),
            references: Arc::default(),
            links: Links::default(),
            distances: distance::Distances::default(),
            scope: ScopeFilter::All,
            visible: OnceCell::new(),
            picks: None,
            pick_counts: OnceCell::new(),
            compare_picker: None,
            upstream_notice: None,
            flags: FlagList::default(),
            flow: None,
            objects: None,
            flow_edit: None,
            reviewed: None,
            reviewing: false,
            stashes: vec![],
            state: None,
            undoable: vec![],
            statuses: TreeChecks::default(),
            tree_order: TreeOrder::default(),
            last_tree_click: None,
            last_branch_click: None,
            tree_reveal: None,
            loading: true,
            selected: 0,
            selection_revision: 0,
            rows_revision: 0,
            error: String::new(),
            filter: String::new(),
            exact_tip: false,
            query: search,
            scroll: UniformListScrollHandle::new(),
            request: Request::default(),
        });
        self.hub
            .as_mut()
            .unwrap()
            .load(&self.jobs, t, &mut self.next);
        self.focus.focus(w, cx);
        cx.notify();
    }
    /// Keep the normal branch actions, occupancy checks and selection guards.
    /// The user can clear the visible commit filter to see all branches again.
    pub(crate) fn open_matching_local_branches(
        &mut self,
        oid: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_hub(Page::Branches, w, cx);
        if let Some(h) = self.hub.as_mut().filter(|h| h.page == Page::Branches) {
            h.scope = ScopeFilter::Local;
            h.filter = oid.to_owned();
            h.exact_tip = true;
            h.query
                .update(cx, |input, cx| input.set_value(oid.to_owned(), w, cx));
            h.reset_rows();
            self.notice = "该提交对应多个本地分支，请双击要切换的分支".into();
            cx.notify();
        }
    }

    pub fn open_hub_target(
        &mut self,
        page: Page,
        target: Target,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_hub(page, w, cx);
        if let Some(h) = &mut self.hub {
            h.target = Some(target)
        }
    }
    pub fn reload_hub(&mut self) {
        if let Some(h) = self.hub.as_mut()
            && let Some(tab) = self.tabs.get(self.active).filter(|t| t.id == h.tab)
            && let Some(repo) = tab.repo.as_ref()
        {
            if h.page == Page::Trees {
                h.remember_tree_selection();
            } else {
                h.target = if h.error.is_empty() {
                    h.current_target()
                } else {
                    None
                };
            }
            h.source = repo.clone();
            h.load(&self.jobs, tab, &mut self.next);
        }
    }
    pub fn hub_event(
        &mut self,
        key: worker::Key,
        generation: u64,
        data: Result<Box<Data>, String>,
    ) -> bool {
        let Some(h) = self
            .hub
            .as_mut()
            .filter(|h| current_reply(&h.request, h.tab, key, generation))
        else {
            return false;
        };
        let Some(t) = self.tabs.get_mut(self.active).filter(|t| t.id == h.tab) else {
            return false;
        };
        h.loading = false;
        if matches!(h.page, Page::Trees | Page::Branches | Page::Tags) && !h.has_checkout(t) {
            h.request.token.cancel();
            h.error = "当前检出已变化，请按 F5 重新加载列表".into();
            return true;
        }
        if !matches!(&data, Ok(event) if matches!(event.as_ref(), Data::Status(..))) {
            h.visible.take();
        }
        let mut topology = None;
        match data {
            Ok(data) => match *data {
                Data::Trees(trees) => {
                    t.trees = Arc::new(trees);
                    h.trees = t.trees.clone();
                    t.outline(&self.jobs);
                    h.statuses = TreeChecks::new(h.trees.len());
                    h.restore_tree_selection();
                    h.queue_tree_checks(&self.jobs);
                    trace(self.startup, "trees-ready");
                    return true;
                }
                Data::OpenTree(verified, owner, selection) => {
                    if owner != t.key(Scope::Load) || selection != h.selection_revision {
                        h.error = "选择或检出已变化，请按 F5 重新加载工作树".into();
                        return true;
                    }
                    self.hub = None;
                    self.activate_verified_tree(*verified);
                    return true;
                }
                Data::Ref(read, snapshot, directory) => {
                    if !read.current(t) || !matches!(h.page, Page::Branches | Page::Tags) {
                        h.error = "引用列表已更新，请按 F5 重新读取".into();
                        trace(self.startup, "manager-topology-stale");
                        return true;
                    }
                    h.links = Links::new(&snapshot.trees, directory);
                    h.trees = snapshot.trees.clone();
                    h.references = snapshot.refs.clone();
                    topology = Some((read, snapshot));
                }
                Data::Stashes(entries) => {
                    h.stashes = entries;
                    trace(self.startup, "stashes-ready")
                }
                Data::Index(flags) => {
                    h.flags = flags;
                    trace(self.startup, "index-flags-ready");
                }
                Data::Flow(state) => {
                    h.flow = Some(state);
                    trace(self.startup, "gitflow-ready");
                }
                Data::Objects(stats) => {
                    h.objects = Some(stats);
                    trace(self.startup, "object-report-ready");
                }
                Data::ReviewFlag(i, result) => {
                    h.reviewing = false;
                    trace(
                        self.startup,
                        if result.is_ok() {
                            "index-review-ready"
                        } else {
                            "index-review-error"
                        },
                    );
                    h.reviewed = Some((i, result));
                    return true;
                }
                Data::State(state, undoable) => {
                    h.undoable = undoable;
                    h.state = Some(*state);
                    trace(self.startup, "sequence-ready")
                }
                Data::Status(i, result) => {
                    if !h.statuses.record(i, result) {
                        return false;
                    }
                    h.queue_tree_checks(&self.jobs);
                    if !h.tree_order.needs_status(h.scope) {
                        if h.indexes().get(h.selected) == Some(&i) {
                            trace(self.startup, "tree-detail-ready");
                        }
                        return true;
                    }
                    if h.waiting_for_trees() {
                        return true;
                    }
                    h.visible.take();
                    trace(
                        self.startup,
                        if h.scope.uses_tree_status() {
                            "tree-filter-ready"
                        } else {
                            "tree-sort-ready"
                        },
                    );
                }
            },
            Err(e) => h.error = e,
        }
        if h.page == Page::Trees {
            h.restore_tree_selection();
            return true;
        }
        let visible = h.indexes();
        if let Some(target) = h.target.take() {
            let found = visible.iter().position(|i| match &target {
                Target::NoTree | Target::Tree(_) => false,
                Target::Reference(name) => {
                    h.references.get(*i).is_some_and(|r| r.full_name == *name)
                }
                Target::IndexPath(path) => h
                    .flags
                    .entries
                    .get(*i)
                    .is_some_and(|entry| entry.path == *path),
            });
            if let Some(row) = found {
                h.select(row);
                h.scroll.scroll_to_item_strict(row, ScrollStrategy::Center);
            } else if h.error.is_empty() {
                h.error = "目标已改变或消失，请刷新后重新选择".into()
            }
        }
        h.select(h.selected.min(visible.len().saturating_sub(1)));
        if let Some((read, snapshot)) = topology {
            self.publish_topology(self.active, read, snapshot);
            trace(self.startup, "refs-ready");
        }
        true
    }
    pub fn close_hub(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.hub = None;
        self.focus.focus(w, cx);
        cx.notify()
    }
    pub(crate) fn comparison_ref_slot(&mut self) -> Option<&mut Option<history::ReferencePicker>> {
        let active = self.tabs.get(self.active)?.id;
        let h = self
            .hub
            .as_mut()
            .filter(|h| h.tab == active && matches!(h.page, Page::Branches | Page::Tags))?;
        Some(&mut h.compare_picker)
    }
    pub fn hub_keys(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self
            .hub
            .as_ref()
            .is_some_and(|h| h.compare_picker.is_some())
        {
            self.history_ref_key(e, w, cx);
            return true;
        }
        let Some(h) = &mut self.hub else { return false };
        if h.query.read(cx).is_composing() || self.actions.busy {
            return true;
        }
        if h.page == Page::Flow {
            self.gitflow_keys(e, w, cx);
            return true;
        }
        if h.page == Page::Objects {
            match e.keystroke.key.as_str() {
                "escape" => self.close_hub(w, cx),
                "f5" => self.reload_hub(),
                _ => return true,
            }
            cx.notify();
            return true;
        }
        let key = e.keystroke.key.as_str();
        let tree_navigation = h.page == Page::Trees
            && matches!(key, "up" | "down" | "pageup" | "pagedown" | "home" | "end");
        if (tree_navigation || key == "enter" || (key == "space" && h.picks.is_some()))
            && (self.plan.is_some()
                || (h.picks.is_some() && self.actions.readonly)
                || !self
                    .tabs
                    .get(self.active)
                    .is_some_and(|t| h.rows_ready(t, cx)))
        {
            return true;
        }
        match key {
            "escape" if h.picks.is_some() => h.set_batch(false),
            "escape" => self.close_hub(w, cx),
            "f5" => self.reload_hub(),
            "f" if e.keystroke.modifiers.control => h.query.focus_handle(cx).focus(w, cx),
            "space" if h.picks.is_some() && !h.query.focus_handle(cx).is_focused(w) => {
                if let Some(index) = h.indexes().get(h.selected) {
                    h.toggle_pick(*index)
                }
            }
            "up" | "down" | "pageup" | "pagedown" | "home" | "end" => {
                let count = h.indexes().len();
                if count == 0 {
                    return true;
                }
                let last = count - 1;
                let position = match key {
                    "down" | "pagedown" if h.selected >= count => 0,
                    "up" => h.selected.saturating_sub(1),
                    "down" => (h.selected + 1).min(last),
                    "pageup" => h.selected.saturating_sub(8),
                    "pagedown" => (h.selected + 8).min(last),
                    "home" => 0,
                    _ => last,
                };
                h.select(position);
                h.scroll.scroll_to_item(h.selected, ScrollStrategy::Nearest);
            }
            "enter" => {
                let Some(index) = h.indexes().get(h.selected).copied() else {
                    return true;
                };
                if h.picks.is_some() {
                    h.toggle_pick(index);
                } else if h.page == Page::Trees {
                    self.open_hub_tree(index, w, cx);
                } else if h.page == Page::Index {
                    self.review_index_flag(index, cx);
                } else if matches!(h.page, Page::Branches | Page::Tags) {
                    let oid = h.references[index].id.clone();
                    self.close_hub(w, cx);
                    self.jump(&oid, w, cx);
                } else if h.page == Page::State
                    && let Some(path) = h
                        .state
                        .as_ref()
                        .and_then(|state| state.conflicts.get(index))
                        .map(|e| e.path.clone())
                {
                    self.inspect_conflict(path, w, cx)
                }
            }
            _ => {}
        }
        cx.notify();
        true
    }
    pub fn compare_oid(
        &mut self,
        a: String,
        b: String,
        title: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if !tab.begin_snapshot(a, b, title, &self.jobs) {
            return;
        }
        self.close_hub(w, cx);
        trace(self.startup, "compare-snapshots");
    }
    pub fn ui_compare_head(
        &mut self,
        id: String,
        description: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(head) = self
            .tabs
            .get(self.active)
            .and_then(|t| t.repo.as_ref())
            .and_then(|r| r.head.clone())
        else {
            return;
        };
        self.compare_oid(head, id, format!("当前 HEAD → {description}"), w, cx);
    }
}

#[path = "hub_view.rs"]
mod view;
