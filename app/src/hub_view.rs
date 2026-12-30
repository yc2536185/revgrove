use super::*;
#[path = "hub_upstream.rs"]
mod upstream;

// The manager's request owns immutable reference and worktree lists. A
// visible position alone cannot identify an item after a filter or reload.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Listing {
    tab: worker::Key,
    request: u64,
    revision: u64,
    page: Page,
    batch: bool,
}

impl Listing {
    fn new(h: &Hub, tab: &Tab) -> Self {
        Self {
            tab: tab.key(Scope::Load),
            request: h.request.generation,
            revision: h.selection_revision,
            page: h.page,
            batch: h.picks.is_some(),
        }
    }

    fn rows(h: &Hub, tab: &Tab) -> Self {
        Self {
            revision: h.rows_revision,
            ..Self::new(h, tab)
        }
    }

    fn element(self, role: &str, position: usize, index: usize) -> ElementId {
        SharedString::from(format!(
            "{role}-{}-{}-{}-{}-{}-{position}-{index}-{}",
            self.tab.0,
            self.tab.2,
            self.request,
            self.revision,
            self.page.id(),
            self.batch
        ))
        .into()
    }

    // The text input can change before its observer rebuilds the row list.
    fn filter_ready(query: &str, composing: bool, filter: &str) -> bool {
        !composing && query.trim().to_lowercase() == filter
    }

    fn controls<'a>(shell: &'a Shell, cx: &App) -> Option<(&'a Hub, &'a Tab)> {
        let h = shell.hub.as_ref()?;
        let tab = shell.tabs.get(shell.active)?;
        if shell.overview
            || shell.actions.busy
            || shell.actions.page.is_some()
            || shell.plan.is_some()
            || shell.session_warning.is_some()
            || shell.draft_review.is_some()
            || shell.input_menu.is_some()
            || (h.picks.is_some() && shell.actions.readonly)
            || !h.controls_ready(tab, cx)
        {
            return None;
        }
        Some((h, tab))
    }

    fn live<'a>(shell: &'a Shell, cx: &App) -> Option<(&'a Hub, &'a Tab)> {
        Self::controls(shell, cx).filter(|(h, _)| !h.waiting_for_trees())
    }

    fn batch_click(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |s, _, w, cx| {
            if !s.actions.readonly
                && self.page == Page::Branches
                && Self::live(s, cx).is_some_and(|(h, tab)| self == Self::rows(h, tab))
            {
                action(s, w, cx)
            }
        })
    }
}

#[derive(Clone, Copy)]
struct ListRow {
    listing: Listing,
    position: usize,
    index: usize,
}

impl ListRow {
    fn element(self) -> ElementId {
        self.listing.element("hub-item", self.position, self.index)
    }

    fn matches(self, listing: Listing, visible: &[usize]) -> bool {
        self.listing == listing && visible.get(self.position) == Some(&self.index)
    }

