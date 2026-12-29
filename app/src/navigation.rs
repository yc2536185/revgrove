//! Desktop commands share a route across keyboard, palette and context menus.
use super::*;
use crate::{
    glyph::{Glyph, draw, glyph},
    hub::Page,
    ui::*,
};
use std::collections::HashSet;

#[path = "palette_changes.rs"]
mod changes;
#[path = "palette_closed.rs"]
mod closed;
#[path = "palette_files.rs"]
mod files;
#[path = "desktop_keys.rs"]
mod shortcuts;
#[path = "palette_spaces.rs"]
mod spaces;
#[path = "tab_strip.rs"]
mod strip;
pub(crate) use strip::Strip;

#[derive(Default)]
pub(crate) struct Navigation {
    pub tab_menu: Option<(u64, Point<Pixels>)>,
    pub palette: Option<Palette>,
    pub zen: bool,
    pub compact: bool,
    pub width: f32,
    pub panels: layout::Panels,
    pub folder_requests: crate::programs::FolderRequests,
}
pub(crate) struct Palette {
    input: Entity<TextInput>,
    query: String,
    entries: Vec<Entry>,
    files: Option<files::Lookup>,
    selected: usize,
    scroll: UniformListScrollHandle,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Overview,
    Open,
    Scan,
    Space,
    Refresh,
    ToggleTheme,
    FontMore,
    FontLess,
    FontDefault,
    Legibility,
    CustomTools,
    ToggleTimeline,
    GraphOptions,
    ImportSpace,
    ExportSpace,
    SettingsPage,
    RepositorySettings,
    Modules,
    Lfs,
    Shortcuts,
    NewTab,
    ManageSpaces,
    TransferTab,
    CloneRepo,
    QuitWindow,
    ShowDrafts,
    BranchHere,
    TagHere,
    Activity,
    Sidebar,
    Files,
    Zen,
    Full,
    Reopen,
    ClosedTabs,
    RecentTab,
    MoveTabLeft,
    MoveTabRight,
    Close,
    History,
    HistoryFocus,
    Changes,
    Terminal,
    Explorer,
    FolderEditor,
    IndependentWindow,
    ReadOnlyWindow,
    OpenSnapshot,
    FindFile,
    FindChanges,
    CopyPath,
    Git,
    Fetch,
    Pull,
    Push,
    Branch,
    AddTree,
    Commit,
    Amend,
    Stash,
    Trees,
    Branches,
    Tags,
    Stashes,
    State,
    Edit,
    Find,
    FindDiff,
    GoLine,
    Split,
    Palette,
}

impl Command {
    // The selected catalog row and the last active checkout are independent.
    // Only application commands and explicit transitions to a tab belong here.
    fn allowed_in_overview(self) -> bool {
        use Command::*;
        matches!(
            self,
            Overview
                | Open
                | Scan
                | Space
                | Refresh
                | ToggleTheme
                | FontMore
                | FontLess
                | FontDefault
                | Legibility
                | CustomTools
                | ToggleTimeline
                | GraphOptions
                | ImportSpace
                | ExportSpace
                | SettingsPage
                | Shortcuts
                | NewTab
                | ManageSpaces
                | CloneRepo
                | QuitWindow
                | ShowDrafts
                | Activity
                | Full
                | Reopen
                | ClosedTabs
                | Close
                | History
                | Changes
                | Terminal
                | Palette
        )
    }
}

#[derive(Clone)]
enum Route {
    Run(Command),
    Tab(u64),
    SpaceTab(std::sync::Arc<spaces::Choice>),
    Closed(u64),
    Space(usize),
    Open(PathBuf),
    Commit(String),
    ResolveId(worker::Key, String),
    File(files::Choice),
    Change(changes::Choice),
}
#[derive(Clone)]
struct Entry {
    label: String,
    detail: String,
    hint: String,
    symbol: Glyph,
    route: Route,
}
fn palette_prefix(query: &str) -> Option<char> {
    query
        .trim_start()
        .chars()
        .next()
        .filter(|ch| matches!(ch, '>' | '@' | '#' | ':' | '/'))
}

// The shortcut or ordinal always belongs to the real tab, not a filtered row.
fn tab_hint(index: usize, tabs_only: bool, classic_active: Option<usize>) -> Option<String> {
    if tabs_only {
        Some(format!("第 {} 项", index + 1))
    } else if classic_active == Some(index) {
        None
    } else if index < 9 && !(index < 3 && classic_active.is_some()) {
        Some(format!("Ctrl+{}", index + 1))
    } else {
        Some("标签".into())
    }
}

