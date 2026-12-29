//! File palette queries and their results belong to a particular HEAD and
//! tab. Only fetch names, never run a filesystem walk or a filter on the UI.
use super::*;
use revgrove_git::{CancelToken, TreeCatalog, journal};

pub(super) const MAX_RESULTS: usize = 200;
#[derive(Clone)]
pub(super) struct Choice {
    tab: u64,
    head: Arc<str>,
    path: PathBuf,
}
pub(super) struct Lookup {
    pub(super) token: CancelToken,
    pub(super) changes: bool,
    pub(super) stamp: Option<changes::Stamp>,
    pub note: String,
    pub editor: bool,
}
impl Drop for Lookup {
    fn drop(&mut self) {
        self.token.cancel()
    }
}
fn entry(tab: u64, head: Arc<str>, item: &revgrove_git::TreeEntry) -> Entry {
    let label = item
        .path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let detail = item
        .path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "根目录".to_owned());
    Entry {
        label,
        detail,
        hint: short(&item.oid).into(),
        symbol: Glyph::File,
        route: Route::File(Choice {
            tab,
            head,
            path: item.path.clone(),
        }),
    }
}
fn matches(
    repo: &Repository,
    query: &str,
    known: Option<Arc<TreeCatalog>>,
    cancel: &CancelToken,
) -> revgrove_git::Result<(Arc<TreeCatalog>, Vec<usize>)> {
    let tree = match known {
        Some(tree) => tree,
        None => Arc::new(repo.head_tree_catalog(cancel)?),
    };
    let indices = tree.matching_files(query, MAX_RESULTS + 1, cancel)?;
    Ok((tree, indices))
}
impl Shell {
    pub(super) fn query_workspace_files(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.nav.palette else {
            return;
        };
        let editor = p.files.take().is_some_and(|v| v.editor) && !self.actions.readonly;
        let Some(q) = p.query.trim_start().strip_prefix('/') else {
            return;
        };
        p.entries.clear();
        p.selected = 0;
        p.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        let local = q.starts_with('/');
        let lookup = p.files.insert(Lookup {
            editor: editor && !local,
            changes: local,
            stamp: None,
            note: String::new(),
            token: CancelToken::new(),
        });
        if let Some(q) = q.strip_prefix('/') {
            let text = q.trim().to_owned();
            self.search_changes(text, cx);
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| !t.demo && !self.overview)
        else {
            lookup.note = "请先打开一个工作树".into();
            return;
        };
        let Some(repo) = tab.repo.clone().filter(|r| !r.bare && r.head.is_some()) else {
            lookup.note = "需要已有提交的工作树".into();
            return;
        };
        let head = repo.head.clone().unwrap();
        let known = tab.cached_catalog(&head);
        let owner = tab.id;
        let text = q.trim().to_owned();
        let input = p.input.clone();
        let token = lookup.token.clone();
        lookup.note = "正在读取 HEAD 文件名…".into();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(90))
                .await;
            if token.is_cancelled() {
                return;
            }
            let task = journal::Request::new(owner, journal::Task::Revisions);
            let worker = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move { task.run(|| matches(&repo, &text, known, &worker)) })
                .await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                let Some(p) = s.nav.palette.as_mut().filter(|p| p.input == input) else {
                    return;
                };
                let Some(state) = p.files.as_mut().filter(|_| !token.is_cancelled()) else {
                    return;
                };
                cx.notify();
                let Some(t) = s.tabs.get_mut(s.active).filter(|t| {
                    t.id == owner && t.repo.as_ref().and_then(|r| r.head.as_ref()) == Some(&head)
                }) else {
                    state.note = "工作树或 HEAD 已改变，请重新搜索".into();
                    return;
                };
                match result {
                    Ok((tree, indices)) if tree.commit == head => {
                        let count = indices.len();
                        let oid: Arc<str> = Arc::from(head.as_str());
                        p.entries = indices
                            .into_iter()
                            .take(MAX_RESULTS)
                            .filter_map(|i| tree.entries.get(i))
                            .map(|v| entry(owner, oid.clone(), v))
                            .collect();
                        let shown = if count > MAX_RESULTS {
                            format!("前 {MAX_RESULTS} 项")
                        } else {
                            format!("{count} 项")
                        };
                        let extra = if tree.truncated {
                            " · 目录未完整载入"
                        } else {
                            ""
                        };
                        state.note = if count == 0 {
                            format!("没有匹配的普通文件{extra}")
                        } else {
                            format!("HEAD {} · {shown}{extra}", short(&head))
                        };
                        t.remember_catalog(tree);
                        trace(s.startup, "palette-files-ready");
                    }
                    Ok(_) => {
                        state.note = "HEAD 已变化，请按 F5 刷新仓库后重试".into();
                    }
                    Err(e) => state.note = format!("无法查找文件 · {e}"),
                }
            });
        })
        .detach()
    }
    pub(super) fn choose_workspace_file(
        &mut self,
        choice: Choice,
        editor: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.busy || self.overview || (editor && self.actions.readonly) {
            return;
        }
        let Some(tab) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.id == choice.tab && !t.demo)
        else {
            return;
        };
        let Some(repo) = tab
            .repo
            .as_ref()
            .filter(|r| !r.bare && r.head.as_deref() == Some(choice.head.as_ref()))
        else {
            self.notice = "检出版本已变化，请重新查找文件".into();
            return;
        };
        if editor {
            self.notice = self
                .settings
                .choices
                .programs
                .edit(&repo.root, &choice.path)
                .err()
                .unwrap_or_else(|| "已在编辑器打开工作区文件".into());
            return;
        }
        tab.open_file = Some(choice.path);
        if tab.status.is_none() && !tab.loading && !tab.status_pending {
            tab.refresh(&self.jobs)
        }
        self.follow_file_launch(w, cx);
    }
}