    fn current(self, shell: &Shell, cx: &App) -> bool {
        Listing::live(shell, cx)
            .is_some_and(|(h, tab)| self.matches(Listing::rows(h, tab), &h.indexes()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Detail {
    listing: Listing,
    index: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reveal {
    Checking(Detail),
    Rejected(Detail),
}

impl Detail {
    fn new(h: &Hub, tab: &Tab, index: usize) -> Self {
        Self {
            listing: Listing::new(h, tab),
            index,
        }
    }

    fn matches(self, listing: Listing, visible: &[usize], selected: usize) -> bool {
        self.listing == listing && visible.get(selected) == Some(&self.index)
    }

    // Windows can report a double click at the same screen position after
    // F5. Require two clicks on the same checkout in the same listing.
    fn double_click(self, previous: &mut Option<Self>, multiple: bool) -> bool {
        previous.replace(self) == Some(self) && multiple
    }

    fn branch_double_click(self, previous: &mut Option<Self>, count: usize, plain: bool) -> bool {
        let armed = previous.take();
        if self.listing.batch || self.listing.page != Page::Branches || !plain {
            return false;
        }
        if count == 1 {
            *previous = Some(self);
        }
        count == 2 && armed == Some(self)
    }

    // A press can begin on one card and end on another after a repaint.
    // Do not reuse its GPUI state across either selection or load changes.
    fn element(self) -> ElementId {
        self.listing.element("hub-card", 0, self.index)
    }

    fn current(self, shell: &Shell, cx: &App) -> bool {
        Listing::live(shell, cx)
            .is_some_and(|(h, tab)| self.matches(Listing::new(h, tab), &h.indexes(), h.selected))
    }

    // Called by Detail::click. Keep the current request and its other status
    // workers alive. F5, opening the tree and dismissing the hub cancel it.
    fn reveal(self, shell: &mut Shell, w: &mut Window, cx: &mut Context<Shell>) {
        use revgrove_git::journal::{Request as JournalRequest, Task};
        let Some(h) = shell.hub.as_mut().filter(|h| h.page == Page::Trees) else {
            return;
        };
        let Some(expected) = h.trees.get(self.index).cloned() else {
            return;
        };
        let status = h.tree_status(self.index);
        let TreeStatus::Ready(_, Some(shown)) = status else {
            return;
        };
        if !status.can_open(&expected)
            || h.tree_reveal == Some(Reveal::Checking(self))
            || h.tree_reveal == Some(Reveal::Rejected(self))
        {
            return;
        }
        let shown = shown.clone();
        let owner = h.source.clone();
        let cancel = h.request.token.clone();
        h.tree_reveal = Some(Reveal::Checking(self));
        cx.spawn_in(w, async move |this, cx| {
            let worker = cancel.clone();
            let checked = cx
                .background_executor()
                .spawn(async move {
                    JournalRequest::new(self.listing.tab.0, Task::Metadata)
                        .run(|| reveal::check(&owner, &expected, &shown, &worker))
                })
                .await;
            let _ = this.update_in(cx, |s, _, cx| {
                let current = self.current(s, cx);
                let Some(h) = s
                    .hub
                    .as_mut()
                    .filter(|h| h.tree_reveal == Some(Reveal::Checking(self)))
                else {
                    return;
                };
                h.tree_reveal = None;
                let sent = reveal::deliver(checked, &cancel, current, |path, protection| {
                    s.open_explorer_folder(path, protection, cx);
                });
                if sent.is_err()
                    && let Some(h) = s.hub.as_mut()
                {
                    h.tree_reveal = Some(Reveal::Rejected(self));
                    trace(s.startup, "tree-reveal-rejected");
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn click(
        self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &ClickEvent, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |s, event, w, cx| {
            if self.current(s, cx) {
                action(s, event, w, cx)
            }
        })
    }

    fn action(
        self,
        id: &'static str,
        intent: Intent,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        action_button(id, &intent, p)
            .on_click(self.click(cx, move |s, _, w, cx| s.start_plan(intent.clone(), w, cx)))
    }
}

fn selection_row(
    s: Glyph,
    name: String,
    sub: String,
    active: bool,
    p: Colors,
    status: Option<Stateful<Div>>,
) -> Div {
    row()
        .w_full()
        .gap_3()
        .px_3()
        .child(glyph(s).text_color(rgb(if active { p.accent } else { p.dim })))
        .child(
            col()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(
                    row()
                        .gap_1()
                        .child(cut().flex_1().font_weight(FontWeight::SEMIBOLD).child(name))
                        .children(status),
                )
                .child(cut().text_size(px(12.)).text_color(rgb(p.dim)).child(sub)),
        )
}
fn line(p: Colors, label: &'static str, value: impl Into<SharedString>) -> Div {
    let text = value.into();
    row()
        .w_full()
        .items_start()
        .gap_3()
        .child(
            div()
                .w(px(75.))
                .flex_shrink_0()
                .text_color(rgb(p.dim))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(text))
}
fn entry(id: &'static str, name: &'static str, symbol: Glyph, p: Colors) -> Stateful<Div> {
    btn(id, p, false)
        .h(px(32.))
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.top))
        .child(glyph(symbol))
        .child(name)
}
fn action_button(id: &'static str, intent: &Intent, p: Colors) -> Stateful<Div> {
    btn(id, p, false)
        .h(px(32.))
        .border_1()
        .border_color(rgb(p.line))
        .bg(rgb(p.top))
        .child(intent.title())
}
fn action(id: &'static str, intent: Intent, p: Colors, cx: &Context<Shell>) -> Stateful<Div> {
    action_button(id, &intent, p)
        .on_click(cx.listener(move |s, _, w, cx| s.start_plan(intent.clone(), w, cx)))
}
fn copy_btn(
    id: &'static str,
    v: String,
    p: Colors,
    cx: &Context<Shell>,
    detail: Option<Detail>,
) -> Stateful<Div> {
    btn(id, p, false)
        .child(glyph(Glyph::Copy))
        .child("复制")
        .on_click(cx.listener(move |s, _, _, cx| {
            if detail.is_some_and(|guard| !guard.current(s, cx)) {
                return;
            }
            cx.write_to_clipboard(ClipboardItem::new_string(v.clone()));
            s.notice = "已复制".into();
            cx.notify();
        }))
}
fn board_title(text: impl Into<SharedString>) -> Div {
    cut()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(18.))
        .child(text.into())
}
fn mono(text: String, p: Colors) -> Div {
    cut()
        .flex_1()
        .font_family("Consolas")
        .text_color(rgb(p.accent))
        .child(text)
}
impl Hub {
    pub(super) fn rows_ready(&self, tab: &Tab, cx: &App) -> bool {
        !self.waiting_for_trees() && self.controls_ready(tab, cx)
    }

    fn controls_ready(&self, tab: &Tab, cx: &App) -> bool {
        if self.loading
            || !self.error.is_empty()
            || self.compare_picker.is_some()
            || !self.has_source(tab)
        {
            return false;
        }
        let query = self.query.read(cx);
        Listing::filter_ready(&query.content, query.is_composing(), &self.filter)
    }

    fn tree_sort_controls(&self, tab: &Tab, p: Colors, cx: &Context<Shell>) -> Div {
        let owner = Listing::rows(self, tab);
        let available = !self.loading && self.error.is_empty() && self.has_source(tab);
        let mut bar = row()
            .flex_wrap()
            .gap_1()
            .px_2()
            .pb_2()
            .flex_shrink_0()
            .text_size(px(12.))
            .child(div().text_color(rgb(p.dim)).child("排序"));
        for (order, id, label, help) in [
            (
                TreeOrder::Registered,
                "tree-sort-registered",
                "登记",
                "按 Git 工作树登记顺序显示（默认） · Registration order",
            ),
            (
                TreeOrder::Branch,
                "tree-sort-branch",
                "分支",
                "按分支名称排序，无分支的排在最后 · Branch name",
            ),
            (
                TreeOrder::Directory,
                "tree-sort-directory",
                "目录",
                "按工作树目录名排序 · Folder name",
            ),
            (
                TreeOrder::Conflicts,
                "tree-sort-conflicts",
                "冲突优先",
                "按冲突数量从多到少，再列出其他修改、干净和不可用的工作树 · Conflicts and changes first",
            ),
        ] {
            let active = self.tree_order == order;
            bar = bar.child(
                btn(id, p, active)
                    .h(px(24.))
                    .px_1()
                    .aria_label(help)
                    .tooltip(tip(help, p))
                    .child(label)
                    .when(active, |b| probe::instrument(b, &"tree-sort-active".into()))
                    .when(!available, |b| b.cursor_default().opacity(0.45))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        // Ordering remains available while waiting for status
                        // so users can return to the registration immediately.
                        if Listing::controls(s, cx)
                            .is_some_and(|(h, t)| owner == Listing::rows(h, t))
                            && let Some(h) = s.hub.as_mut()
                        {
                            h.order_trees(order);
                            s.focus.focus(w, cx);
                            cx.notify();
                        }
                    })),
            );
        }
        bar
    }

    fn batch_buttons(&self, owner: Listing, p: Colors, cx: &Context<Shell>) -> Div {
        let mut bar = row().gap_2().flex_wrap();
        let Some(picks) = &self.picks else {
            return bar.child(
                entry("branches-batch", "批量管理", Glyph::Layers, p).on_click(owner.batch_click(
                    cx,
                    |s, w, cx| {
                        if let Some(h) = s.hub.as_mut() {
                            h.set_batch(true);
                            s.focus.focus(w, cx);
                            cx.notify();
                        }
                    },
                )),
            );
        };
        // The selected detail and asynchronous badge paints need not walk
        // every local branch. Filter changes recount, clicks update in place.
        let &(count, total) = self.pick_counts.get_or_init(|| {
            self.indexes()
                .iter()
                .filter_map(|i| self.references.get(*i))
                .filter(|r| self.links.selectable(r))
                .fold((0usize, 0usize), |(count, total), r| {
                    (count + usize::from(picks.contains(&r.full_name)), total + 1)
                })
        });
        bar = bar
            .child(
                btn("branches-all", p, false)
                    .child(if count > 0 && count == total {
                        "取消全选"
                    } else {
                        "全选可用项"
                    })
                    .on_click(owner.batch_click(cx, |s, w, cx| {
                        if let Some(h) = s.hub.as_mut() {
                            h.toggle_visible();
                            s.focus.focus(w, cx);
                            cx.notify()
                        }
                    })),
            )
            .child(badge(
                p,
                format!(
                    "已选 {count} · 筛选外 {}",
                    picks.len().saturating_sub(count)
                ),
            ));
        if count > revgrove_operations::DeleteBranchesPlan::MAX_TARGETS {
            bar = bar.child(badge(p, "一次最多 256 项，请缩小范围"));
        } else if count > 0 {
            bar = bar.child(
                btn("branches-preview", p, false)
                    .text_color(rgb(p.red))
                    .child(format!("预览删除 {count} 项"))
                    .on_click(owner.batch_click(cx, |s, w, cx| {
                        if let Some(h) = &s.hub {
                            let targets = h.deletion_targets();
                            if !targets.is_empty() {
                                s.start_plan(Intent::DeleteBranches(targets), w, cx)
                            }
                        }
                    })),
            );
        }
        let controls = bar.child(btn("branches-finish", p, false).child("完成").on_click(
            owner.batch_click(cx, |s, _, cx| {
                if let Some(h) = s.hub.as_mut() {
                    h.set_batch(false);
                    cx.notify()
                }
            }),
        ));
        col().gap_2().child(controls).child(
            div()
                .text_size(px(12.))
                .text_color(rgb(p.dim))
                .child("多选只删除已合并的空闲分支。清理未合并的 head-… 临时分支时请单独选择，预览会核对保留分支。"),
        )
    }
    fn hub_row(
        &self,
        tab: &Tab,
        position: usize,
        i: usize,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        let selected = position == self.selected;
        let (symbol, name, sub) = match self.page {
            Page::Trees => {
                let tree = &self.trees[i];
                let branch = tree.branch.clone().unwrap_or_else(|| {
                    if tree.bare {
                        "裸仓库".into()
                    } else {
                        "分离 HEAD".into()
                    }
                });
                let name = format!(
                    "{}    {}",
                    label(&tree.path),
                    if i == 0 { "· 主工作树" } else { "" }
                );
                let flag = match self.tree_status(i) {
                    TreeStatus::Ready(status, _) if status.conflicts > 0 => "有冲突",
                    TreeStatus::Ready(status, _) if status.dirty => "有修改",
                    TreeStatus::Ready(..) if tree.bare => "只读",
                    TreeStatus::Ready(..) => "干净",
                    TreeStatus::Missing => "离线",
                    TreeStatus::Failed(_) => "不可用",
                    TreeStatus::Checking => "正在检查",
                };
                let divergence = match self.tree_status(i) {
                    TreeStatus::Ready(s, _)
                        if s.upstream.is_some() && (s.ahead != 0 || s.behind != 0) =>
                    {
                        format!("   ↑{} ↓{}", s.ahead, s.behind)
                    }
                    _ => String::new(),
                };
                (
                    if tree.locked.is_some() {
                        Glyph::Lock
                    } else {
                        Glyph::Worktree
                    },
                    name,
                    format!("{branch}   ·   {flag}{divergence}"),
                )
            }
            Page::Branches | Page::Tags => {
                let item = &self.references[i];
                let sym = if let Some(picks) = &self.picks {
                    if !self.links.selectable(item) {
                        Glyph::Lock
                    } else if picks.contains(&item.full_name) {
                        Glyph::Check
                    } else {
                        Glyph::Add
                    }
                } else {
                    match item.kind {
                        RefKind::Local => Glyph::Branch,
                        RefKind::Tag => Glyph::Tag,
                        RefKind::Remote => Glyph::Remote,
                    }
                };
                let tag = if item.current {
                    "当前分支"
                } else if item.kind == RefKind::Local && self.links.occupied(&item.name).is_some() {
                    "已在其他工作树检出"
                } else if !self.links.related(item).is_empty() {
                    "有关联工作树"
                } else if item.kind == RefKind::Remote {
                    "远程跟踪"
                } else {
                    ""
                };
                (
                    sym,
                    item.name.clone(),
                    format!(
                        "{}   {}   {}",
                        short(&item.id),
                        tag,
                        self.links
                            .note(item)
                            .and_then(|s| s.lines().next())
                            .unwrap_or_default()
                    ),
                )
            }
            Page::Stashes => {
                let item = &self.stashes[i];
                (
                    Glyph::Stash,
                    item.message.clone(),
                    format!(
                        "{}    {}",
                        if item.is_recovery() {
                            "本地恢复引用"
                        } else {
                            &item.selector
                        },
                        short(&item.oid)
                    ),
                )
            }
            Page::Index => {
                let entry = &self.flags.entries[i];
                (
                    Glyph::File,
                    entry.path.display().to_string(),
                    entry.flag.label().to_owned(),
                )
            }
            Page::Flow | Page::Objects => {
                (self.page.symbol(), self.page.label().into(), String::new())
            }
            Page::State => {
                let item = &self.state.as_ref().unwrap().conflicts[i];
                (
                    Glyph::Warning,
                    label(&item.path),
                    item.path.display().to_string(),
                )
            }
        };
        let target = ListRow {
            listing: Listing::rows(self, tab),
            position,
            index: i,
        };
        probe::instrument(row().id(target.element()), &("hub-row", position).into())
            .when(self.page == Page::Trees, |d| {
                probe::instrument(d, &("tree-source", i).into())
            })
            .when(selected, |d| {
                let d = probe::instrument(d, &("hub-selected", position).into());
                probe::instrument(d, &("hub-selected-source", i).into())
            })
            .w_full()
            .h(px(57.))
            .cursor_pointer()
            .bg(rgb(if selected { p.sel } else { p.panel }))
            .border_b_1()
            .border_color(rgb(p.line))
            .hover(move |s| s.bg(rgb(if selected { p.sel } else { p.hover })))
            .child(selection_row(
                symbol,
                name,
                sub,
                selected,
                p,
                self.branch_distance(tab, i)
                    .map(|v| v.badge(p, Some(position))),
            ))
            .on_click(cx.listener(move |s, e: &ClickEvent, w, cx| {
                if !target.current(s, cx) {
                    return;
                }
                if let Some(h) = s.hub.as_mut() {
                    h.select(position);
                    if h.picks.is_some() {
                        h.cancel_branch_click();
                        h.toggle_pick(i);
                        s.focus.focus(w, cx);
                    } else if h.page == Page::Branches {
                        let row = Detail::new(h, &s.tabs[s.active], i);
                        let branch = h.references.get(i).filter(|r| {
                            !r.current && matches!(r.kind, RefKind::Local | RefKind::Remote)
                        });
                        let occupied = branch
                            .filter(|r| r.kind == RefKind::Local)
                            .and_then(|r| h.links.occupied(&r.name));
                        let plain = (!s.actions.readonly || occupied.is_some())
                            && branch.is_some()
                            && matches!(e, ClickEvent::Mouse(mouse)
                                if mouse.down.button == MouseButton::Left
                                    && mouse.up.button == MouseButton::Left
                                    && mouse.down.click_count == mouse.up.click_count
                                    && mouse.down.modifiers == gpui::Modifiers::default()
                                    && mouse.up.modifiers == gpui::Modifiers::default());
                        if row.branch_double_click(&mut h.last_branch_click, e.click_count(), plain)
                            && let Some(r) = branch
                        {
                            if let Some(index) = occupied {
                                if let Some(t) = h.trees.get(index).filter(|t| t.prunable.is_some())
                                {
                                    let target = Target::Tree(t.path.clone());
                                    s.open_hub_target(Page::Trees, target, w, cx);
                                } else {
                                    s.open_hub_tree(index, w, cx);
                                }
                            } else if r.kind == RefKind::Local {
                                let (name, oid) = (r.name.clone(), r.id.clone());
                                s.close_hub(w, cx);
                                s.switch_local_branch(&name, &oid, w, cx);
                            } else {
                                let (reference, oid) = (r.full_name.clone(), r.id.clone());
                                s.close_hub(w, cx);
                                s.auto_track_branch(reference, oid, w, cx);
                            }
                        }
                    } else if h.page == Page::Trees {
                        let now = Detail::new(h, &s.tabs[s.active], i);
                        if now.double_click(&mut h.last_tree_click, e.click_count() >= 2) {
                            s.open_hub_tree(i, w, cx);
                        }
                    } else if e.click_count() >= 2 && h.page == Page::Index {
                        s.review_index_flag(i, cx);
                    } else if e.click_count() >= 2
                        && h.page == Page::State
                        && let Some(path) = h
                            .state
                            .as_ref()
                            .and_then(|state| state.conflicts.get(i))
                            .map(|e| e.path.clone())
                    {
                        s.inspect_conflict(path, w, cx)
                    }
                }
                cx.notify()
            }))
    }
}
impl Shell {
    fn edit_tree_selection<'a>(
        &self,
        h: &'a Hub,
        index: usize,
        intent: &Intent,
    ) -> Option<&'a Arc<revgrove_operations::WorktreeSelection>> {
        if self.actions.readonly || self.actions.busy || self.plan.is_some() {
            return None;
        }
        let tab = self.tabs.get(self.active).filter(|tab| h.has_source(tab))?;
        h.tree_action_selection(index, &tab.repo.as_ref()?.root, intent)
    }
    fn tree_action(
        &self,
        h: &Hub,
        index: usize,
        ids: (&'static str, &'static str),
        intent: Intent,
        p: Colors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let Some(shown) = self.edit_tree_selection(h, index, &intent).cloned() else {
            return action_button(ids.1, &intent, p)
                .cursor_default()
                .opacity(0.45);
        };
        let generation = h.request.generation;
        let guard = Detail::new(h, &self.tabs[self.active], index);
        action_button(ids.0, &intent, p).on_click(guard.click(cx, move |s, _, w, cx| {
            if s.hub.as_ref().is_some_and(|current| {
                current.request.generation == generation
                    && s.edit_tree_selection(current, index, &intent)
                        .is_some_and(|live| Arc::ptr_eq(live, &shown))
            }) {
                s.start_tree_write(intent.clone(), shown.clone(), w, cx);
            }
        }))
    }
    fn tree_controls(&self, h: &Hub, idx: usize, p: Colors, cx: &Context<Self>) -> Div {
        let guard = Detail::new(h, &self.tabs[self.active], idx);
        let tree = &h.trees[idx];
        let path = &tree.path;
        let current = self.tabs[self.active]
            .repo
            .as_ref()
            .is_some_and(|r| r.root == *path);
        let status = h.tree_status(idx);
        let marker = (status.paint_key(), idx);
        let mut card = col()
            .id(("tree-selection", idx))
            .gap_3()
            .child(
                probe::instrument(row().id(marker), &marker.into())
                    .gap_2()
                    .child(board_title(label(path)))
                    .when(current, |d| d.child(badge(p, "当前")))
                    .when(idx == 0, |d| d.child(badge(p, "主工作树")))
                    .when(tree.locked.is_some(), |d| d.child(badge(p, "已锁定"))),
            )
            .child(line(p, "目录", path.display().to_string()))
            .child(line(
                p,
                "分支",
                tree.branch.clone().unwrap_or_else(|| {
                    if tree.bare {
                        "裸仓库".into()
                    } else {
                        "分离 HEAD".into()
                    }
                }),
            ));
        if let Some(id) = &tree.head {
            card = card.child(
                row()
                    .gap_2()
                    .child(div().text_color(rgb(p.dim)).w(px(75.)).child("HEAD"))
                    .child(mono(id.clone(), p))
                    .child(copy_btn("copy-tree-head", id.clone(), p, cx, Some(guard))),
            );
        }
        // Keep the same slots while the worker resolves the path. A different
        // element ID prevents a press on a disabled slot becoming a click.
        let open = status.can_open(tree);
        let checking = h.tree_reveal == Some(Reveal::Checking(guard));
        let rejected = h.tree_reveal == Some(Reveal::Rejected(guard))
            || (open && matches!(status, TreeStatus::Ready(_, None)));
        let reveal =
            open && matches!(status, TreeStatus::Ready(_, Some(_))) && !checking && !rejected;
        let mut tools = row()
            .gap_2()
            .flex_wrap()
            .pt_2()
            .child(
                primary(
                    if open {
                        "tree-open"
                    } else {
                        "tree-open-disabled"
                    },
                    p,
                )
                .child(glyph(Glyph::Open))
                .child("打开工作树")
                .when(!open, |d| d.cursor_default().opacity(0.45))
                .when(open, |d| {
                    d.on_click(guard.click(cx, move |s, _, w, cx| {
                        if s.hub.as_ref().is_some_and(|hub| {
                            hub.trees
                                .get(idx)
                                .is_some_and(|tree| hub.tree_status(idx).can_open(tree))
                        }) {
                            s.open_hub_tree(idx, w, cx);
                        }
                    }))
                }),
            )
            .child(
                entry(
                    if reveal {
                        "tree-explorer"
                    } else {
                        "tree-explorer-disabled"
                    },
                    "在资源管理器中定位",
                    Glyph::Folder,
                    p,
                )
                .when(!reveal, |d| d.cursor_default().opacity(0.45))
                .when(reveal, |d| {
                    d.on_click(guard.click(cx, move |s, _, w, cx| guard.reveal(s, w, cx)))
                }),
            );
        if let Some(name) = &tree.branch
            && tree.head.is_some()
        {
            let full = format!("refs/heads/{name}");
            tools = tools.child(entry("tree-branch", "查看分支", Glyph::Branch, p).on_click(
                guard.click(cx, move |s, _, w, cx| {
                    s.open_hub_target(Page::Branches, Target::Reference(full.clone()), w, cx)
                }),
            ));
        }
        if let Some(head) = tree.head.clone() {
            tools = tools.child(entry("tree-jump", "定位提交", Glyph::History, p).on_click(
                guard.click(cx, move |s, _, w, cx| {
                    s.close_hub(w, cx);
                    s.jump(&head, w, cx);
                }),
            ));
        }
        if let Some(head) = tree.head.clone()
            && !current
            && self.tabs[self.active]
                .repo
                .as_ref()
                .and_then(|r| r.head.as_ref())
                .is_some()
        {
            let name = label(path);
            tools = tools.child(
                entry("tree-compare", "比较 HEAD", Glyph::Split, p).on_click(
                    guard.click(cx, move |s, _, w, cx| {
                        s.ui_compare_head(head.clone(), name.clone(), w, cx)
                    }),
                ),
            );
        }
        card = card.child(tools).child(
            copy_btn(
                "copy-tree-path",
                path.display().to_string(),
                p,
                cx,
                Some(guard),
            )
            .child("路径"),
        );
        if !self.actions.readonly && idx != 0 {
            let mut controls = row().flex_wrap().gap_2();
            let command =
                |id, disabled, intent| self.tree_action(h, idx, (id, disabled), intent, p, cx);
            if tree.locked.is_some() {
                controls = controls.child(command(
                    "tree-unlock",
                    "tree-unlock-disabled",
                    Intent::Unlock(path.clone()),
                ));
            } else {
                controls = controls.child(command(
                    "tree-lock",
                    "tree-lock-disabled",
                    Intent::Lock(path.clone()),
                ));
                if !current && tree.prunable.is_none() {
                    controls = controls
                        .child(command(
                            "tree-move",
                            "tree-move-disabled",
                            Intent::Move(path.clone()),
                        ))
                        .child(
                            command(
                                "tree-remove",
                                "tree-remove-disabled",
                                Intent::Remove(path.clone()),
                            )
                            .text_color(rgb(p.red)),
                        );
                }
            }
            card = card.child(controls);
        }
        // All variable-height content follows the controls. A long upstream,
        // error or lock reason must not move a button under the pointer.
        if !self.actions.readonly
            && idx != 0
            && matches!(status, TreeStatus::Ready(..) | TreeStatus::Missing)
            && h.tree_write_identity(idx).is_none()
        {
            card = card.child(div().text_color(rgb(p.red)).child(
                "未能核实列表中的工作树目录或 Git 登记，写操作已停用。请核对位置后按 F5 刷新。",
            ));
        }
        if checking {
            card = card.child(div().text_color(rgb(p.dim)).child("正在核对工作树目录…"));
        } else if rejected {
            card = card.child(
                div()
                    .text_color(rgb(p.red))
                    .child("无法确认原工作树，已停止定位。请核对目录后按 F5 刷新。"),
            );
        }
        match status {
            TreeStatus::Ready(sum, _) => {
                if !tree.bare {
                    card = card.child(line(
                        p,
                        "本地状态",
                        if sum.conflicts > 0 {
                            format!("{} 项冲突", sum.conflicts)
                        } else if sum.dirty {
                            "有本地修改".into()
                        } else {
                            "干净".into()
                        },
                    ));
                }
                if let Some(up) = &sum.upstream {
                    card = card.child(line(
                        p,
                        "上游",
                        format!("{up}    ↑ {}    ↓ {}", sum.ahead, sum.behind),
                    ));
                }
            }
            TreeStatus::Failed(err) => {
                card = card.child(div().text_color(rgb(p.red)).child(err.clone()))
            }
            TreeStatus::Missing => {
                card = card.child(div().text_color(rgb(p.dim)).child(
                    if self.actions.readonly || idx == 0 {
                        "工作树目录离线，请恢复连接后刷新。"
                    } else if tree.locked.is_some() {
                        "工作树目录离线，请恢复连接后再解锁。"
                    } else {
                        "工作树目录离线，可锁定以防止清理登记。"
                    },
                ))
            }
            TreeStatus::Checking => {
                card = card.child(div().text_color(rgb(p.dim)).child(
                    if h.statuses.scheduled(idx) {
                        "正在读取工作树状态…"
                    } else {
                        "已有检查在进行，下一项优先检查当前选择。"
                    },
                ))
            }
        }
        if let Some(reason) = tree.locked.as_ref().filter(|r| !r.is_empty()) {
            card = card.child(line(p, "锁定原因", reason.clone()));
        }
        if let Some(reason) = &tree.prunable {
            card = card.child(line(p, "失效原因", reason.clone()));
        }
        col().flex_shrink_0().child(
            div()
                .id(("tree-request", h.request.generation as usize))
                .child(card),
        )
    }
    fn flag_controls(&self, h: &Hub, index: usize, p: Colors, cx: &Context<Self>) -> Div {
        let entry = &h.flags.entries[index];
        let mut card=col().gap_3()
            .child(board_title(entry.flag.label().to_owned()))
            .child(line(p,"路径",entry.path.display().to_string()))
            .child(line(p,"模式",entry.mode.clone()))
            .child(line(p,"暂存对象",entry.object.clone()))
            .child(div().text_color(rgb(p.dim)).child("索引标记可能使工作区修改不显示。还原检查仅移除列出的标记，不覆盖文件，不暂存修改。"));
        if !entry.regular() {
            return card.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("链接、子模块和稀疏目录仅可查看。"),
            );
        }
        let mut actions = row().gap_2().flex_wrap();
        if !h.reviewing {
            actions = actions.child(
                btn("review-index-flag", p, false)
                    .child(glyph(Glyph::Search))
                    .child("核对原始内容")
                    .on_click(cx.listener(move |s, _, _, cx| s.review_index_flag(index, cx))),
            );
        }
        if h.flags.blocked.is_none() && !self.actions.readonly && !h.reviewing {
            actions = actions.child(action(
                "restore-index-flag",
                Intent::IndexFlag(revgrove_operations::FlagAction::Restore(entry.clone())),
                p,
                cx,
            ));
        }
        if h.reviewing {
            card = card.child("正在核对文件与索引…");
        } else if let Some((i, result)) = &h.reviewed
            && *i == index
        {
            card = card.child(match result {
                Ok(text) => div().text_color(rgb(p.accent)).child(text.clone()),
                Err(text) => div().text_color(rgb(p.red)).child(text.clone()),
            });
        }
        card.child(actions)
    }
    fn ref_controls(&self, h: &Hub, idx: usize, p: Colors, cx: &Context<Self>) -> Div {
        let guard = Detail::new(h, &self.tabs[self.active], idx);
        let item = &h.references[idx];
        let id = item.id.clone();
        let title = item.name.clone();
        let compare = id.clone();
        let source = item.clone();
        let jump = id.clone();
        let name = title.clone();
        let mut card = col()
            .gap_3()
            .child(
                row()
                    .gap_2()
                    .child(board_title(title.clone()).flex_1())
                    .children(
                        h.branch_distance(&self.tabs[self.active], idx)
                            .map(|v| v.badge(p, None)),
                    ),
            )
            .child(line(p, "引用", item.full_name.clone()))
            .child(row().gap_2().child(mono(id.clone(), p)).child(copy_btn(
                "copy-ref-sha",
                id.clone(),
                p,
                cx,
                Some(guard),
            )))
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        entry("ref-jump", "在提交图中定位", Glyph::History, p).on_click(
                            guard.click(cx, move |s, _, w, cx| {
                                s.close_hub(w, cx);
                                s.jump(&jump, w, cx)
                            }),
                        ),
                    )
                    .child(
                        entry("ref-compare", "与 HEAD 比较", Glyph::Split, p).on_click(
                            guard.click(cx, move |s, _, w, cx| {
                                s.ui_compare_head(compare.clone(), name.clone(), w, cx)
                            }),
                        ),
                    )
                    .child(
                        entry("ref-compare-other", "与其他引用比较…", Glyph::Split, p).on_click(
                            guard.click(cx, move |s, _, w, cx| {
                                if s.hub.as_ref().is_some_and(|h| {
                                    !h.loading && h.references.get(idx) == Some(&source)
                                }) {
                                    s.open_ref_comparison(source.clone(), w, cx)
                                }
                            }),
                        ),
                    ),
            );
        let mut scope = row().gap_2().flex_wrap();
        for (exclude, action_id, label) in [
            (false, "ref-include", "包含此引用的历史"),
            (true, "ref-exclude", "排除此引用起点"),
        ] {
            let full_name = item.full_name.clone();
            scope = scope.child(
                entry(action_id, label, Glyph::Filter, p)
                    .tooltip(tip(
                        if exclude {
                            "从提交图的遍历起点排除该引用，保留其他引用可达的提交"
                        } else {
                            "从该引用浏览，可叠加其他引用，不切换分支"
                        },
                        p,
                    ))
                    .on_click(guard.click(cx, move |s, _, w, cx| {
                        s.close_hub(w, cx);
                        s.filter_history_ref(full_name.clone(), exclude, w, cx);
                    })),
            );
        }
        card = card.child(scope);
        if let Some(controls) = h.upstream_controls(guard, item, p, cx) {
            card = card.child(controls);
        } else if let Some(up) = &item.upstream {
            card = card.child(line(p, "上游", up.clone()));
        }
        if let Some(note) = h.links.note(item) {
            card = card.child(
                col()
                    .id("branch-note")
                    .max_h(px(80.))
                    .overflow_y_scroll()
                    .child(line(p, "本仓说明", note.to_owned())),
            );
        } else if item.kind == RefKind::Local
            && h.links
                .directory
                .as_ref()
                .is_none_or(|d| !d.editable(&title))
        {
            card = card.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("无法安全读取唯一的分支说明，已停用编辑。"),
            );
        }
        let mut buttons = row().gap_2().flex_wrap();
        let occupied = (item.kind == RefKind::Local)
            .then(|| h.links.occupied(&title))
            .flatten();
        if let Some(index) = occupied {
            let other = &h.trees[index];
            let path = other.path.clone();
            card = card.child(line(p, "使用位置", path.display().to_string()));
            if other.prunable.is_none() && !item.current {
                buttons = buttons.child(
                    entry("open-occupied", "打开关联工作树", Glyph::Worktree, p).on_click(
                        guard.click(cx, move |s, _, w, cx| s.open_hub_tree(index, w, cx)),
                    ),
                );
            }
            buttons = buttons.child(
                entry("ref-tree-details", "管理工作树", Glyph::Layers, p).on_click(guard.click(
                    cx,
                    move |s, _, w, cx| {
                        s.open_hub_target(Page::Trees, Target::Tree(path.clone()), w, cx)
                    },
                )),
            );
        }
        let related = h.links.related(item);
        if !related.is_empty() {
            let caption = if item.kind == RefKind::Tag {
                "同一提交的分离工作树"
            } else {
                "跟踪此远程分支的工作树"
            };
            let mut matches = col()
                .id("ref-tree-list")
                .max_h(px(102.))
                .overflow_y_scroll()
                .gap_1();
            for &index in related {
                let tree = &h.trees[index];
                let path = tree.path.clone();
                let text = tree.branch.clone().unwrap_or_else(|| label(&path));
                matches = matches.child(
                    row()
                        .gap_2()
                        .flex_shrink_0()
                        .child(cut().flex_1().child(format!("{text} · {}", path.display())))
                        .when(tree.prunable.is_none(), |r| {
                            r.child(btn(("ref-linked", index), p, false).child("打开").on_click(
                                guard.click(cx, move |s, _, w, cx| s.open_hub_tree(index, w, cx)),
                            ))
                        })
                        .child(
                            btn(("ref-inspect", index), p, false)
                                .child("管理")
                                .on_click(guard.click(cx, move |s, _, w, cx| {
                                    s.open_hub_target(
                                        Page::Trees,
                                        Target::Tree(path.clone()),
                                        w,
                                        cx,
                                    )
                                })),
                        ),
                );
            }
            card = card.child(
                col()
                    .gap_1()
                    .child(div().text_color(rgb(p.dim)).child(caption))
                    .child(matches),
            );
        }
        if !self.actions.readonly && h.picks.is_none() {
            let checkout = self.tabs[self.active]
                .repo
                .as_ref()
                .filter(|r| !r.bare && r.head.is_some());
            if !self.actions.busy && checkout.is_some() {
                let origin = title.clone();
                let reference = item.clone();
                buttons = buttons.child(
                    entry("ref-custom", "针对此引用运行动作…", Glyph::Terminal, p).on_click(
                        guard.click(cx, move |s, _, w, cx| {
                            s.close_hub(w, cx);
                            s.open_custom(
                                crate::custom_action::Target::Reference(reference.clone()),
                                w,
                                cx,
                            )
                        }),
                    ),
                );
                match item.kind {
                    RefKind::Local => {
                        buttons = buttons.child(
                            entry("publish-branch", "发布为新远程分支…", Glyph::Push, p).on_click(
                                guard.click(cx, move |s, _, w, cx| {
                                    s.close_hub(w, cx);
                                    s.publish_branch(origin.clone(), w, cx)
                                }),
                            ),
                        )
                    }
                    RefKind::Tag => {
                        buttons = buttons.child(
                            entry("publish-tag", "发布为新远程标签…", Glyph::Push, p).on_click(
                                guard.click(cx, move |s, _, w, cx| {
                                    s.close_hub(w, cx);
                                    s.publish_tag(origin.clone(), w, cx)
                                }),
                            ),
                        )
                    }
                    RefKind::Remote => {
                        if origin.contains('/') {
                            buttons = buttons.child(
                                entry("fetch-tracking", "抓取此跟踪分支…", Glyph::Fetch, p)
                                    .on_click(guard.click(cx, move |s, _, w, cx| {
                                        s.close_hub(w, cx);
                                        s.fetch_tracking(origin.clone(), w, cx)
                                    })),
                            );
                        }
                    }
                }
            }
            match item.kind {
                RefKind::Local => {
                    if h.links
                        .directory
                        .as_ref()
                        .is_some_and(|d| d.editable(&title))
                    {
                        buttons = buttons.child(guard.action(
                            "branch-description",
                            Intent::Description {
                                branch: title.clone(),
                                target: id.clone(),
                                before: h.links.note(item).map(str::to_owned),
                            },
                            p,
                            cx,
                        ));
                    }
                    if !item.current && occupied.is_none() {
                        let active = &self.tabs[self.active];
                        if !self.actions.busy
                            && checkout.is_some()
                            && let Some(target) = active
                                .selected
                                .and_then(|idx| active.history.commits.get(idx))
                                .map(|commit| commit.id.clone())
                            && target != id
                        {
                            let branch = title.clone();
                            buttons = buttons.child(
                                entry("move-branch-reviewed", "移到选定提交…", Glyph::Forward, p)
                                    .tooltip(tip(
                                        format!(
                                            "预览将分支移动到 {} · 不检出并保留恢复引用",
                                            short(&target)
                                        ),
                                        p,
                                    ))
                                    .on_click(guard.click(cx, move |s, _, w, cx| {
                                        let tab = &s.tabs[s.active];
                                        if tab
                                            .selected
                                            .and_then(|i| tab.history.commits.get(i))
                                            .is_none_or(|commit| commit.id != target)
                                        {
                                            return;
                                        }
                                        s.close_hub(w, cx);
                                        s.open_branch_move(
                                            target.clone(),
                                            Some(branch.clone()),
                                            w,
                                            cx,
                                        );
                                    })),
                            );
                        }
                        if checkout.is_some() {
                            let branch = title.clone();
                            buttons = buttons.child(
                                entry("ref-switch", "预览切换…", Glyph::Branch, p)
                                    .tooltip(tip(
                                        "先检查受影响的文件。也可双击分支直接尝试切换。",
                                        p,
                                    ))
                                    .on_click(guard.click(cx, move |s, _, w, cx| {
                                        s.close_hub(w, cx);
                                        s.offer_switch(&branch, w, cx);
                                    })),
                            );
                        }
                        buttons = buttons.child(guard.action(
                            "ref-worktree",
                            Intent::Add {
                                start: id.clone(),
                                source: Start::Local,
                                branch: title.clone(),
                            },
                            p,
                            cx,
                        ));
                    }
                    if item.current || occupied.is_none() {
                        buttons = buttons.child(guard.action(
                            "rename-branch",
                            Intent::Rename(title.clone()),
                            p,
                            cx,
                        ));
                    }
                    if !item.current && occupied.is_none() {
                        buttons = buttons.child(
                            guard
                                .action("delete-branch", Intent::DeleteBranch(title.clone()), p, cx)
                                .text_color(rgb(p.red)),
                        );
                    } else if item.current && title.starts_with("head-") {
                        buttons = buttons.child(badge(p, "当前分支，请先切换再删除"));
                    }
                }
                RefKind::Remote => {
                    if checkout.is_some() {
                        let local = title
                            .split_once('/')
                            .map(|(_, name)| name.to_owned())
                            .unwrap_or_default();
                        let intent = Intent::Checkout(revgrove_operations::CheckoutAction::Track {
                            remote: title.clone(),
                            branch: local,
                            switch: true,
                        });
                        buttons = buttons.child(
                            entry("ref-track", "新建跟踪分支…", Glyph::Branch, p).on_click(
                                guard.click(cx, move |s, _, w, cx| {
                                    s.start_plan(intent.clone(), w, cx)
                                }),
                            ),
                        );
                    }
                    buttons = buttons.child(guard.action(
                        "track-worktree",
                        Intent::Add {
                            start: id.clone(),
                            source: Start::Track,
                            branch: title.clone(),
                        },
                        p,
                        cx,
                    ))
                }
                RefKind::Tag => {
                    buttons = buttons.child(guard.action(
                        "tag-worktree",
                        Intent::Add {
                            start: id.clone(),
                            source: Start::Tag,
                            branch: title.clone(),
                        },
                        p,
                        cx,
                    ));
                    if !self.actions.busy && checkout.is_some() {
                        let tag = title.clone();
                        buttons = buttons.child(
                            entry(
                                "remove-tags-reviewed",
                                "批量移除并保留恢复引用…",
                                Glyph::Tag,
                                p,
                            )
                            .on_click(guard.click(
                                cx,
                                move |s, _, w, cx| {
                                    s.close_hub(w, cx);
                                    s.open_tag_removal(vec![tag.clone()], w, cx);
                                },
                            )),
                        );
                    }
                    buttons = buttons.child(
                        guard
                            .action("delete-tag", Intent::DeleteTag(title.clone()), p, cx)
                            .text_color(rgb(p.red)),
                    )
                }
            }
            if !item.current
                && checkout.is_some_and(|r| r.branch.is_some() || r.head.as_ref() != Some(&id))
            {
                buttons = buttons.child(guard.action(
                    "ref-detach",
                    Intent::Checkout(revgrove_operations::CheckoutAction::Detach(id.clone())),
                    p,
                    cx,
                ));
            }
            if !item.current
                && self.tabs[self.active]
                    .repo
                    .as_ref()
                    .is_some_and(|r| !r.bare)
            {
                buttons = buttons
                    .child(guard.action(
                        "merge-ref",
                        Intent::Sequence(Action::Merge(id.clone())),
                        p,
                        cx,
                    ))
                    .child(guard.action("rebase-ref", Intent::Sequence(Action::Rebase(id)), p, cx));
            }
        }
        card.child(buttons)
    }
    fn stash_controls(&self, e: &StashEntry, p: Colors, cx: &Context<Self>) -> Div {
        let stamp = chrono::DateTime::from_timestamp(e.timestamp, 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let mut card = col()
            .gap_3()
            .child(board_title(if e.is_recovery() {
                "本地恢复引用".into()
            } else {
                e.selector.clone()
            }))
            .child(div().child(e.message.clone()))
            .child(line(p, "时间", stamp))
            .child(mono(e.oid.clone(), p))
            .child(div().text_color(rgb(p.dim)).child(if e.is_recovery() {
                "此快照已从储藏列表移除。本地恢复引用仍保留提交，可以将它重新加入列表。"
            } else {
                "同仓库的工作树共享储藏列表。应用后保留原储藏。"
            }));
        if let Some(base) = e.parents.first().cloned() {
            let b = e.oid.clone();
            let title = format!("{} · 工作目录相对创建时的 HEAD", e.selector);
            card = card.child(row().child(
                entry("view-stash", "查看改动", Glyph::Split, p).on_click(cx.listener(
                    move |s, _, w, cx| s.compare_oid(base.clone(), b.clone(), title.clone(), w, cx),
                )),
            ));
        }
        if e.is_recovery() {
            return card.child(
                row()
                    .gap_2()
                    .child(
                        copy_btn("copy-stash-ref", e.selector.clone(), p, cx, None)
                            .tooltip(tip(e.selector.clone(), p)),
                    )
                    .when(!self.actions.readonly, |d| {
                        d.child(action(
                            "stash-recover",
                            Intent::Stash(StashAction::Restore { entry: e.clone() }),
                            p,
                            cx,
                        ))
                    }),
            );
        }
        if !self.actions.readonly {
            card = card.child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(action(
                        "stash-apply",
                        Intent::Stash(StashAction::Apply {
                            entry: e.clone(),
                            restore_index: false,
                        }),
                        p,
                        cx,
                    ))
                    .child(action(
                        "stash-index",
                        Intent::Stash(StashAction::Apply {
                            entry: e.clone(),
                            restore_index: true,
                        }),
                        p,
                        cx,
                    ))
                    .child(action(
                        "stash-branch",
                        Intent::Stash(StashAction::Branch {
                            entry: e.clone(),
                            name: String::new(),
                        }),
                        p,
                        cx,
                    ))
                    .child(action(
                        "stash-pop",
                        Intent::Stash(StashAction::ApplyThenReview { entry: e.clone() }),
                        p,
                        cx,
                    ))
                    .child(
                        action(
                            "stash-drop",
                            Intent::Stash(StashAction::Drop { entry: e.clone() }),
                            p,
                            cx,
                        )
                        .text_color(rgb(p.red)),
                    ),
            );
        }
        card
    }
    fn state_controls(
        &self,
        state: &sequence::State,
        hub: &Hub,
        index: Option<usize>,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let undoable = &hub.undoable;
        let mut card = col()
            .gap_3()
            .child(board_title(
                state
                    .kind
                    .map(|k| format!("正在{}", k.label()))
                    .unwrap_or_else(|| {
                        if state.conflicts.is_empty() {
                            "当前没有进行中的操作".into()
                        } else {
                            "未合并的索引".into()
                        }
                    }),
            ))
            .child(line(
                p,
                "未解决",
                format!("{} 个文件", state.conflicts.len()),
            ));
        if let Some(original) = &state.original_branch {
            card = card.child(line(p, "原分支", original.clone()));
        }
        if let Some(id) = &state.current {
            card = card.child(line(p, "当前提交", id.clone()));
        }
        if state.kind.is_some() || !state.conflicts.is_empty() {
            card = card.child(line(
                p,
                "其他修改",
                format!(
                    "已暂存 {} 个 · 未暂存或未跟踪 {} 个",
                    state.staged.len(),
                    state.unstaged.len()
                ),
            ));
        }
        if let Some(reason) = &state.reason {
            card = card.child(div().text_color(rgb(p.dim)).child(reason.clone()))
        }
        if let Some(i) = index
            && let Some(conflict) = state.conflicts.get(i)
        {
            let path = conflict.path.clone();
            let locate = path.clone();
            let tab = &self.tabs[self.active];
            let visit = tab.visited;
            let guard = Detail::new(hub, tab, i);
            card = card
                .child(line(p, "文件", path.display().to_string()))
                .child(
                    row()
                        .id(guard.element())
                        .gap_2()
                        .flex_wrap()
                        .child(
                            primary("conflict-inspect", p)
                                .child(glyph(Glyph::Split))
                                .child("比较与解决冲突")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.inspect_conflict(path.clone(), w, cx)
                                })),
                        )
                        .child(
                            entry("conflict-locate", "在资源管理器中定位", Glyph::Folder, p)
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.locate_conflict_file(
                                        locate.clone(),
                                        move |s, t, name, cx| {
                                            t.visited == visit
                                                && s.conflict.is_none()
                                                && guard.current(s, cx)
                                                && s.hub
                                                    .as_ref()
                                                    .and_then(|h| h.state.as_ref())
                                                    .and_then(|state| state.conflicts.get(i))
                                                    .is_some_and(|c| c.path == name)
                                        },
                                        cx,
                                    )
                                })),
                        ),
                );
        }
        if !self.actions.readonly {
            card = card.child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .when(state.can_continue, |d| {
                        d.child(action("resume", Intent::Sequence(Action::Continue), p, cx))
                    })
                    .when(state.can_skip, |d| {
                        d.child(action("skip", Intent::Sequence(Action::Skip), p, cx))
                    })
                    .when(state.can_abort, |d| {
                        d.child(
                            action("abort", Intent::Sequence(Action::Abort), p, cx)
                                .text_color(rgb(p.red)),
                        )
                    }),
            );
        }
        if !self.actions.readonly && !undoable.is_empty() {
            card = card.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("本次操作可撤销的冲突解决"),
            );
            for (idx, path) in undoable.iter().cloned().enumerate() {
                let intent = Intent::UndoResolution(path.clone());
                card = card.child(
                    row()
                        .gap_2()
                        .child(glyph(Glyph::File))
                        .child(cut().flex_1().child(path.display().to_string()))
                        .child(
                            btn(("undo-resolution", idx), p, true)
                                .child(glyph(Glyph::Restore))
                                .child("撤销解决")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.start_plan(intent.clone(), w, cx)
                                })),
                        ),
                );
            }
        }
        if let Some(reason) = &state.discard_reason {
            card = card.child(div().text_color(rgb(p.dim)).child(reason.clone()))
        }
        card
    }
    pub fn hub_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let h = self.hub.as_ref()?;
        let t = self.tabs.get(self.active)?;
        let stale = !h.loading
            && h.error.is_empty()
            && matches!(h.page, Page::Trees | Page::Branches | Page::Tags)
            && !h.has_source(t);
        if let Some(picker) = &h.compare_picker {
            return Some(picker.comparison_view(p, cx));
        }
        let indexes = h.indexes();
        let count = indexes.len();
        let selected = indexes.get(h.selected).copied();
        let mut header = bar(p).h(px(53.)).gap_1().px_3();
        for page in [
            Page::Trees,
            Page::Branches,
            Page::Tags,
            Page::Stashes,
            Page::Index,
            Page::Flow,
            Page::State,
            Page::Objects,
        ] {
            header = header.child(
                btn(page.id(), p, h.page == page)
                    .child(glyph(page.symbol()))
                    .aria_label(page.label())
                    .tooltip(tip(page.label(), p))
                    .when(!self.nav.compact || h.page == page, |b| {
                        b.child(page.label())
                    })
                    .on_click(cx.listener(move |s, _, w, cx| s.open_hub(page, w, cx))),
            );
        }
        header = header
            .child(div().flex_1())
            .child(
                btn("reload-hub", p, false)
                    .child(glyph(Glyph::Refresh))
                    .tooltip(tip("刷新   F5", p))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.reload_hub();
                        cx.notify()
                    })),
            )
            .child(
                btn("close-hub", p, false)
                    .child(glyph(Glyph::Close))
                    .tooltip(tip("关闭   Esc", p))
                    .on_click(cx.listener(|s, _, w, cx| s.close_hub(w, cx))),
            );
        let mut sidebar = col()
            .w(relative(0.34))
            .min_w(px(235.))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .border_r_1()
            .border_color(rgb(p.line))
            .child(
                probe::instrument(row().id("hub-filter"), &"hub-filter".into())
                    .h(px(53.))
                    .px_3()
                    .flex_shrink_0()
                    .child(input_field(&h.query, p)),
            );
        let options = ScopeFilter::options(h.page);
        if !options.is_empty() {
            let mut filters = row().flex_wrap().gap_1().px_2().pb_2().flex_shrink_0();
            let owner = (h.tab, h.page, h.request.generation);
            for &(scope, key, label) in options {
                filters = filters.child(
                    btn(key, p, h.scope == scope)
                        .px_1()
                        .h(px(24.))
                        .text_size(px(12.))
                        .child(label)
                        .when(h.page == Page::Trees && h.scope == scope, |b| {
                            probe::instrument(b, &"tree-filter-active".into())
                        })
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if let Some(h) = s.hub.as_mut()
                                && (h.tab, h.page, h.request.generation) == owner
                            {
                                if h.page != Page::Trees || h.scope != scope {
                                    h.scope = scope;
                                    h.reset_rows();
                                }
                                s.focus.focus(w, cx);
                                cx.notify()
                            }
                        })),
                );
            }
            sidebar = sidebar.child(filters);
        }
        if h.page == Page::Trees {
            sidebar = sidebar.child(h.tree_sort_controls(t, p, cx));
        }
        let left = if count == 0 || h.loading || !h.error.is_empty() || stale {
            sidebar.child(div().p_4().text_color(rgb(p.dim)).child(if h.loading {
                "读取中…"
            } else if h.waiting_for_trees() {
                "正在检查工作树…"
            } else {
                "暂无匹配项"
            }))
        } else {
            let list = uniform_list(
                "hub-list",
                count,
                cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                    s.request_branch_distances(&indexes, range.clone(), cx);
                    let (Some(h), Some(tab)) = (&s.hub, s.tabs.get(s.active)) else {
                        return vec![];
                    };
                    if !Arc::ptr_eq(&indexes, &h.indexes()) {
                        return vec![];
                    }
                    range
                        .filter_map(|i| indexes.get(i).map(|&n| h.hub_row(tab, i, n, p, cx)))
                        .collect()
                }),
            );
            sidebar.child(scroll_list("hub-rail", list, &h.scroll, p, cx))
        };
        let mut right = col()
            .id("hub-details")
            .flex_1()
            .overflow_y_scroll()
            .p_5()
            .gap_4();
        if !self.actions.readonly && !h.loading && h.error.is_empty() && !stale {
            let mut tools = row().gap_2().flex_wrap();
            match h.page {
                Page::Trees => {
                    tools = tools
                        .child(
                            primary("tree-add", p)
                                .child(glyph(Glyph::Add))
                                .child("添加工作树")
                                .on_click(cx.listener(|s, _, w, cx| s.start_tree(None, w, cx))),
                        )
                        .child(action("tree-repair", Intent::Repair, p, cx))
                        .child(action("tree-prune", Intent::Prune(false), p, cx))
                        .child(action("tree-prune-now", Intent::Prune(true), p, cx));
                }
                Page::Branches => {
                    if h.picks.is_none() {
                        tools =
                            tools.child(entry("hub-branch", "新建分支", Glyph::Add, p).on_click(
                                cx.listener(|s, _, w, cx| {
                                    s.close_hub(w, cx);
                                    s.dialog(actions::Op::Branch, w, cx)
                                }),
                            ));
                        tools = tools
                            .child(entry("branch-flow", "Git Flow", Glyph::Split, p).on_click(
                                cx.listener(|s, _, w, cx| s.open_hub(Page::Flow, w, cx)),
                            ));
                    }
                    let owner = Listing::rows(h, t);
                    let buttons =
                        h.batch_buttons(owner, p, cx)
                            .id(owner.element("hub-batch", 0, 0));
                    // A virtual list can show the same first nine rows before
                    // and after a filter. Report counts only once the input
                    // and the model agree. Keep the real element ID unchanged.
                    let buttons = if h.scope == ScopeFilter::Free && h.rows_ready(t, cx) {
                        let key: ElementId = match (&h.picks, h.pick_counts.get()) {
                            (Some(picks), Some(&(picked, eligible))) => {
                                let hidden = picks.len().saturating_sub(picked);
                                let bytes = h.filter.len();
                                SharedString::from(format!(
                                    "branches-free-batch-{bytes}-{count}-{eligible}-{picked}-{hidden}"
                                )).into()
                            }
                            _ => ("branches-free-rows", count).into(),
                        };
                        probe::instrument(buttons, &key)
                    } else {
                        buttons
                    };
                    tools = tools.child(buttons);
                }
                Page::Tags => {
                    if let Some(head) = t.repo.as_ref().and_then(|r| r.head.clone()) {
                        tools = tools.child(action("hub-tag", Intent::Tag(head), p, cx))
                    }
                }
                Page::Stashes => {
                    tools = tools
                        .child(
                            entry("hub-stash", "储藏当前修改", Glyph::Stash, p).on_click(
                                cx.listener(|s, _, w, cx| {
                                    s.close_hub(w, cx);
                                    s.dialog(actions::Op::Stash, w, cx)
                                }),
                            ),
                        )
                        .child(
                            entry("stash-restore-id", "从提交或引用恢复", Glyph::Add, p).on_click(
                                cx.listener(|s, _, w, cx| {
                                    s.start_plan(Intent::RestoreStash, w, cx)
                                }),
                            ),
                        )
                }
                Page::State | Page::Index | Page::Flow | Page::Objects => {}
            }
            if !matches!(
                h.page,
                Page::State | Page::Index | Page::Flow | Page::Objects
            ) {
                right = right.child(tools);
            }
        }
        if h.page == Page::Index
            && let Some(reason) = &h.flags.blocked
        {
            right = right.child(
                probe::instrument(
                    div().id("index-flags-protected"),
                    &"index-flags-protected".into(),
                )
                .p_2()
                .bg(rgb(p.del))
                .text_color(rgb(p.red))
                .child(reason.clone()),
            );
        }
        if stale {
            right = right.child(div().text_color(rgb(p.red)).child(if h.has_checkout(t) {
                "引用列表已更新，请按 F5 重新读取"
            } else {
                "当前检出已变化，请按 F5 重新加载列表"
            }));
        } else if h.loading
            && let Some(message) = h.upstream_notice
        {
            right = right.child(div().text_color(rgb(p.dim)).child(message));
        } else if h.loading && h.page == Page::Objects {
            right = right.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("正在统计本地对象并检查提交图缓存…"),
            );
        } else if !h.error.is_empty() {
            right = right.child(div().text_color(rgb(p.red)).child(h.error.clone()));
        } else if !h.loading {
            let card = match (h.page, selected) {
                (Page::Trees, Some(i)) => self.tree_controls(h, i, p, cx),
                (Page::Branches | Page::Tags, Some(i)) => self.ref_controls(h, i, p, cx),
                (Page::Stashes, Some(i)) => self.stash_controls(&h.stashes[i], p, cx),
                (Page::Index, Some(i)) => self.flag_controls(h, i, p, cx),
                (Page::Flow, _) => self.gitflow_controls(h, p, cx),
                (Page::Objects, _) => self.object_controls(h, p, cx),
                (Page::State, _) if h.state.is_some() => {
                    self.state_controls(h.state.as_ref().unwrap(), h, selected, p, cx)
                }
                (Page::Trees, None)
                    if h.waiting_for_trees() && h.tree_order == TreeOrder::Conflicts =>
                {
                    col()
                        .text_color(rgb(p.dim))
                        .child("检查完成后将按冲突和修改排序。选择“全部”和“登记”可立即查看工作树。")
                }
                (Page::Trees, None) if h.waiting_for_trees() => col()
                    .text_color(rgb(p.dim))
                    .child("检查完成后将显示筛选结果。可切换到“全部”查看各工作树的进度。"),
                (Page::Trees, None) if count != 0 => col().text_color(rgb(p.dim)).child(
                    "无法定位之前选择的工作树。按 ↓ 选第一项，按 ↑ 选最后一项，或单击重新选择。",
                ),
                _ => col()
                    .text_color(rgb(p.dim))
                    .child(format!("没有符合条件的{}", h.page.label())),
            };
            right = match (h.page, selected) {
                (Page::Trees | Page::Branches | Page::Tags, Some(i)) => {
                    right.child(card.id(Detail::new(h, t, i).element()))
                }
                _ => right.child(card),
            };
        }
        let dialog = col()
            .w(relative(0.92))
            .max_w(px(1050.))
            .h(relative(0.83))
            .max_h(px(685.))
            .bg(rgb(p.bg))
            .shadow_lg()
            .rounded_lg()
            .overflow_hidden()
            .border_1()
            .border_color(rgb(p.line))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(!matches!(h.page, Page::Flow | Page::Objects), |d| {
                        d.child(left)
                    })
                    .child(right),
            )
            .child(
                bar(p)
                    .gap_2()
                    .child(badge(
                        p,
                        if matches!(h.page, Page::Flow | Page::Objects) {
                            "仅本地".to_owned()
                        } else if h.page == Page::Trees
                            && !h.loading
                            && h.error.is_empty()
                            && h.statuses.checked() < h.trees.len()
                        {
                            format!("已检查 {} / {}", h.statuses.checked(), h.trees.len())
                        } else {
                            format!("{count} 项")
                        },
                    ))
                    .child(
                        cut()
                            .flex_1()
                            .text_color(rgb(p.dim))
                            .child(t.path.display().to_string()),
                    )
                    .child(div().text_color(rgb(p.dim)).child(if h.page == Page::Flow {
                        "Tab 切换输入框 · Esc 返回"
                    } else if h.page == Page::Objects {
                        "F5 刷新 · Esc 关闭"
                    } else {
                        "↑ ↓ 选择 · Esc 关闭"
                    })),
            );
        Some(overlay(dialog))
    }
}