fn options() -> &'static [(Command, &'static str, &'static str, Glyph)] {
    use Command::*;
    &[
        (
            RepositorySettings,
            "仓库设置 · 提交身份与本地忽略",
            "",
            Glyph::Settings,
        ),
        (Modules, "子模块", "", Glyph::Worktree),
        (Lfs, "Git LFS 大文件管理", "", Glyph::Layers),
        (
            ImportSpace,
            "导入工作空间 · SourceGit 配置",
            "",
            Glyph::Fetch,
        ),
        (ExportSpace, "导出工作空间", "", Glyph::Push),
        (Open, "打开本地仓库", "Ctrl+O", Glyph::Folder),
        (NewTab, "选择其他仓库", "Ctrl+T", Glyph::Add),
        (RecentTab, "切回最近访问的标签", "Ctrl+K", Glyph::Clock),
        (MoveTabLeft, "向左移动当前标签", "Ctrl+Alt+←", Glyph::Back),
        (
            MoveTabRight,
            "向右移动当前标签",
            "Ctrl+Alt+→",
            Glyph::Forward,
        ),
        (ManageSpaces, "管理工作空间", "Ctrl+Alt+P", Glyph::Layers),
        (
            TransferTab,
            "将当前标签移到其他工作空间…",
            "",
            Glyph::Forward,
        ),
        (CloneRepo, "克隆仓库…", "Ctrl+R", Glyph::Fetch),
        (QuitWindow, "关闭窗口", "Ctrl+Q", Glyph::Close),
        (ShowDrafts, "查看会话提交草稿", "", Glyph::Edit),
        (BranchHere, "从选定提交创建分支…", "", Glyph::Branch),
        (TagHere, "从选定提交创建标签…", "", Glyph::Tag),
        (Overview, "仓库总览", "Ctrl+Home", Glyph::Overview),
        (Scan, "扫描目录并导入仓库", "Ctrl+Shift+O", Glyph::Search),
        (Space, "新建工作空间", "Ctrl+N", Glyph::Layers),
        (Reopen, "重新打开关闭的标签", "Ctrl+Shift+T", Glyph::Clock),
        (ClosedTabs, "浏览最近关闭的标签", "", Glyph::Clock),
        (Close, "关闭当前标签", "Ctrl+W", Glyph::Close),
        (Refresh, "刷新", "F5", Glyph::Refresh),
        (SettingsPage, "设置与 Git 程序", "Ctrl+,", Glyph::Settings),
        (Shortcuts, "键盘快捷键", "", Glyph::Command),
        (Activity, "操作记录与 Git 命令耗时", "Ctrl+J", Glyph::Clock),
        (Edit, "仓库分组与显示名称", "", Glyph::Edit),
        (History, "提交历史", "Alt+1", Glyph::History),
        (
            HistoryFocus,
            "收起或恢复历史详情",
            "Ctrl+Shift+J",
            Glyph::History,
        ),
        (Changes, "本地修改", "Alt+2", Glyph::Changes),
        (Trees, "工作树管理", "Alt+3", Glyph::Worktree),
        (Branches, "分支管理", "Alt+4", Glyph::Branch),
        (Tags, "标签管理", "Alt+5", Glyph::Tag),
        (Stashes, "储藏列表", "Alt+6", Glyph::Stash),
        (State, "当前操作与冲突", "Alt+7", Glyph::Merge),
        (Find, "搜索提交历史", "Ctrl+F", Glyph::Search),
        (FindDiff, "查找差异文本", "Ctrl+Shift+F", Glyph::Search),
        (FindFile, "快速查找仓库文件", "Ctrl+Shift+L", Glyph::File),
        (FindChanges, "查找本地变更文件", "//", Glyph::Changes),
        (GoLine, "转到行号或字节位置", "Ctrl+G", Glyph::Forward),
        (Split, "切换单栏与双栏", "", Glyph::Split),
        (Git, "Git 操作", "", Glyph::Command),
        (Branch, "创建本地分支", "", Glyph::Branch),
        (AddTree, "添加工作树", "", Glyph::Worktree),
        (Commit, "提交已暂存的修改", "Ctrl+Enter", Glyph::Check),
        (Amend, "修改最后一次提交", "", Glyph::Edit),
        (Stash, "储藏本地修改", "", Glyph::Stash),
        (Fetch, "获取远程更新", "", Glyph::Fetch),
        (Pull, "仅快进拉取", "", Glyph::Pull),
        (Push, "推送到上游", "", Glyph::Push),
        (CopyPath, "复制仓库路径", "", Glyph::Copy),
        (Terminal, "在此打开终端", "Ctrl+\u{60}", Glyph::Terminal),
        (Explorer, "在资源管理器中定位", "Ctrl+E", Glyph::Folder),
        (
            FolderEditor,
            "在编辑器打开工作树目录",
            "Ctrl+Shift+E",
            Glyph::Edit,
        ),
        (
            IndependentWindow,
            "在独立窗口打开当前仓库",
            "",
            Glyph::Expand,
        ),
        (ReadOnlyWindow, "在只读窗口打开当前仓库", "", Glyph::History),
        (
            OpenSnapshot,
            "在独立只读窗口打开所选版本",
            "Ctrl+Shift+N",
            Glyph::OpenWindow,
        ),
        (Sidebar, "切换侧边栏", "Ctrl+B", Glyph::Sidebar),
        (Files, "切换文件列表", "Ctrl+Alt+F", Glyph::File),
        (Zen, "专注查看差异", "Ctrl+Shift+D", Glyph::Expand),
        (Full, "切换全屏", "F11", Glyph::Expand),
        (ToggleTheme, "切换明暗主题", "", Glyph::Sun),
        (GraphOptions, "提交图与详情设置", "", Glyph::Branch),
        (ToggleTimeline, "切换历史与详情左右布局", "", Glyph::Split),
        (CustomTools, "自定义动作与外部命令", "", Glyph::Terminal),
        (Legibility, "界面文字与对比度", "", Glyph::Edit),
        (FontMore, "放大界面文字", "Ctrl+=", Glyph::Add),
        (FontLess, "缩小界面文字", "Ctrl+-", Glyph::Restore),
        (FontDefault, "恢复默认界面字号", "Ctrl+0", Glyph::Refresh),
        (Palette, "快速切换仓库、分支与提交", "Ctrl+P", Glyph::Search),
    ]
}
impl Shell {
    fn available(&self, cmd: Command) -> bool {
        use Command::*;
        if (self.overview || self.tabs.is_empty()) && !cmd.allowed_in_overview() {
            return false;
        }
        let tab = self.tabs.get(self.active);
        let repo = tab.and_then(|t| t.repo.as_ref());
        let working = repo.is_some_and(|r| !r.bare);
        match cmd {
            Open | Overview | Scan | Space | Refresh | ToggleTheme | Full | Palette
            | SettingsPage | Shortcuts | Activity | NewTab | QuitWindow | ManageSpaces => true,
            FontMore | FontLess | FontDefault | Legibility | ToggleTimeline | GraphOptions => true,
            CustomTools | ShowDrafts => !self.actions.readonly,
            OpenSnapshot => !self.overview && tab.is_some_and(|t| t.window_target().is_some()),
            IndependentWindow | ReadOnlyWindow => {
                !self.overview
                    && repo.is_some()
                    && (cmd == ReadOnlyWindow || !self.actions.readonly)
            }
            FindFile | FindChanges => !self.overview && working,
            Terminal if self.overview || self.tabs.is_empty() => !self.demo_only,
            Terminal | Explorer => {
                !self.overview
                    && repo.is_some()
                    && tab.is_some_and(|t| self.tab_tool(t, cmd).is_some())
            }
            FolderEditor => {
                !self.overview
                    && !self.actions.readonly
                    && working
                    && tab.is_some_and(|t| {
                        !t.demo
                            && !self
                                .nav
                                .folder_requests
                                .waiting_for(t, self.tool_generation())
                    })
            }
            CloneRepo => !self.actions.readonly,
            BranchHere | TagHere => {
                !self.actions.readonly
                    && !self.overview
                    && repo.is_some()
                    && tab.is_some_and(|t| {
                        t.single_commit_actions()
                            && t.selected.and_then(|i| t.history.commits.get(i)).is_some()
                    })
            }
            ImportSpace => !self.transient,
            TransferTab => !self.overview && tab.is_some_and(|t| self.offers_tab_transfer(t)),
            ExportSpace => true,
            Reopen | ClosedTabs => !self.settings.library.active().closed.is_empty(),
            RecentTab => {
                self.can_use_palette()
                    && !tab.is_some_and(Tab::history_popup_open)
                    && tabs::recent_tab(&self.tabs, self.active).is_some()
            }
            MoveTabLeft | MoveTabRight => {
                self.can_use_palette() && tab.is_some_and(|t| !t.demo && !t.history_popup_open())
            }
            Close => tab.is_some_and(|t| self.overview || !self.pinned(t)),
            HistoryFocus => {
                !self.overview && tab.is_some_and(|t| !t.show_local && t.inspecting.is_none())
            }
            Sidebar | Files | Zen | History | Find | Split => tab.is_some(),
            Changes | Modules | Lfs => working,
            FindDiff | GoLine => tab.is_some_and(|t| {
                !t.detail_open && t.inspecting.is_none() && (t.patch.is_some() || t.paged.is_some())
            }),
            Git | Branch | AddTree => !self.actions.readonly && repo.is_some(),
            Commit => {
                !self.actions.readonly
                    && working
                    && tab.is_some_and(|t| {
                        t.status
                            .as_deref()
                            .unwrap_or_default()
                            .iter()
                            .any(|c| c.index != ' ' && !c.is_untracked() && !c.is_conflicted())
                    })
            }
            Fetch | Pull | Push | Amend | Stash => !self.actions.readonly && working,
            _ => repo.is_some(),
        }
    }
    fn open_palette(&mut self, commands: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_with(if commands { ">" } else { "" }, w, cx)
    }
    fn classic_palette_tab(&self) -> Option<usize> {
        (self.settings.choices.classic_keys
            && !self.overview
            && self.tabs.get(self.active).is_some_and(|t| !t.demo))
        .then_some(self.active)
    }
    fn classic_palette_blocked(&self) -> bool {
        !self.can_use_palette()
            || self
                .classic_palette_tab()
                .is_some_and(|i| self.tabs[i].history_popup_open())
    }
    fn offers_palette_commands(&self, query: &str) -> bool {
        palette_prefix(query).is_none()
            && self.classic_palette_tab().is_some()
            && !self.classic_palette_blocked()
    }
    fn switch_palette_commands(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.nav.palette else { return };
        let input = p.input.read(cx);
        if !self.offers_palette_commands(&p.query)
            || input.is_composing()
            || input.content.as_ref() != p.query
        {
            return;
        }
        self.open_palette(true, w, cx);
    }
    fn open_palette_with(&mut self, prefix: &str, w: &mut Window, cx: &mut Context<Self>) {
        let input = TextInput::create(
            "搜索仓库 · : 标签   :* 跨空间   :: 最近关闭   > 命令   @ 引用   # 提交   / 文件   // 变更",
            cx,
        );
        if !prefix.is_empty() {
            input.update(cx, |e, cx| e.set_value(prefix.to_owned(), w, cx));
        }
        let query = input.read(cx).content.to_string();
        let entries = self.palette_entries(&query);
        cx.observe(&input, |s, e, cx| {
            if e.read(cx).is_composing() {
                return;
            }
            let q = e.read(cx).content.to_string();
            if s.nav
                .palette
                .as_ref()
                .is_some_and(|p| p.input == e && q != p.query)
            {
                let entries = s.palette_entries(&q);
                let p = s.nav.palette.as_mut().unwrap();
                p.query = q;
                p.entries = entries;
                p.selected = 0;
                p.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
                s.query_workspace_files(cx);
                cx.notify();
            }
        })
        .detach();
        self.nav.tab_menu = None;
        self.menu = None;
        input.focus_handle(cx).focus(w, cx);
        let scroll = UniformListScrollHandle::new();
        let selected = if prefix == ":" {
            scroll.scroll_to_item(self.active, ScrollStrategy::Center);
            self.active
        } else {
            0
        };
        self.nav.palette = Some(Palette {
            input,
            query,
            entries,
            files: None,
            selected,
            scroll,
        });
        self.query_workspace_files(cx);
        cx.notify()
    }
    fn palette_entries(&self, q: &str) -> Vec<Entry> {
        let filter = q.trim_start();
        if let Some(query) = filter.strip_prefix(":*") {
            return spaces::entries(&self.settings.library, &self.tabs, query);
        }
        if let Some(query) = filter.strip_prefix("::") {
            return closed::entries(self.settings.library.active(), query);
        }
        let prefix = palette_prefix(filter);
        if prefix == Some('/') {
            return vec![];
        }
        let pattern = if prefix.is_some() {
            &filter[1..]
        } else {
            filter
        };
        let query = pattern.trim().to_lowercase();
        let words = query.split_whitespace().collect::<Vec<_>>();
        let matches = |needle: &str| {
            if words.is_empty() {
                return true;
            }
            let text = needle.to_lowercase();
            words.iter().all(|w| text.contains(*w))
        };
        let mut entries = Vec::new();
        let tabs_only = prefix == Some(':');
        if prefix.is_none() || tabs_only {
            let mut seen = HashSet::new();
            let classic_active = self.classic_palette_tab();
            let number = tabs_only.then(|| query.parse::<usize>().ok()).flatten();
            for (idx, tab) in self.tabs.iter().enumerate() {
                if !tabs_only {
                    // The hidden tab must not reappear via the catalog or recent paths.
                    seen.insert(tab.path.as_path());
                }
                if number.is_some_and(|n| idx + 1 != n) {
                    continue;
                }
                let item = self.item_for_tab(tab);
                let title = item.map(|i| i.title()).unwrap_or_else(|| tab.title());
                let path = tab.path.to_string_lossy();
                let branch = tab
                    .repo
                    .as_ref()
                    .and_then(|r| r.branch.as_deref())
                    .unwrap_or("");
                let group = item.map_or("", |i| i.group.as_str());
                if number.is_some()
                    || words.is_empty()
                    || matches(&format!("{title} {path} {branch} {group}"))
                {
                    let Some(hint) = tab_hint(idx, tabs_only, classic_active) else {
                        continue;
                    };
                    entries.push(Entry {
                        label: title,
                        detail: path.into_owned(),
                        hint,
                        symbol: Glyph::Repo,
                        route: Route::Tab(tab.id),
                    });
                }
            }
            if tabs_only {
                return entries;
            }
            for (idx, space) in self.settings.library.spaces.iter().enumerate() {
                if matches(&space.name) {
                    entries.push(Entry {
                        label: space.name.clone(),
                        detail: format!("工作空间 · {} 个仓库", space.repos.len()),
                        hint: "工作空间".into(),
                        symbol: Glyph::Layers,
                        route: Route::Space(idx),
                    });
                }
            }
            for r in &self.settings.library.active().repos {
                if entries.len() >= 100 {
                    break;
                }
                if !seen.insert(r.path.as_path()) {
                    continue;
                }
                let title = r.title();
                let path = r.path.display().to_string();
                if matches(&format!("{title} {path} {}", r.group)) {
                    entries.push(Entry {
                        label: title,
                        detail: path,
                        hint: r.group.clone(),
                        symbol: if r.pinned { Glyph::Star } else { Glyph::Folder },
                        route: Route::Open(r.path.clone()),
                    });
                }
            }
            for path in &self.settings.recent {
                if seen.insert(path.as_path()) && matches(&path.to_string_lossy()) {
                    entries.push(Entry {
                        label: label(path),
                        detail: path.display().to_string(),
                        hint: "最近".into(),
                        symbol: Glyph::Clock,
                        route: Route::Open(path.clone()),
                    });
                }
            }
        }
        if !self.overview
            && let Some(t) = self.tabs.get(self.active)
            && prefix != Some('>')
        {
            if prefix != Some('#') && (!query.is_empty() || prefix.is_some()) {
                for r in t.refs.iter() {
                    if entries.len() >= 150 {
                        break;
                    }
                    if matches(&r.name) || matches(&r.id) {
                        entries.push(Entry {
                            label: r.name.clone(),
                            detail: r.full_name.clone(),
                            hint: short(&r.id).into(),
                            symbol: if r.kind == revgrove_git::RefKind::Tag {
                                Glyph::Tag
                            } else {
                                Glyph::Branch
                            },
                            route: Route::Commit(r.id.clone()),
                        });
                    }
                }
            }
            if prefix == Some('#')
                && let Some(owner) = t.palette_id_key(&query)
            {
                // Typing only constructs the action. The Git lookup runs on
                // the worker after an explicit click or Enter.
                entries.push(Entry {
                    label: "在当前仓库定位提交".into(),
                    detail: query.clone(),
                    hint: "全仓 ID".into(),
                    symbol: Glyph::Search,
                    route: Route::ResolveId(owner, query.clone()),
                });
            }
            if prefix != Some('@') && (!query.is_empty() || prefix.is_some()) {
                for c in &t.history.commits {
                    if entries.len() >= 210 {
                        break;
                    }
                    if matches(&c.id) || matches(&c.subject) || matches(&c.author) {
                        entries.push(Entry {
                            label: c.subject.clone(),
                            detail: c.author.clone(),
                            hint: short(&c.id).to_owned(),
                            symbol: Glyph::History,
                            route: Route::Commit(c.id.clone()),
                        });
                    }
                }
            }
        }
        if prefix.is_none() || prefix == Some('>') {
            for (cmd, label, key, symbol) in options() {
                let key = shortcuts::hint(*cmd, key, self.settings.choices.classic_keys);
                let key = match self.settings.choices.function_keys.key(*cmd) {
                    Some(extra) if key.is_empty() => extra.to_owned(),
                    Some(extra) => format!("{key} · {extra}"),
                    None => key.to_owned(),
                };
                let label = match cmd {
                    Command::Terminal if self.overview || self.tabs.is_empty() => {
                        "在用户主目录打开终端"
                    }
                    Command::Close if self.overview => "返回上次选定的标签",
                    _ => *label,
                };
                if self.available(*cmd) && matches(&format!("{label} {key} {cmd:?}")) {
                    entries.push(Entry {
                        label: label.into(),
                        detail: "命令".into(),
                        hint: key,
                        symbol: *symbol,
                        route: Route::Run(*cmd),
                    })
                }
            }
        }
        entries
    }
    fn activate_entry(&mut self, idx: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.nav.palette.as_ref().is_some_and(|p| {
            let input = p.input.read(cx);
            input.is_composing() || input.content.as_ref() != p.query
        }) {
            return;
        }
        let Some(route) = self
            .nav
            .palette
            .as_ref()
            .and_then(|p| p.entries.get(idx))
            .map(|e| e.route.clone())
        else {
            return;
        };
        let editor = self
            .nav
            .palette
            .as_ref()
            .and_then(|p| p.files.as_ref())
            .is_some_and(|v| v.editor);
        self.nav.palette = None;
        self.focus.focus(w, cx);
        match route {
            Route::Change(choice) => self.choose_change(choice, w, cx),
            Route::File(choice) => self.choose_workspace_file(choice, editor, w, cx),
            Route::Run(cmd) => self.invoke(cmd, w, cx),
            Route::Closed(id) => self.reopen_closed(id),
            Route::Tab(id) => {
                if let Some(i) = self.tabs.iter().position(|t| t.id == id) {
                    self.activate_tab(i)
                }
            }
            Route::SpaceTab(choice) => match choice.resolve(&self.settings.library, &self.tabs) {
                Some(spaces::Target::Current(slot)) => self.activate_tab(slot),
                Some(spaces::Target::Saved(space, slot)) if !self.actions.busy => {
                    self.activate_space_tab(space, slot, w, cx)
                }
                Some(spaces::Target::Saved(..)) => {
                    self.notice = "正在执行操作，完成后可再切换工作空间".into();
                }
                None => {
                    self.notice = "工作空间或标签已改变，请重新查找".into();
                    trace(self.startup, "workspace-tab-stale");
                }
            },
            Route::Space(i) => self.activate_space(i, w, cx),
            Route::Open(p) => self.open(p),
            Route::ResolveId(owner, text) => self.locate_local_id(owner, text, w, cx),
            Route::Commit(oid) => {
                if !self.overview && !self.tabs.is_empty() {
                    self.jump(&oid, w, cx)
                }
            }
        }
        cx.notify()
    }
    pub fn palette_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = self.nav.palette.as_ref()?;
        let count = palette.entries.len();
        let tabs_only = palette_prefix(&palette.query) == Some(':');
        let across = palette.query.trim_start().starts_with(":*");
        let offer_commands = self.offers_palette_commands(&palette.query);
        // Only fixed command identities are probe keys. Never expose user text
        // or treat the initial result list as a completed command search.
        let query_key = match palette.query.as_str() {
            q if q.trim_start().starts_with(":*") => Some("palette-all-spaces"),
            q if q.trim_start().starts_with("::") => Some("palette-closed-mode"),
            ">BranchHere" => Some("palette-query-BranchHere"),
            ">TagHere" => Some("palette-query-TagHere"),
            ">FolderEditor" => Some("palette-query-FolderEditor"),
            ">TransferTab" => Some("palette-query-TransferTab"),
            ">RecentTab" => Some("palette-query-RecentTab"),
            ">MoveTabLeft" => Some("palette-query-MoveTabLeft"),
            ">MoveTabRight" => Some("palette-query-MoveTabRight"),
            ">Commit" => Some("palette-query-Commit"),
            ">Push" => Some("palette-query-Push"),
            ">RepositorySettings" => Some("palette-query-RepositorySettings"),
            ">CopyPath" => Some("palette-query-CopyPath"),
            "@" => Some("palette-query-refs"),
            "#" => Some("palette-query-history"),
            _ => None,
        }
        .filter(|_| {
            let input = palette.input.read(cx);
            !input.is_composing() && input.content.as_ref() == palette.query
        });
        let mut popup = col()
            .w(px(655.))
            .max_w(relative(0.91))
            .h(relative(0.76))
            .max_h(px(555.))
            .shadow_lg()
            .rounded_lg()
            .overflow_hidden()
            .bg(rgb(p.bg))
            .border_1()
            .border_color(rgb(p.line))
            .child(
                row()
                    .flex_shrink_0()
                    .h(px(54.))
                    .px_4()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .child(draw(Glyph::Search, 19.).text_color(rgb(p.accent)))
                    .child(
                        probe::instrument(div().id("palette-input"), &"palette-input".into())
                            .when_some(query_key, |d, key| probe::instrument(d, &key.into()))
                            .flex_1()
                            .min_w_0()
                            .child(palette.input.clone()),
                    )
                    .when_some(spaces::switch_scope(&palette.query), |d, next| {
                        let input = palette.input.clone();
                        d.child(
                            btn("palette-tab-scope", p, across)
                                .child(if across {
                                    "仅当前空间"
                                } else {
                                    "跨空间查找"
                                })
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if let Some(live) = &s.nav.palette
                                        && live.input == input
                                        && !input.read(cx).is_composing()
                                        && input.read(cx).content.as_ref() == live.query
                                        && spaces::switch_scope(&live.query).as_ref() == Some(&next)
                                    {
                                        s.open_palette_with(&next, w, cx);
                                    }
                                })),
                        )
                    })
                    .when(offer_commands, |d| {
                        d.child(
                            btn("palette-commands", p, false)
                                .child("命令")
                                .child(badge(p, "Ctrl+Shift+P"))
                                .tooltip(tip("清空当前搜索，切换到命令面板", p))
                                .on_click(
                                    cx.listener(|s, _, w, cx| s.switch_palette_commands(w, cx)),
                                ),
                        )
                    })
                    .when_some(palette.files.as_ref(), |d, look| {
                        d.child(
                            btn("palette-file-scope", p, look.changes)
                                .child(if look.changes { "本地变更" } else { "HEAD" })
                                .child(draw(Glyph::Filter, 14.))
                                .tooltip(tip(
                                    "切换文件范围 · / 查看 HEAD，// 查找工作区与暂存区文件",
                                    p,
                                ))
                                .on_click(cx.listener(|s, _, w, cx| s.change_file_scope(w, cx))),
                        )
                    })
                    .when_some(
                        palette
                            .files
                            .as_ref()
                            .filter(|look| !self.actions.readonly && !look.changes),
                        |d, look| {
                            d.child(
                                btn("palette-editor", p, look.editor)
                                    .child(if look.editor {
                                        "使用编辑器"
                                    } else {
                                        "查看变更或历史"
                                    })
                                    .tooltip(tip(
                                        "切换为在编辑器中打开工作区文件，再确认具体文件",
                                        p,
                                    ))
                                    .on_click(cx.listener(|s, _, w, cx| {
                                        if let Some(p) = s.nav.palette.as_mut()
                                            && let Some(look) = p.files.as_mut()
                                        {
                                            look.editor = !look.editor;
                                            p.input.focus_handle(cx).focus(w, cx);
                                            cx.notify()
                                        }
                                    })),
                            )
                        },
                    )
                    .child(
                        btn("dismiss-palette", p, false)
                            .child("Esc")
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.nav.palette = None;
                                s.focus.focus(w, cx);
                                cx.notify()
                            })),
                    ),
            );
        if count == 0 {
            popup = popup.child(col().flex_1().p_6().text_color(rgb(p.dim)).child(
                if let Some(look) = &palette.files {
                    look.note.as_str().to_owned()
                } else if across {
                    "没有匹配的标签。可按工作空间、分组、名称或路径搜索。".to_owned()
                } else if tabs_only {
                    "未找到打开的标签页，请检查序号、名称或路径。".to_owned()
                } else {
                    "没有匹配项，试试输入 > 查看可用命令。".to_owned()
                },
            ))
        } else {
            let list = uniform_list(
                "palette",
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    let Some(palette) = &s.nav.palette else {
                        return vec![];
                    };
                    range
                        .filter_map(|i| {
                            palette.entries.get(i).map(|entry| {
                                let key = ("palette-row", i);
                                let ticket = entry.closed_id();
                                let choice = entry.space_choice().cloned();
                                let pressed = palette.input.clone();
                                let command = match &entry.route {
                                    Route::Run(cmd) => Some(*cmd),
                                    _ => None,
                                };
                                // A filter can replace even a command at the same ordinal.
                                let element: ElementId = if let Some(id) = ticket {
                                    SharedString::from(format!("closed-tab-{id}")).into()
                                } else if let Some(choice) = &choice {
                                    SharedString::from(choice.key()).into()
                                } else if let Some(cmd) = command {
                                    SharedString::from(format!("palette-command-{cmd:?}-{i}"))
                                        .into()
                                } else {
                                    key.into()
                                };
                                let route_key = match &entry.route {
                                    Route::SpaceTab(_) if i == 0 => Some("palette-space-tab-first"),
                                    Route::Closed(_) if i == 0 => Some("palette-closed-first"),
                                    Route::ResolveId(..) => Some("palette-resolve-id"),
                                    Route::Run(Command::BranchHere) => {
                                        Some("palette-command-BranchHere")
                                    }
                                    Route::Run(Command::TagHere) => Some("palette-command-TagHere"),
                                    Route::Run(Command::Commit) => Some("palette-command-Commit"),
                                    Route::Run(Command::ShowDrafts) => {
                                        Some("palette-command-ShowDrafts")
                                    }
                                    Route::Run(Command::FolderEditor) => {
                                        Some("palette-command-FolderEditor")
                                    }
                                    Route::Run(Command::TransferTab) => {
                                        Some("palette-command-TransferTab")
                                    }
                                    Route::Run(Command::RecentTab) => {
                                        Some("palette-command-RecentTab")
                                    }
                                    _ => None,
                                };
                                probe::instrument(row().id(element), &key.into())
                                    .when_some(route_key, |d, id| probe::instrument(d, &id.into()))
                                    .gap_3()
                                    .w_full()
                                    .px_4()
                                    .h(px(42.))
                                    .cursor_pointer()
                                    .bg(rgb(if palette.selected == i { p.sel } else { p.bg }))
                                    .hover(move |s| s.bg(rgb(p.hover)))
                                    .child(glyph(entry.symbol).text_color(rgb(p.accent)))
                                    .child(
                                        cut()
                                            .flex_shrink_0()
                                            .max_w(relative(0.45))
                                            .child(entry.label.clone()),
                                    )
                                    .child(
                                        cut()
                                            .flex_1()
                                            .text_color(rgb(p.dim))
                                            .text_size(p.font(12.))
                                            .child(entry.detail.clone()),
                                    )
                                    .when(!entry.hint.is_empty(), |r| {
                                        r.child(badge(p, entry.hint.clone()))
                                    })
                                    .on_click(cx.listener(move |s, _, w, cx| {
                                        if let Some(live) = s
                                            .nav
                                            .palette
                                            .as_ref()
                                            .filter(|p| p.input == pressed)
                                            .and_then(|p| p.entries.get(i))
                                            && live.closed_id() == ticket
                                            && spaces::same_choice(
                                                choice.as_ref(),
                                                live.space_choice(),
                                            )
                                            && match &live.route {
                                                Route::Run(cmd) => command == Some(*cmd),
                                                _ => command.is_none(),
                                            }
                                        {
                                            s.activate_entry(i, w, cx);
                                        }
                                    }))
                            })
                        })
                        .collect()
                }),
            );
            popup = popup.child(scroll_list("palette-scroll", list, &palette.scroll, p, cx))
        }
        Some(overlay(
            popup.child(
                bar(p)
                    .justify_between()
                    .text_size(p.font(12.))
                    .text_color(rgb(p.dim))
                    .child(if let Some(look) = &palette.files {
                        if count == 0 {
                            if look.changes {
                                "本地变更".into()
                            } else {
                                "HEAD 文件".into()
                            }
                        } else {
                            look.note.clone()
                        }
                    } else if across {
                        if count == spaces::LIMIT {
                            format!("显示前 {count} 个标签 · 可按空间名缩小范围")
                        } else {
                            format!("{count} 个标签 · 所有可恢复的工作空间")
                        }
                    } else if palette.query.trim_start().starts_with("::") {
                        format!("{count} 个最近关闭的标签 · 当前工作空间")
                    } else if tabs_only {
                        format!("{count} 个标签页 · 输入 :: 查看最近关闭")
                    } else if offer_commands {
                        format!("{count} 项 · 当前标签已隐藏，输入 : 查看全部标签")
                    } else {
                        format!("{count} 项")
                    })
                    .child(if palette.files.as_ref().is_some_and(|v| v.editor) {
                        "Enter  编辑工作区文件     Esc  关闭"
                    } else {
                        "↑ ↓ 选择     Enter 打开     Esc 关闭"
                    }),
            ),
        ))
    }
    pub fn invoke(&mut self, cmd: Command, w: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        if self.actions.busy || !self.available(cmd) {
            return;
        }
        // Right-clicking a background tab leaves the active checkout unchanged.
        // Check before clearing its menu, including for keyboard invocations.
        if matches!(cmd, Terminal | Explorer | FolderEditor) && !self.can_open() {
            return;
        }
        self.nav.tab_menu = None;
        self.menu = None;
        match cmd {
            RepositorySettings => self.open_repository_settings(w, cx),
            Modules => self.open_modules(modules::Page::Submodules, w, cx),
            Lfs => self.open_modules(modules::Page::Lfs, w, cx),
            ImportSpace | ExportSpace => self.exchange(cmd == ExportSpace, w, cx),
            Palette => self.open_palette(false, w, cx),
            Overview => {
                self.toggle_overview();
                self.focus.focus(w, cx);
            }
            ManageSpaces => self.manage_workspaces(w, cx),
            RecentTab => {
                if let Some(index) = tabs::recent_tab(&self.tabs, self.active) {
                    self.activate_tab(index);
                    self.focus.focus(w, cx);
                }
            }
            MoveTabLeft | MoveTabRight => self.move_active_tab(cmd == MoveTabLeft),
            TransferTab => {
                if let Some(t) = self.tabs.get(self.active) {
                    self.begin_tab_transfer(t.id, w, cx)
                }
            }
            NewTab => {
                if !self.overview {
                    self.toggle_overview()
                }
                self.focus.focus(w, cx);
            }
            CloneRepo => self.open_connect(connect::Page::Clone, w, cx),
            ShowDrafts => {
                self.show_drafts(false, w, cx);
            }
            OpenSnapshot => self.separate_snapshot(),
            QuitWindow => {
                if self.allow_close(w, cx) {
                    w.remove_window();
                    return;
                }
            }
            BranchHere | TagHere => {
                if let Some(commit) = self
                    .tabs
                    .get(self.active)
                    .and_then(|t| t.history.commits.get(t.selected?))
                {
                    let id = commit.id.clone();
                    self.start_plan(
                        if cmd == TagHere {
                            plans::Intent::Tag(id)
                        } else {
                            plans::Intent::CreateBranch(id)
                        },
                        w,
                        cx,
                    );
                }
            }
            Open => self.pick(cx),
            Scan => {
                self.overview = true;
                self.scan_dialog(w, cx);
            }
            Space => self.new_space(w, cx),
            Refresh => {
                if self.overview || self.tabs.is_empty() {
                    self.dashboard_refresh()
                } else {
                    self.tabs[self.active].refresh(&self.jobs);
                }
            }
            SettingsPage => self.preferences(preferences::Page::Appearance, w, cx),
            Shortcuts => self.preferences(preferences::Page::Shortcuts, w, cx),
            Activity => self.open_activity(w, cx),
            Legibility => self.preferences(preferences::Page::Legibility, w, cx),
            CustomTools => self.preferences(preferences::Page::Custom, w, cx),
            GraphOptions => self.preferences(preferences::Page::Graph, w, cx),
            ToggleTimeline => {
                self.settings.choices.horizontal_history =
                    !self.settings.choices.horizontal_history;
                self.notice = if self.settings.choices.horizontal_history {
                    "历史与详情左右排列 · 窄窗口自动恢复上下排列"
                } else {
                    "历史与详情上下排列"
                }
                .into();
                self.save();
            }
            FontMore | FontLess | FontDefault => {
                let current = self.settings.choices.pixels();
                let next = match cmd {
                    FontMore => (current + 1).min(15),
                    FontLess => current.saturating_sub(1).max(12),
                    _ => 13,
                };
                if next != current {
                    self.settings.choices.font_pixels = next;
                    self.save()
                }
                self.notice = format!("界面字号 {next} · Ctrl+0 恢复默认");
            }
            ToggleTheme => {
                self.settings.choices.system_theme = false;
                self.settings.light = !self.settings.light;
                self.save()
            }
            Sidebar => {
                self.leave_overview();
                self.settings.collapse_sidebar = !self.settings.collapse_sidebar;
                self.save()
            }
            Files => {
                self.leave_overview();
                self.settings.collapse_files = !self.settings.collapse_files;
                self.save()
            }
            HistoryFocus => self.toggle_history_focus(w, cx),
            Zen => {
                self.leave_overview();
                self.tabs[self.active].restore_history_detail(&self.jobs);
                self.nav.zen = !self.nav.zen;
                if self.nav.zen && self.tabs[self.active].detail_open {
                    self.tabs[self.active].show_details(false, &self.jobs);
                }
            }
            Full => w.toggle_fullscreen(),
            ClosedTabs => self.open_palette_with("::", w, cx),
            Reopen => {
                if let Some(id) = self
                    .settings
                    .library
                    .active()
                    .closed
                    .front()
                    .map(|it| it.id)
                {
                    self.reopen_closed(id);
                    self.focus.focus(w, cx);
                }
            }
            Close if self.overview && !self.tabs.is_empty() => {
                self.leave_overview();
                self.focus.focus(w, cx);
            }
            Close => self.dismiss_tab(self.active),
            Find => {
                self.leave_overview();
                self.focus_history(w, cx);
            }
            History => {
                self.nav.zen = false;
                self.leave_overview();
                self.enter_history();
                self.focus.focus(w, cx);
            }
            Changes => {
                self.leave_overview();
                self.tabs[self.active].local(false, &self.jobs);
                self.focus.focus(w, cx);
            }
            Terminal if self.overview || self.tabs.is_empty() => self.open_home_terminal(cx),
            Terminal | Explorer => {
                if let Some(intent) = self.tab_tool(&self.tabs[self.active], cmd) {
                    self.launch_catalog_tool(intent, cx);
                }
            }
            FindFile => {
                let scope = if self
                    .tabs
                    .get(self.active)
                    .and_then(|t| t.repo.as_ref())
                    .is_some_and(|r| r.head.is_none())
                {
                    "//"
                } else {
                    "/"
                };
                self.open_palette_with(scope, w, cx)
            }
            FindChanges => self.open_palette_with("//", w, cx),
            FolderEditor => self.open_folder_editor(w, cx),
            IndependentWindow | ReadOnlyWindow => {
                self.companion_tab(self.active, cmd == ReadOnlyWindow)
            }
            CopyPath => {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    self.tabs[self.active].path.display().to_string(),
                ));
                self.notice = "仓库路径已复制".into();
            }
            Edit => self.organize(self.tabs[self.active].path.clone(), w, cx),
            Trees => self.open_hub(Page::Trees, w, cx),
            Branches => self.open_hub(Page::Branches, w, cx),
            Tags => self.open_hub(Page::Tags, w, cx),
            Stashes => self.open_hub(Page::Stashes, w, cx),
            State => self.open_hub(Page::State, w, cx),
            AddTree => self.start_tree(None, w, cx),
            Amend => self.start_plan(plans::Intent::Amend, w, cx),
            FindDiff | GoLine => {
                self.leave_overview();
                self.tabs[self.active].restore_history_detail(&self.jobs);
                if self
                    .tabs
                    .get(self.active)
                    .is_some_and(|t| t.paged.is_some())
                {
                    self.page_field(cmd == GoLine, w, cx);
                } else {
                    self.diff_field(cmd == GoLine, w, cx);
                }
            }
            Split => {
                self.settings.unified = !self.settings.unified;
                self.save()
            }
            Git | Commit | Branch | Fetch | Pull | Push | Stash => {
                let op = match cmd {
                    Commit => actions::Op::Commit,
                    Branch => actions::Op::Branch,
                    Fetch => actions::Op::Fetch,
                    Pull => actions::Op::Pull,
                    Push => actions::Op::Push,
                    Stash => actions::Op::Stash,
                    _ => actions::Op::Menu,
                };
                self.dialog(op, w, cx)
            }
        }
        cx.notify()
    }
    pub fn desktop_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use Command::*;
        let k = &ev.keystroke;
        let key = k.key.as_str();
        let m = k.modifiers;
        if let Some(p) = &mut self.nav.palette {
            if p.input.read(cx).is_composing() {
                return true;
            }
            if shortcuts::palette_commands(ev) {
                if p.input.focus_handle(cx).is_focused(w) {
                    self.switch_palette_commands(w, cx);
                }
                return true;
            }
            let count = p.entries.len();
            let last = count.saturating_sub(1);
            match key {
                "escape" => {
                    self.nav.palette = None;
                    self.focus.focus(w, cx);
                }
                "enter" if !ev.is_held => {
                    let i = p.selected;
                    self.activate_entry(i, w, cx)
                }
                "up" | "down" | "pageup" | "pagedown" => {
                    let i = match key {
                        "up" => p.selected.checked_sub(1).unwrap_or(last),
                        "down" => {
                            if p.selected >= last {
                                0
                            } else {
                                p.selected + 1
                            }
                        }
                        "pageup" => p.selected.saturating_sub(8),
                        _ => (p.selected + 8).min(last),
                    };
                    p.selected = i;
                    p.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
                }
                _ => return true,
            }
            cx.notify();
            return true;
        }
        if key == "escape" && (self.nav.tab_menu.take().is_some() || self.menu.take().is_some()) {
            cx.notify();
            return true;
        }
        if (m.control && m.alt && (ev.prefer_character_input || k.key_char.is_some())) || m.platform
        {
            return true;
        }
        if let Some(command) = self.settings.choices.function_keys.route(ev) {
            let tab = self.tabs.get(self.active);
            let list_focus = !self.overview
                && tab
                    .is_some_and(|t| t.change_list.list_focused(w) || t.inspector.list_focused(w));
            if self.can_open()
                && (self.focus.is_focused(w) || list_focus)
                && (self.overview || !tab.is_some_and(|t| t.history_popup_open()))
            {
                if self.available(command) {
                    trace(self.startup, "function-key-dispatched");
                    self.invoke(command, w, cx);
                } else {
                    self.notice = format!("当前视图无法使用 {}", key.to_ascii_uppercase());
                    cx.notify();
                }
            }
            return true;
        }
        if let Some(command) = shortcuts::resolve(
            key,
            self.settings.choices.classic_keys,
            !self.overview && self.tabs.get(self.active).is_some_and(|t| !t.demo),
            m.control,
            m.alt,
            m.shift,
        ) {
            if matches!(
                command,
                FolderEditor | RecentTab | MoveTabLeft | MoveTabRight
            ) {
                let in_list = self.tabs.get(self.active).is_some_and(|tab| {
                    tab.change_list.list_focused(w) || tab.inspector.list_focused(w)
                });
                if !shortcuts::focused_press(ev, self.focus.is_focused(w), in_list) {
                    return true;
                }
            }
            if matches!(command, RecentTab | MoveTabLeft | MoveTabRight)
                && (self.drag != 0
                    || self.scroll_drag.is_some()
                    || cx.has_active_drag()
                    || self.search.read(cx).is_composing())
            {
                return true;
            }
            // Ctrl+arrows in a field belong to text navigation, never to
            // a remote dialog behind that field.
            if matches!(command, Fetch | Pull | Push) && !self.focus.is_focused(w) {
                return true;
            }
            if !ev.is_held {
                self.invoke(command, w, cx)
            }
            return true;
        }
        if m.control && m.shift && !m.alt && key == "a" && !self.tabs.is_empty() {
            self.open_palette_with(":", w, cx);
            return true;
        }
        if (m.control && key == "p" && !m.alt) || key == "f1" {
            if key == "p"
                && self.settings.choices.classic_keys
                && (!shortcuts::palette_chord(ev) || self.classic_palette_blocked())
            {
                return true;
            }
            self.open_palette(m.shift || key == "f1", w, cx);
            return true;
        }
        if m.control && !m.alt && !self.tabs.is_empty() {
            let n = self.tabs.len();
            let target = match key {
                "tab" | "pageup" | "pagedown" => {
                    self.step_tab(key == "pageup" || m.shift, w, cx);
                    return true;
                }
                _ => key
                    .parse::<usize>()
                    .ok()
                    .filter(|k| (1..=9).contains(k) && *k <= n)
                    .map(|v| v - 1),
            };
            if let Some(i) = target {
                self.activate_tab(i);
                self.focus.focus(w, cx);
                cx.notify();
                return true;
            }
        }
        if key == "tab" && !m.control && !m.alt {
            if m.shift {
                w.focus_prev(cx)
            } else {
                w.focus_next(cx)
            }
            return true;
        }
        if let Some(command) = overview_shortcut(m, key) {
            // Holding Ctrl+W to leave the overview must not then close the
            // tab just revealed. Holding Ctrl+Home must not toggle repeatedly.
            if !ev.is_held {
                self.invoke(command, w, cx);
            }
            return true;
        }
        let cmd = match (m.control, m.alt, m.shift, key) {
            (true, false, _, "=" | "+" | "add") => FontMore,
            (true, false, false, "-" | "subtract") => FontLess,
            (true, false, false, "0") => FontDefault,
            (true, true, false, "p") if !ev.is_held => ManageSpaces,
            (true, false, false, ",") => SettingsPage,
            (true, false, true, "j") if !ev.is_held => HistoryFocus,
            (true, false, false, "j") if !ev.is_held => Activity,
            _ if reopen_shortcut(ev) => Reopen,
            (true, false, true, "l") if !ev.is_held => FindFile,
            (true, false, true, "o") => Scan,
            (true, false, true, "n") if !ev.is_held => OpenSnapshot,
            (true, false, false, "n") => Space,
            (true, false, false, "b") => Sidebar,
            (true, true, false, "f") => Files,
            (true, false, true, "d") => Zen,
            (true, false, false, "enter") if !ev.is_held => Commit,
            (true, false, false, "\u{60}") if !ev.is_held => Terminal,
            (false, true, false, "2") => Changes,
            (false, true, false, "3") => Trees,
            (false, true, false, "4") => Branches,
            (false, true, false, "5") => Tags,
            (false, true, false, "6") => Stashes,
            (false, true, false, "7") => State,
            (false, false, false, "f11") => Full,
            (false, false, false, "escape") if self.nav.zen && !self.overview => Zen,
            _ => return false,
        };
        self.invoke(cmd, w, cx);
        true
    }
}

