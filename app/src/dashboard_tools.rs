//! The overview has no active repository. Explicit rows and tab controls
//! verify their own checkout, independent of the foreground tab's path.
use super::*;
use crate::{
    checkout_guard::CheckoutGuard,
    programs::{Terminal, ToolFailure, recorder_only},
};
use revgrove_git::FileIdentity;

#[derive(Default)]
pub(super) struct Launcher(Option<Arc<CancelToken>>);

impl Launcher {
    pub(super) fn cancel(&mut self) {
        if let Some(token) = self.0.take() {
            token.cancel();
        }
    }

    fn begin(&mut self) -> Option<Arc<CancelToken>> {
        if self.0.is_some() {
            return None;
        }
        let token = Arc::new(CancelToken::new());
        self.0 = Some(token.clone());
        Some(token)
    }

    fn finish(&mut self, ticket: &Arc<CancelToken>) -> bool {
        if !self
            .0
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, ticket))
        {
            return false;
        }
        self.0 = None;
        true
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        self.cancel()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Page {
    workspace: usize,
    name: String,
    generation: u64,
}

impl Page {
    fn read(s: &Shell) -> Self {
        let book = &s.settings.library;
        Self {
            workspace: book.current,
            name: book.active().name.clone(),
            generation: s.dashboard.request.generation,
        }
    }

    fn element(&self, index: usize, visible: usize, ready: bool, stamp: &str) -> SharedString {
        format!(
            "catalog-tools-{}-{}-{index}-{visible}-{ready}-{stamp}",
            self.workspace, self.generation
        )
        .into()
    }
}

#[derive(Clone, PartialEq)]
struct Entry {
    index: usize,
    visible: usize,
    item: Item,
    repo: Repository,
    query: String,
    filter: Filter,
    sort: Sort,
}

impl Entry {
    fn read(s: &Shell, index: usize, visible: usize, cx: &App) -> Option<Self> {
        let d = &s.dashboard;
        let input = d.input.read(cx);
        if d.picks.enabled
            || input.is_composing()
            || input.content.trim().to_lowercase() != d.query
            || s.visible_items().get(visible) != Some(&index)
        {
            return None;
        }
        let item = s.settings.library.active().repos.get(index)?;
        let repo = &d.result(&item.path)?.repo;
        if d.checks.busy(&item.path)
            || !item.path.is_absolute()
            || revgrove_git::watch::normalize(&item.path)
                != revgrove_git::watch::normalize(&repo.root)
            || repo.checkout_identities().is_none()
            || s.workspace_owner(&item.path)
                .is_some_and(|owner| !owner.matches(repo))
        {
            return None;
        }
        Some(Self {
            index,
            visible,
            item: item.clone(),
            repo: repo.clone(),
            query: d.query.clone(),
            filter: d.filter.clone(),
            sort: d.sort,
        })
    }
}

#[derive(Clone)]
enum Target {
    Home,
    Checkout(Box<Entry>),
    Tab(Box<TabEntry>),
}

#[derive(Clone, PartialEq, Eq)]
struct TabEntry {
    key: worker::Key,
    visited: u64,
    foreground: u64,
    overview: bool,
    path: PathBuf,
    owner: Binding,
}

impl TabEntry {
    fn read(tab: &Tab, foreground: u64, overview: bool) -> Option<Self> {
        if tab.demo || tab.loading || tab.opening_view.is_some() || !tab.path.is_absolute() {
            return None;
        }
        let owner = tab.binding()?;
        if let Binding::Known(repo) = &owner
            && (repo.root != tab.path || repo.checkout_identities().is_none())
        {
            return None;
        }
        Some(Self {
            key: tab.key(Scope::Load),
            visited: tab.visited,
            foreground,
            overview,
            path: tab.path.clone(),
            owner,
        })
    }