#[cfg(test)]
mod tests {
    use super::{Detail, ListRow, Listing, Page, Request, Scope, renew_request};

    fn card(page: Page) -> Detail {
        Detail {
            listing: Listing {
                tab: (12, Scope::Load, 4),
                request: 7,
                revision: 10,
                page,
                batch: false,
            },
            index: 8,
        }
    }

    #[test]
    fn checkout_and_tracking_need_one_plain_pair_on_the_same_visible_branch() {
        let row = card(Page::Branches);
        let mut armed = None;
        assert!(!row.branch_double_click(&mut armed, 2, true));
        assert!(!row.branch_double_click(&mut armed, 1, true));
        assert!(row.branch_double_click(&mut armed, 2, true));
        assert!(!row.branch_double_click(&mut armed, 3, true));
        for invalid in [
            Detail {
                index: row.index + 1,
                ..row
            },
            Detail {
                listing: Listing {
                    request: 18,
                    ..row.listing
                },
                ..row
            },
            Detail {
                listing: Listing {
                    revision: 29,
                    ..row.listing
                },
                ..row
            },
            Detail {
                listing: Listing {
                    batch: true,
                    ..row.listing
                },
                ..row
            },
            card(Page::Tags),
        ] {
            assert!(!row.branch_double_click(&mut armed, 1, true));
            assert!(!invalid.branch_double_click(&mut armed, 2, true));
            assert!(armed.is_none());
        }
        assert!(!row.branch_double_click(&mut armed, 1, false));
        assert!(!row.branch_double_click(&mut armed, 2, true));
        assert!(!row.branch_double_click(&mut armed, 1, true));
        assert!(!row.branch_double_click(&mut armed, 2, false));
    }

