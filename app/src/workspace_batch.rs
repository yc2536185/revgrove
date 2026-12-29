//! Scope workspace actions to explicit, visible checkouts. These operations
//! only edit the app's catalog. Git is used solely to discover related trees.
use super::*;
use crate::catalog::Item as CatalogItem;

#[derive(Default)]
pub(crate) struct Related {
    pub entries: Vec<Worktree>,
    repositories: usize,
    existing: usize,
    unavailable: usize,
}

impl Related {
    fn read(
        roots: Vec<(PathBuf, Option<Binding>)>,
        known: HashSet<PathBuf>,
        cancel: &CancelToken,
        mut progress: impl FnMut(usize, usize),
    ) -> Self {
        let mut result = Self::default();
        let mut visited = HashSet::new();
        let mut tried = HashSet::new();
        let client = crate::runtime::git();
        for (i, (root, previous)) in roots.into_iter().enumerate() {
            if cancel.is_cancelled() {
                break;
            }
            if i % 8 == 0 {
                progress(i, result.entries.len())
            }
            // An already visited checkout need not start another process.
            if tried.contains(&root) {
                continue;
            }
            // Selecting a catalog item is never permission to expand the
            // repository above a missing checkout or a pending subfolder.
            let Ok((owner, _)) =
                crate::open_location::resolve(client, root, true, previous.as_ref(), cancel)
            else {
                result.unavailable += 1;
                continue;
            };
            if !visited.insert(owner.common_dir.clone()) {
                continue;
            }
            let Ok(trees) = owner.worktrees(cancel) else {
                result.unavailable += 1;
                continue;
            };
            result.repositories += 1;
            for mut tree in trees {
                if cancel.is_cancelled() {
                    break;
                }
                if !tried.insert(tree.path.clone()) || tree.bare {
                    continue;
                }
                if known.contains(&tree.path) || tree.path == owner.root {
                    result.existing += 1;
                    continue;
                }
                // Do not accidentally import an enclosing repo when a removed
                // worktree path has been reused as an ordinary directory.
                if tree.prunable.is_some() || !tree.path.is_absolute() {
                    result.unavailable += 1;
                    continue;
                }
                let Ok(repo) = client.open(&tree.path, cancel) else {
                    result.unavailable += 1;
                    continue;
                };
                if repo.root != tree.path || repo.common_dir != owner.common_dir || repo.bare {
                    result.unavailable += 1;
                    continue;
                }
                tree.branch = repo.branch;
                tree.head = repo.head;
                result.entries.push(tree);
            }
        }
        result
    }
    pub(super) fn note(&self) -> String {
        format!(
            "{} 个仓库 · 可加入 {} 项 · 已在空间 {} 项 · 失联或不可用 {} 项",
            self.repositories,
            self.entries.len(),
            self.existing,
            self.unavailable
        )
    }
}

impl Shell {
    pub(super) fn pick_repo(
        &mut self,
        path: &Path,
        range: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let visible = self.visible_items();
        let space = self.settings.library.active();
        if let Some(position) = self
            .dashboard
            .picks
            .toggle(path, &visible, &space.repos, range)
        {
            self.dashboard.selected = position;
            self.focus.focus(w, cx);
            cx.notify();
        }
    }
    pub(super) fn pick_all(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let visible = self.visible_items();
        self.dashboard
            .picks
            .select_all(&visible, &self.settings.library.active().repos);
        self.focus.focus(w, cx);
        cx.notify();
    }
    pub(super) fn picked_paths(&self) -> Vec<PathBuf> {
        self.dashboard
            .picks
            .visible(&self.visible_items(), &self.settings.library.active().repos)
    }
    pub(super) fn picked_open(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let paths = self.picked_paths();
        if !paths.is_empty() {
            trace(self.startup, "bulk-open");
            self.open_paths(paths);
            self.focus.focus(w, cx);
            cx.notify()
        }
    }
    fn picked_pin(&mut self, pinned: bool, cx: &mut Context<Self>) {
        let scope: HashSet<_> = self.picked_paths().into_iter().collect();
        if scope.is_empty() {
            return;
        }
        for item in &mut self.settings.library.active_mut().repos {
            if scope.contains(&item.path) {
                item.pinned = pinned
            }
        }
        self.notice = if pinned {
            format!("已收藏 {} 个仓库", scope.len())
        } else {
            format!("已取消 {} 个收藏", scope.len())
        };
        self.dashboard.picks.clear();
        self.save();
        cx.notify();
    }
    pub(super) fn linked_prompt(
        &mut self,
        roots: Vec<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if roots.is_empty() {
            return;
        }
        let group = if let [single] = roots.as_slice() {
            self.settings
                .library
                .active()
                .get(single)
                .map(|i| i.group.clone())
                .unwrap_or_default()
        } else {
            self.dashboard.selected_group.clone().unwrap_or_default()
        };
        let roots = roots
            .into_iter()
            .map(|path| {
                let previous = self.workspace_owner(&path).or_else(|| {
                    self.dashboard
                        .result(&path)
                        .map(|state| Binding::Known(state.repo.clone()))
                });
                (path, previous)
            })
            .collect();
        self.prompt(Form::Related, w, cx);
        let known = self
            .settings
            .library
            .active()
            .repos
            .iter()
            .map(|i| i.path.clone())
            .collect();
        let Some(q) = self.dashboard.prompt.as_mut() else {
            return;
        };
        q.secondary.update(cx, |f, cx| f.set_value(group, w, cx));
        q.progress = Some((0, 0));
        let key = (0, Scope::Summary, q.request.generation);
        let tx = self.jobs.tx.clone();
        self.jobs.run(key, q.request.token.clone(), move |cancel| {
            let items = Related::read(roots, known, cancel, |visited, count| {
                let _ = tx.try_send(Event(
                    key,
                    Payload::Dashboard(Update::Progress(visited, count)),
                ));
            });
            Ok(Payload::Dashboard(Update::Related(Box::new(items))))
        });
        cx.notify();
    }