// The classic in-repository TagHere binding was resolved above. In the
// fallback route every accepted press consumes a different closed ticket.
fn reopen_shortcut(event: &KeyDownEvent) -> bool {
    let key = &event.keystroke;
    let m = key.modifiers;
    key.key == "t"
        && m.control
        && m.shift
        && !m.alt
        && !m.platform
        && !m.function
        && !event.is_held
        && !event.prefer_character_input
        && key.key_char.is_none()
}

fn overview_shortcut(m: Modifiers, key: &str) -> Option<Command> {
    match (m.control, m.alt, m.shift, key) {
        (true, false, false, "home") => Some(Command::Overview),
        (true, false, false, "w") => Some(Command::Close),
        (false, true, false, "1") => Some(Command::History),
        _ => None,
    }
}

#[path = "tabs.rs"]
mod tabs;

#[cfg(test)]
mod tests {
    use super::{
        Command, Modifiers, options, overview_shortcut, palette_prefix, reopen_shortcut, tab_hint,
    };

    #[test]
    fn overview_commands_cannot_address_a_hidden_checkout_or_its_draft() {
        use Command::*;
        for cmd in [
            Git,
            Commit,
            Amend,
            Stash,
            Branch,
            BranchHere,
            TagHere,
            Fetch,
            Pull,
            Push,
            AddTree,
            Trees,
            Branches,
            Tags,
            Stashes,
            State,
            Edit,
            CopyPath,
            Explorer,
            FolderEditor,
            IndependentWindow,
            ReadOnlyWindow,
            OpenSnapshot,
            RepositorySettings,
            Modules,
            Lfs,
            TransferTab,
            RecentTab,
            MoveTabLeft,
            MoveTabRight,
            FindFile,
            FindChanges,
            FindDiff,
            GoLine,
            HistoryFocus,
        ] {
            assert!(!cmd.allowed_in_overview(), "{cmd:?}");
        }
        for cmd in [
            Overview,
            Open,
            Refresh,
            Space,
            Scan,
            CloneRepo,
            ManageSpaces,
            SettingsPage,
            NewTab,
            Palette,
            ShowDrafts,
            Reopen,
            ClosedTabs,
            Close,
            History,
            Changes,
            Terminal,
        ] {
            assert!(cmd.allowed_in_overview(), "{cmd:?}");
        }
    }