    #[test]
    fn sorting_and_refresh_cancel_a_worktree_press_even_when_the_row_looks_unchanged() {
        let old = card(Page::Trees);
        let row = ListRow {
            listing: old.listing,
            position: 1,
            index: old.index,
        };
        let visible = [2, 8, 0];
        let mut previous = None;
        assert!(!old.double_click(&mut previous, false));
        assert!(old.double_click(&mut previous, true));
        for listing in [
            Listing {
                revision: old.listing.revision + 1,
                ..old.listing
            },
            Listing {
                request: old.listing.request + 1,
                ..old.listing
            },
        ] {
            assert!(!row.matches(listing, &visible));
            assert!(!old.matches(listing, &visible, 1));
            let next = Detail { listing, ..old };
            assert!(!next.double_click(&mut previous, true));
            assert!(next.double_click(&mut previous, true));
            assert_ne!(old.element(), next.element());
        }
        assert!(!Detail { index: 0, ..old }.double_click(&mut previous, true));
        assert!(!old.matches(old.listing, &visible, visible.len()));
    }

    #[test]
    fn detail_checks_the_selected_source_row_even_when_the_old_item_still_exists() {
        for page in [Page::Branches, Page::Tags, Page::Trees, Page::State] {
            let old = card(page);
            let rows = [3, 8, 11];
            assert!(old.matches(old.listing, &rows, 1));
            assert!(!old.matches(old.listing, &rows, 2));
            assert!(!old.matches(old.listing, &[3, 11, 8], 1));
            assert!(!old.matches(old.listing, &[], 0));
            // Filtering may keep the same item at the very same position.
            // Moving away and back also invalidates a previous press.
            for revision in [11, 12] {
                let listing = Listing {
                    revision,
                    ..old.listing
                };
                assert!(!old.matches(listing, &rows, 1));
                let fresh = Detail { listing, ..old };
                assert!(fresh.matches(listing, &rows, 1));
                assert_ne!(fresh.element(), old.element());
            }
        }
    }