    pub(super) fn selection_bar(
        &self,
        visible: &[usize],
        items: &[CatalogItem],
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let picks = &self.dashboard.picks;
        let mut count = 0;
        let mut all_pinned = true;
        for item in visible.iter().filter_map(|i| items.get(*i)) {
            if picks.contains(&item.path) {
                count += 1;
                all_pinned &= item.pinned;
            }
        }
        let hidden = picks.len().saturating_sub(count);
        let selected = if hidden > 0 {
            format!("已选 {count} · 隐藏 {hidden}")
        } else {
            format!("已选 {count}")
        };
        let mut strip = row()
            .w_full()
            .px_3()
            .py_1()
            .gap_1()
            .flex_wrap()
            .flex_shrink_0()
            .text_size(px(12.))
            .bg(rgb(p.sel))
            .child(
                btn("bulk-all", p, false)
                    .child(if count > 0 && count == visible.len() {
                        "取消全选"
                    } else {
                        "全选结果"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.pick_all(w, cx))),
            )
            .child(div().text_color(rgb(p.accent)).child(selected))
            .child(div().flex_1());
        if count > 0 {
            strip = strip
                .child(
                    btn("bulk-refresh", p, false)
                        .child(glyph(Glyph::Refresh))
                        .when(!self.nav.compact, |b| b.child("刷新所选"))
                        .aria_label("刷新所选")
                        .tooltip(tip("仅刷新当前筛选内已选中的仓库状态", p))
                        .on_click(cx.listener(|s, _, _, cx| {
                            let paths = s.picked_paths();
                            s.refresh_selected(paths, cx)
                        })),
                )
                .child(
                    btn("bulk-pin", p, false)
                        .child(glyph(Glyph::Star))
                        .child(if all_pinned { "取消收藏" } else { "收藏" })
                        .on_click(cx.listener(move |s, _, _, cx| s.picked_pin(!all_pinned, cx))),
                )
                .child(
                    btn("bulk-group", p, false)
                        .child(glyph(Glyph::Folder))
                        .child("分组")
                        .on_click(cx.listener(|s, _, w, cx| {
                            let paths = s.picked_paths();
                            if !paths.is_empty() {
                                s.prompt(Form::GroupSelection(paths), w, cx)
                            }
                        })),
                )
                .child(
                    btn("bulk-linked", p, false)
                        .child(glyph(Glyph::Worktree))
                        .child("关联工作树")
                        .on_click(
                            cx.listener(|s, _, w, cx| s.linked_prompt(s.picked_paths(), w, cx)),
                        ),
                )
                .child(
                    primary("bulk-open", p)
                        .child(format!("打开 {count} 项"))
                        .on_click(cx.listener(|s, _, w, cx| s.picked_open(w, cx))),
                );
        }
        strip.child(
            btn("bulk-cancel", p, false)
                .child("完成")
                .on_click(cx.listener(|s, _, _, cx| {
                    s.dashboard.picks.clear();
                    cx.notify()
                })),
        )
    }
}