    #[test]
    fn held_ctrl_shift_t_consumes_only_one_closed_entry_per_press() {
        let mut event = gpui::KeyDownEvent {
            keystroke: gpui::Keystroke {
                key: "t".into(),
                key_char: None,
                modifiers: Modifiers {
                    control: true,
                    shift: true,
                    ..Default::default()
                },
            },
            is_held: false,
            prefer_character_input: false,
        };
        let mut closed = vec![1, 2, 3];
        for held in [false, true, true, true] {
            event.is_held = held;
            if reopen_shortcut(&event) {
                closed.pop();
            }
        }
        assert_eq!(closed, [1, 2]);
        event.is_held = false;
        assert!(reopen_shortcut(&event));
        event.prefer_character_input = true;
        assert!(!reopen_shortcut(&event));
        event.prefer_character_input = false;
        event.keystroke.key_char = Some("字".into());
        assert!(!reopen_shortcut(&event));
        event.keystroke.key_char = None;
        event.keystroke.modifiers.alt = true;
        assert!(!reopen_shortcut(&event));
        event.keystroke.modifiers.alt = false;
        event.keystroke.modifiers.shift = false;
        assert!(!reopen_shortcut(&event));
    }

    #[test]
    fn overview_keys_match_the_published_commands() {
        for (key, control, alt, command, hint) in [
            ("home", true, false, Command::Overview, "Ctrl+Home"),
            ("w", true, false, Command::Close, "Ctrl+W"),
            ("1", false, true, Command::History, "Alt+1"),
        ] {
            let mut m = Modifiers {
                control,
                alt,
                ..Default::default()
            };
            assert_eq!(overview_shortcut(m, key), Some(command));
            assert!(
                options()
                    .iter()
                    .any(|(c, _, k, _)| *c == command && *k == hint)
            );
            m.shift = true;
            assert_eq!(overview_shortcut(m, key), None);
            assert_eq!(overview_shortcut(Modifiers::default(), key), None);
        }
    }