    #[test]
    fn matching_row_numbers_do_not_cross_managers_checkouts_or_loads() {
        let old = card(Page::Branches);
        let current = old.listing;
        for listing in [
            Listing {
                tab: (13, Scope::Load, 4),
                ..current
            },
            Listing {
                tab: (12, Scope::Load, 5),
                ..current
            },
            Listing {
                request: 8,
                ..current
            },
            Listing {
                page: Page::Trees,
                ..current
            },
            Listing {
                page: Page::Tags,
                ..current
            },
            Listing {
                batch: true,
                ..current
            },
        ] {
            assert!(!old.matches(listing, &[8], 0));
            let new = Detail { listing, ..old };
            assert_ne!(new.element(), old.element());
            assert!(new.matches(listing, &[8], 0));
        }
    }

    #[test]
    fn an_unapplied_query_or_ongoing_composition_blocks_the_old_card() {
        assert!(Listing::filter_ready("  Topic 中文  ", false, "topic 中文"));
        assert!(!Listing::filter_ready("topic 乙", false, "topic 甲"));
        assert!(!Listing::filter_ready("", false, "topic"));
        assert!(!Listing::filter_ready("topic", true, "topic"));
    }

    #[test]
    fn a_press_cannot_move_to_a_new_filtered_item_or_survive_batch_changes() {
        for page in [Page::Branches, Page::Tags, Page::Trees, Page::Index] {
            let listing = card(page).listing;
            let press = ListRow {
                listing,
                position: 1,
                index: 4999,
            };
            let visible = [0, 4999];
            assert!(press.matches(listing, &visible));
            assert!(!press.matches(listing, &[0, 4998, 4999]));
            assert!(!press.matches(listing, &[4999]));
            assert_ne!(
                press.element(),
                ListRow {
                    index: 4998,
                    ..press
                }
                .element()
            );
            assert_ne!(
                press.element(),
                ListRow {
                    position: 0,
                    ..press
                }
                .element()
            );
            for next in [
                Listing {
                    request: 8,
                    ..listing
                },
                Listing {
                    revision: 11,
                    ..listing
                },
                Listing {
                    revision: 12,
                    ..listing
                },
                Listing {
                    batch: true,
                    ..listing
                },
                Listing {
                    tab: (12, Scope::Load, 5),
                    ..listing
                },
                Listing {
                    tab: (13, Scope::Load, 4),
                    ..listing
                },
            ] {
                let fresh = ListRow {
                    listing: next,
                    ..press
                };
                assert!(!press.matches(next, &visible));
                assert!(fresh.matches(next, &visible));
                assert_ne!(press.element(), fresh.element());
                assert_ne!(
                    listing.element("hub-batch", 0, 0),
                    next.element("hub-batch", 0, 0)
                );
            }
        }
    }

    #[test]
    fn upstream_check_reload_and_new_manager_cannot_reuse_a_request() {
        let mut next = 4;
        let mut request = Request::default();
        renew_request(&mut request, &mut next);
        let first_load = request.generation;
        renew_request(&mut request, &mut next);
        let checking = request.clone();
        assert!(checking.generation > first_load);
        renew_request(&mut request, &mut next);
        assert!(checking.token.is_cancelled());
        assert!(request.generation > checking.generation);
        let mut replacement = Request::default();
        renew_request(&mut replacement, &mut next);
        assert!(replacement.generation > request.generation);
    }
}
