//! Tab-local hints. A catalog is tied to one immutable commit and released
//! on eviction. A typed path still searches history when it has been deleted.
use super::*;
use revgrove_git::TreeCatalog;

#[derive(Default)]
pub(super) struct Suggestions {
    request: Request,
    catalog: Option<Arc<TreeCatalog>>,
    values: Vec<String>,
    label: String,
    partial: bool,
}

impl Suggestions {
    pub(super) fn clear(&mut self) {
        self.request.next();
        self.values.clear();
    }
    pub(super) fn cancel(&self) {
        self.request.token.cancel();
    }
}

impl Tab {
    pub(crate) fn cached_catalog(&self, oid: &str) -> Option<Arc<TreeCatalog>> {
        self.panel
            .hints
            .catalog
            .as_ref()
            .filter(|tree| tree.commit == oid)
            .cloned()
    }
    pub(crate) fn remember_catalog(&mut self, catalog: Arc<TreeCatalog>) {
        self.panel.hints.catalog = Some(catalog);
    }
}

enum Source {
    People(Vec<Arc<Commit>>),
    Paths(Repository, String, Option<Arc<TreeCatalog>>),
}

struct Matches {
    values: Vec<String>,
    catalog: Option<Arc<TreeCatalog>>,
    partial: bool,
}

impl Source {
    fn search(self, needle: &str, cancel: &CancelToken) -> Option<Matches> {
        let mut values = Vec::new();
        let mut consider = |entry: String| {
            if entry.len() <= 4096
                && !entry.contains(['\n', '\r', '\0'])
                && entry.to_lowercase().contains(needle)
                && !values.contains(&entry)
            {
                values.push(entry);
            }
            values.len() >= 4
        };
        let catalog = match self {
            Self::People(commits) => {
                for c in commits {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    if consider(format!("{} <{}>", c.author, c.email)) {
                        break;
                    }
                }
                None
            }
            Self::Paths(repo, oid, cached) => {
                let tree = match cached {
                    Some(tree) => tree,
                    None => Arc::new(repo.tree_catalog(&oid, cancel).ok()?),
                };
                for entry in tree.entries.iter() {
                    if cancel.is_cancelled() {
                        return None;
                    }
                    if let Some(path) = entry.path.to_str()
                        && consider(path.replace('\\', "/"))
                    {
                        break;
                    }
                }
                Some(tree)
            }
        };
        Some(Matches {
            values,
            partial: catalog.as_ref().is_some_and(|tree| tree.truncated),
            catalog,
        })
    }
}

impl Shell {
    pub(super) fn request_history_hints(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active).filter(|t| !t.demo) else {
            return;
        };
        let needle = t.query.trim().to_lowercase();
        if needle.len() > 4096 || needle.chars().nth(1).is_none() {
            return;
        }
        let tab = t.id;
        let hints = &mut t.panel.hints;
        let source = match t.panel.search {
            Search::Author => {
                hints.label = "已加载作者".into();
                Source::People(t.history.commits.iter().take(PAGE).cloned().collect())
            }
            Search::Path => {
                let Some(repo) = t.repo.clone() else { return };
                let Some(oid) = (match &t.panel.scope {
                    HistoryScope::Tip(oid) => Some(oid.clone()),
                    _ => repo.head.clone(),
                }) else {
                    return;
                };
                hints.label = format!("{} 路径", short(&oid));
                let tree = hints
                    .catalog
                    .as_ref()
                    .filter(|tree| tree.commit == oid)
                    .cloned();
                Source::Paths(repo, oid, tree)
            }
            _ => return,
        };
        let cancel = hints.request.token.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let worker = cancel.clone();
            let matches = cx
                .background_executor()
                .spawn(async move { source.search(&needle, &worker) })
                .await;
            let Some(matches) = matches else { return };
            let _ = this.update(cx, |s, cx| {
                if cancel.is_cancelled() {
                    return;
                }
                if let Some(t) = s.tabs.iter_mut().find(|t| t.id == tab) {
                    if let Some(tree) = matches.catalog {
                        t.remember_catalog(tree)
                    }
                    t.panel.hints.values = matches.values;
                    t.panel.hints.partial = matches.partial;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn history_hint_row(&self, t: &Tab, p: Colors, cx: &Context<Self>) -> Option<Div> {
        let hints = &t.panel.hints;
        if hints.values.is_empty() || t.panel.menu.is_some() || t.panel.selection.is_some() {
            return None;
        }
        let mut line = bar(p)
            .gap_1()
            .h(px(29.))
            .text_size(p.font(12.))
            .child(badge(p, hints.label.clone()))
            .when(hints.partial, |d| d.child(badge(p, "部分")));
        let count = ((t.panel.width - 162.) / 185.).clamp(1., 4.) as usize;
        for (i, entry) in hints.values.iter().take(count).enumerate() {
            let text = entry.clone();
            let tab = t.id;
            line =
                line.child(
                    btn(("history-hint", i), p, false)
                        .h(px(24.))
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .px_1()
                        .tooltip(tip(text.clone(), p))
                        .child(cut().flex_1().child(text.clone()))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            let Some(t) = s.tabs.get_mut(s.active).filter(|t| {
                                t.id == tab && t.panel.hints.values.get(i) == Some(&text)
                            }) else {
                                return;
                            };
                            t.panel.hints.clear();
                            t.query = text.clone();
                            t.history_input(&text, s.settings.topo, &s.jobs, false);
                            s.search
                                .update(cx, |input, cx| input.set_value(text.clone(), w, cx));
                            s.focus.focus(w, cx);
                            cx.notify();
                        })),
                );
        }
        Some(
            line.child(
                btn("history-hints-close", p, false)
                    .px_1()
                    .h(px(24.))
                    .child(icon("\u{e711}"))
                    .tooltip(tip("关闭本次建议", p))
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(t) = s.tabs.get_mut(s.active) {
                            t.panel.hints.clear();
                            cx.notify()
                        }
                    })),
            ),
        )
    }
}