    #[test]
    fn ordinary_classic_results_skip_only_the_active_tab_and_keep_real_shortcuts() {
        let visible = |only_tabs, active| {
            (0..5)
                .filter_map(|i| tab_hint(i, only_tabs, active).map(|hint| (i, hint)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            visible(false, Some(1)),
            [
                (0, "标签".to_owned()),
                (2, "标签".to_owned()),
                (3, "Ctrl+4".to_owned()),
                (4, "Ctrl+5".to_owned()),
            ]
        );
        assert_eq!(visible(false, None).len(), 5);
        assert_eq!(tab_hint(0, false, None).as_deref(), Some("Ctrl+1"));
        assert_eq!(tab_hint(9, false, None).as_deref(), Some("标签"));
        for current in [0, 1, 4] {
            assert_eq!(visible(true, Some(current)), visible(true, None));
        }
        assert_eq!(tab_hint(0, true, Some(0)).as_deref(), Some("第 1 项"));
        assert_eq!(tab_hint(127, true, Some(127)).as_deref(), Some("第 128 项"));
    }

    #[test]
    fn only_an_unprefixed_search_offers_the_command_switch() {
        for q in ["", "   ", "仓库", "C:\\工作树", " 用户 / 子目录"] {
            assert_eq!(palette_prefix(q), None);
        }
        for (q, prefix) in [
            (":1", ':'),
            ("  ::最近关闭", ':'),
            ("   :设备", ':'),
            ("@branch", '@'),
            ("#cafe123", '#'),
            (" >命令", '>'),
            ("/路径", '/'),
            (" //变更", '/'),
        ] {
            assert_eq!(palette_prefix(q), Some(prefix));
        }
    }
}