    fn current(&self, s: &Shell) -> bool {
        s.tabs.get(s.active).is_some_and(|front| {
            s.tabs
                .iter()
                .find(|t| t.id == self.key.0)
                .and_then(|tab| Self::read(tab, front.id, s.overview))
                .as_ref()
                == Some(self)
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Terminal(Terminal),
    Explorer,
}

impl Tool {
    fn terminal(s: &Shell) -> Self {
        Self::Terminal(s.settings.choices.programs.terminal)
    }
}

#[derive(Clone)]
pub(crate) struct Launch {
    page: Page,
    target: Target,
    tool: Tool,
}

impl Launch {
    fn current(&self, s: &Shell, cx: &App) -> bool {
        if !s.can_open()
            || s.demo_only
            || s.actions.busy
            || self.page != Page::read(s)
            || (self.tool != Tool::Explorer && self.tool != Tool::terminal(s))
        {
            return false;
        }
        let catalog = s.overview || s.tabs.is_empty();
        match &self.target {
            Target::Home => catalog && self.tool != Tool::Explorer,
            Target::Checkout(row) => {
                catalog && Entry::read(s, row.index, row.visible, cx).as_ref() == Some(row.as_ref())
            }
            Target::Tab(tab) => tab.current(s),
        }
    }
}

enum Verified {
    Home(PathBuf, Vec<std::fs::File>),
    Checkout(PathBuf, Box<CheckoutGuard>),
}

impl Verified {
    fn home(path: PathBuf) -> Result<Self, ToolFailure> {
        if !path.is_absolute() || path.parent().is_none() {
            return Err(ToolFailure::at("home-path", "用户主目录无效，未打开终端。"));
        }
        if recorder_only() {
            let app = std::env::current_exe()
                .map_err(|e| ToolFailure::io("home-root", "无法核对主目录位置", e))?;
            if path.parent().map(revgrove_git::watch::normalize)
                != app.parent().map(revgrove_git::watch::normalize)
            {
                return Err(ToolFailure::at("home-outside-test", "主目录不属于测试目录"));
            }
        }
        // Keep the local directory chain pinned until the terminal is handed
        // its working directory. Never substitute the application directory.
        let pins = FileIdentity::pin_local_directories(&path).map_err(|e| {
            ToolFailure::io("home-pin", "无法核对本机用户主目录，请检查位置和权限。", e)
        })?;
        Ok(Self::Home(path, pins))
    }

    fn checkout(path: &Path, repo: &Repository, token: &CancelToken) -> Result<Self, String> {
        let guard = CheckoutGuard::capture(repo)?;
        let owner = Binding::Known(repo.clone());
        crate::open_location::resolve(repo.git(), path.to_owned(), true, Some(&owner), token)
            .map_err(|_| "无法重新核对该工作树，请刷新此行。")?;
        Ok(Self::Checkout(repo.root.clone(), Box::new(guard)))
    }

    fn tab(tab: &TabEntry, token: &CancelToken) -> Result<Self, String> {
        if let Binding::Known(repo) = &tab.owner {
            return Self::checkout(&tab.path, repo, token);
        }
        // A restored, inactive tab may have only its saved fingerprint.
        // Never accept a path-only discovery or a surrounding repository.
        let (repo, _) = crate::open_location::resolve(
            crate::runtime::git(),
            tab.path.clone(),
            true,
            Some(&tab.owner),
            token,
        )
        .map_err(|_| "无法核对原工作树，请先打开标签并刷新。")?;
        let guard = CheckoutGuard::capture(&repo)?;
        Ok(Self::Checkout(repo.root, Box::new(guard)))
    }

    fn hand_off(
        self,
        launch: impl FnOnce(&Path, Option<Box<CheckoutGuard>>) -> Result<(), ToolFailure>,
    ) -> Result<(), ToolFailure> {
        match self {
            Self::Home(path, _pins) => launch(&path, None),
            Self::Checkout(path, guard) => {
                guard
                    .check()
                    .map_err(|e| ToolFailure::at("checkout-late", e))?;
                launch(&path, Some(guard))
            }
        }
    }
}

impl Shell {
    pub(crate) fn tool_generation(&self) -> u64 {
        self.dashboard.request.generation
    }

    pub(crate) fn tab_tool(
        &self,
        tab: &Tab,
        command: crate::navigation::Command,
    ) -> Option<Launch> {
        use crate::navigation::Command;
        if self.demo_only || self.actions.busy || self.dashboard.launcher.0.is_some() {
            return None;
        }
        let tool = match command {
            Command::Terminal => Tool::terminal(self),
            Command::Explorer => Tool::Explorer,
            _ => return None,
        };
        let target = TabEntry::read(tab, self.tabs.get(self.active)?.id, self.overview)?;
        Some(Launch {
            page: Page::read(self),
            target: Target::Tab(Box::new(target)),
            tool,
        })
    }

    pub(crate) fn open_home_terminal(&mut self, cx: &mut Context<Self>) {
        self.launch_catalog_tool(
            Launch {
                page: Page::read(self),
                target: Target::Home,
                tool: Tool::terminal(self),
            },
            cx,
        );
    }

    pub(crate) fn launch_catalog_tool(&mut self, intent: Launch, cx: &mut Context<Self>) {
        if !intent.current(self, cx) {
            return;
        }
        let Some(ticket) = self.dashboard.launcher.begin() else {
            return;
        };
        let cancel = ticket.clone();
        let source = intent.target.clone();
        let tab_tool = matches!(&source, Target::Tab(_));
        if tab_tool {
            trace(self.startup, "tab-tool-check");
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let plan = cx
                .background_executor()
                .spawn(async move {
                    match source {
                        Target::Home => std::env::home_dir()
                            .ok_or_else(|| {
                                ToolFailure::at("home-lookup", "找不到用户主目录，未打开终端。")
                            })
                            .and_then(Verified::home),
                        Target::Checkout(row) => {
                            Verified::checkout(&row.item.path, &row.repo, &cancel)
                                .map_err(|e| ToolFailure::at("checkout-row", e))
                        }
                        Target::Tab(tab) => Verified::tab(&tab, &cancel)
                            .map_err(|e| ToolFailure::at("checkout-tab", e)),
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s.dashboard.launcher.finish(&ticket) {
                    trace(
                        s.startup,
                        if tab_tool {
                            "tab-tool-stale"
                        } else {
                            "catalog-tool-stale"
                        },
                    );
                    return;
                }
                cx.notify();
                if !intent.current(s, cx) {
                    trace(
                        s.startup,
                        if tab_tool {
                            "tab-tool-stale"
                        } else {
                            "catalog-tool-stale"
                        },
                    );
                    return;
                }
                let result = plan.and_then(|ready| {
                    ready.hand_off(|path, guard| match intent.tool {
                        Tool::Terminal(terminal) => terminal.open(path).map(|pid| {
                            if recorder_only() {
                                trace(s.startup, &format!("catalog-recorder-verified pid={pid}"));
                            }
                        }),
                        Tool::Explorer if recorder_only() => Err(ToolFailure::at(
                            "explorer-blocked",
                            "测试禁止调用资源管理器",
                        )),
                        Tool::Explorer => {
                            let guard = guard.ok_or_else(|| {
                                ToolFailure::at(
                                    "explorer-owner",
                                    "无法确认仓库目录，请刷新后重试。",
                                )
                            })?;
                            s.open_checkout_folder(path.to_owned(), guard, cx);
                            Ok(())
                        }
                    })
                });
                if let Err(error) = result {
                    trace(s.startup, &error.diagnostic());
                    trace(
                        s.startup,
                        if tab_tool {
                            "tab-tool-rejected"
                        } else {
                            "catalog-tool-rejected"
                        },
                    );
                    s.notice = error.message;
                } else {
                    trace(
                        s.startup,
                        match (intent.tool, intent.target) {
                            (Tool::Terminal(_), Target::Tab(_)) => "tab-terminal-started",
                            (Tool::Explorer, Target::Tab(_)) => "tab-explorer-requested",
                            (Tool::Terminal(_), Target::Home) => "catalog-home-terminal-started",
                            (Tool::Terminal(_), _) => "catalog-terminal-started",
                            (Tool::Explorer, _) => "catalog-explorer-requested",
                        },
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn catalog_home_terminal(&self, p: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let intent = Launch {
            page: Page::read(self),
            target: Target::Home,
            tool: Tool::terminal(self),
        };
        let ready = self.can_open() && self.dashboard.launcher.0.is_none();
        row()
            .id(SharedString::from(format!(
                "catalog-home-{}-{}-{ready}",
                intent.page.workspace, intent.page.generation
            )))
            .flex_shrink_0()
            .child(
                btn("catalog-home-terminal", p, false)
                    .px_1()
                    .child(glyph(Glyph::Terminal))
                    .when(
                        ready && intent.tool == Tool::Terminal(Terminal::Modern),
                        |d| probe::instrument(d, &"catalog-terminal-modern".into()),
                    )
                    .when(recorder_only(), |d| {
                        probe::instrument(d, &"catalog-recorder-only".into())
                    })
                    .aria_label("在用户主目录打开终端")
                    .tooltip(tip("在用户主目录打开终端   Ctrl+\u{60}", p))
                    .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                        if ready && e.click_count() == 1 {
                            s.launch_catalog_tool(intent.clone(), cx);
                        }
                    })),
            )
    }

    pub(super) fn catalog_tools(
        &self,
        index: usize,
        visible: usize,
        p: Colors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let page = Page::read(self);
        let source = Entry::read(self, index, visible, cx);
        let stamp = source
            .as_ref()
            .and_then(|row| row.repo.checkout_stamp())
            .unwrap_or_default();
        let ready = self.can_open()
            && !self.demo_only
            && self.dashboard.launcher.0.is_none()
            && source.is_some();
        // GPUI can carry a press across paints. Bind the parent as well as
        // the callback, keeping the checkout stamp out of the layout probe.
        let mut controls = row()
            .gap_1()
            .flex_shrink_0()
            .id(page.element(index, visible, ready, &stamp))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        for (tool, id, disabled, label, icon) in [
            (
                Tool::Explorer,
                "catalog-explorer",
                "catalog-explorer-disabled",
                "在资源管理器中定位",
                Glyph::Folder,
            ),
            (
                Tool::terminal(self),
                "catalog-terminal",
                "catalog-terminal-disabled",
                "在此仓库打开终端",
                Glyph::Terminal,
            ),
        ] {
            let intent = source.as_ref().map(|row| Launch {
                page: page.clone(),
                target: Target::Checkout(Box::new(row.clone())),
                tool,
            });
            let text = if let Some(row) = source.as_ref() {
                format!("{label}\n{}", row.item.path.display())
            } else {
                "请结束多选并刷新此行，核对工作树后再打开。".into()
            };
            controls = controls.child(
                btn((if ready { id } else { disabled }, index), p, false)
                    .w(px(27.))
                    .px_1()
                    .justify_center()
                    .child(glyph(icon))
                    .aria_label(label)
                    .when(!ready, |d| d.cursor_default().text_color(rgb(p.dim)))
                    .tooltip(tip(text, p))
                    .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if ready
                            && e.click_count() == 1
                            && let Some(intent) = &intent
                        {
                            s.launch_catalog_tool(intent.clone(), cx);
                        }
                    })),
            );
        }
        controls
    }
}

#[cfg(test)]
mod tests {
    use super::{CancelToken, Launcher, Page, PathBuf, Scope, Tab, TabEntry, Verified};
    use crate::open_location::companion_tests::{Sample, init};

    #[test]
    fn home_never_falls_back_to_the_process_or_repo_directory() {
        assert!(Verified::home(PathBuf::new()).is_err());
        assert!(Verified::home("relative".into()).is_err());
        let sample = Sample::new();
        let path = sample.0.join("user profile");
        assert!(Verified::home(path.clone()).is_err());
        std::fs::create_dir(&path).unwrap();
        Verified::home(path.clone())
            .unwrap()
            .hand_off(|actual, _| {
                assert_eq!(actual, path);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn explorer_and_terminal_receive_only_the_verified_row_even_after_a_late_swap() {
        let sample = Sample::new();
        let other = init(&sample.0.join("A"));
        let chosen = init(&sample.0.join("B"));
        let cancel = CancelToken::new();
        assert!(Verified::checkout(&other.root, &chosen, &cancel).is_err());
        let prepare = || Verified::checkout(&chosen.root, &chosen, &cancel);
        let mut seen = None;
        prepare()
            .unwrap()
            .hand_off(|path, guard| {
                assert!(guard.is_some());
                seen = Some(path.to_owned());
                Ok(())
            })
            .unwrap();
        assert_eq!(seen.as_ref(), Some(&chosen.root));
        let old = prepare().unwrap();
        std::fs::rename(&chosen.root, sample.0.join("prior")).unwrap();
        let _replacement = init(&chosen.root);
        assert!(
            old.hand_off(|_, _| panic!("a stale click must not reach the shell"))
                .is_err()
        );
        assert!(prepare().is_err());
    }

    #[test]
    fn background_tab_tools_bind_the_actual_visit_owner_and_foreground() {
        let sample = Sample::new();
        let picked = init(&sample.0.join("B"));
        let other = init(&sample.0.join("A"));
        let mut tab = Tab::new(2, picked.root.clone(), false);
        assert!(TabEntry::read(&tab, 1, false).is_none());
        tab.repo = Some(picked.clone());
        let before = TabEntry::read(&tab, 1, false).unwrap();
        assert!(TabEntry::read(&tab, 2, false).as_ref() != Some(&before));
        assert!(TabEntry::read(&tab, 1, true).as_ref() != Some(&before));
        tab.visited += 1;
        assert!(TabEntry::read(&tab, 1, false).as_ref() != Some(&before));
        let back = TabEntry::read(&tab, 1, false).unwrap();
        tab.requests[Scope::Load as usize].next();
        assert!(TabEntry::read(&tab, 1, false).as_ref() != Some(&back));
        tab.repo = Some(other);
        assert!(TabEntry::read(&tab, 1, false).is_none());
        let token = CancelToken::new();
        let checked = Verified::tab(&before, &token).unwrap();
        std::fs::rename(&picked.root, sample.0.join("prior")).unwrap();
        let _new = init(&picked.root);
        assert!(
            checked
                .hand_off(|_, _| panic!("replaced checkout"))
                .is_err()
        );
        assert!(Verified::tab(&before, &token).is_err());
    }

    #[test]
    fn a_held_row_or_late_request_does_not_cross_owners_or_refreshes() {
        let mut page = Page {
            workspace: 0,
            name: "space".into(),
            generation: 4,
        };
        let key = page.element(3, 1, true, "owner");
        assert_ne!(key, page.element(3, 0, true, "owner"));
        assert_ne!(key, page.element(2, 1, true, "owner"));
        assert_ne!(key, page.element(3, 1, true, "other"));
        assert_ne!(key, page.element(3, 1, false, "owner"));
        page.workspace = 1;
        assert_ne!(key, page.element(3, 1, true, "owner"));
        page.workspace = 0;
        page.generation += 1;
        assert_ne!(key, page.element(3, 1, true, "owner"));
        let mut launcher = Launcher::default();
        let old = launcher.begin().unwrap();
        assert!(launcher.begin().is_none());
        launcher.cancel();
        assert!(old.is_cancelled());
        let current = launcher.begin().unwrap();
        assert!(!launcher.finish(&old));
        assert!(launcher.finish(&current));
        assert!(!launcher.finish(&current));
    }
}
