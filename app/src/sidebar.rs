//! Repository outline. Worktrees and reference namespaces share a virtual
//! viewport; the exact objects, path and occupancy remain separate.
use super::*;
use crate::{
    glyph::{Glyph, draw, glyph},
    hub::Page,
    ui::*,
};
use revgrove_git::RefKind;
use std::cell::OnceCell;

#[path = "sidebar_gestures.rs"]
mod gestures;
#[path = "ref_list.rs"]
mod model;
#[path = "sidebar_pins.rs"]
mod pins;
use gestures::{Gesture, Hit};
pub(super) use model::Row as OutlineRow;
use model::{Filter, Group, Row};
pub(crate) use pins::{Topology, TopologyRead};

#[derive(Default)]
pub struct Sidebar {
    filter: Filter,
    rows: Vec<Row>,
    scroll: UniformListScrollHandle,
    input: Option<Entity<TextInput>>,
    highlight: Option<usize>,
    loading: bool,
    reveal: Option<(history::HistoryVisit, usize)>,
    pin_owner: Option<String>,
    reads: pins::Reads,
    focus: OnceCell<FocusHandle>,
    first: Option<gestures::FirstClick>,
}

// The visible list is reused across paints, but a press must not survive
// changing the checkout, switching away and back, or rebuilding its rows.
#[derive(Clone, Copy, PartialEq, Eq)]
struct OutlineFrame {
    load: worker::Key,
    visit: u64,
    summary: u64,
}

impl OutlineFrame {
    fn new(t: &Tab) -> Self {
        Self {
            load: t.key(Scope::Load),
            visit: t.visited,
            summary: t.key(Scope::Summary).2,
        }
    }

    fn element(self, ready: bool) -> SharedString {
        SharedString::from(format!(
            "sidebar-{}-{}-{}-{}-{ready}",
            self.load.0, self.load.2, self.visit, self.summary
        ))
    }

    fn same_outline(self, t: &Tab) -> bool {
        self == Self::new(t)
            && !t.parked
            && !t.stale
            && t.offline.is_none()
            && !t.topology_pending
            && !t.sidebar.loading
    }

    fn current(self, t: &Tab) -> bool {
        self.same_outline(t) && !t.loading
    }

    fn active(self, s: &Shell, cx: &App) -> bool {
        !s.overview
            && s.can_open()
            && s.tabs
                .get(s.active)
                .is_some_and(|t| self.current(t) && t.sidebar.filter_applied(cx))
    }
}

impl Sidebar {
    pub(crate) fn rebuilding(&self) -> bool {
        self.loading
    }

    fn focus(&self, cx: &App) -> &FocusHandle {
        self.focus.get_or_init(|| cx.focus_handle())
    }

    fn matches_filter(content: &str, composing: bool, applied: &str) -> bool {
        let query = content.trim();
        !composing && (query == applied || query.to_lowercase() == applied)
    }

    // A field edit can precede the observer that starts the next outline.
    fn filter_applied(&self, cx: &App) -> bool {
        let Some(field) = &self.input else {
            return self.filter.text.is_empty();
        };
        let input = field.read(cx);
        Self::matches_filter(&input.content, input.is_composing(), &self.filter.text)
    }

    pub(crate) fn cancel_first_click(&mut self) {
        self.first = None;
    }

    pub fn unload(&mut self, jobs: &Jobs) {
        jobs.retire(std::mem::take(&mut self.rows));
        self.loading = false;
        self.highlight = None;
        self.reveal = None;
        self.pin_owner = None;
        self.first = None;
        self.reads = Default::default();
        self.filter.pins = Default::default();
        self.scroll = UniformListScrollHandle::new();
    }
}
impl Tab {
    pub(crate) fn side_composing(&self, cx: &App) -> bool {
        self.sidebar
            .input
            .as_ref()
            .is_some_and(|field| field.read(cx).is_composing())
    }

    pub(crate) fn current_branch_index(&self) -> Option<usize> {
        let repo = self.repo.as_ref()?;
        current_branch(&self.refs, repo.branch.as_deref()?, repo.head.as_deref()?)
    }

    pub(crate) fn reveal_current_branch(&mut self, jobs: &Jobs, w: &mut Window, cx: &mut App) {
        let Some(index) = self.current_branch_index() else {
            return;
        };
        if self.sidebar.filter.reveal_local(&self.refs[index])
            && let Some(field) = &self.sidebar.input
        {
            // Update the model before the input observer to avoid a second
            // asynchronous rebuild overriding the pending exact reveal.
            field.update(cx, |input, cx| input.reset(w, cx));
        }
        self.build_outline(jobs, Some(index));
    }

    pub fn outline(&mut self, jobs: &Jobs) {
        self.build_outline(jobs, None);
    }

    fn build_outline(&mut self, jobs: &Jobs, reveal: Option<usize>) {
        self.requests[4].next();
        self.sidebar.first = None;
        self.sidebar.reveal = reveal.map(|index| (self.history_visit(), index));
        if self.refs.len() <= 4096 && self.trees.len() <= 256 {
            let rows = self.sidebar.filter.rows(&self.trees, &self.refs, || false);
            self.set_outline(rows);
            return;
        }
        self.sidebar.loading = true;
        self.sidebar.highlight = None;
        jobs.retire(std::mem::take(&mut self.sidebar.rows));
        let refs = self.refs.clone();
        let trees = self.trees.clone();
        let query = self.sidebar.filter.clone();
        jobs.run(
            self.key(Scope::Summary),
            self.requests[4].token.clone(),
            move |c| {
                Ok(Payload::Outline(
                    query.rows(&trees, &refs, || c.is_cancelled()),
                ))
            },
        )
    }
    pub fn set_outline(&mut self, rows: Vec<Row>) {
        // The worker already checked the Summary key. A subsequent tab
        // visit or a replacement branch must not inherit a pending scroll.
        let reveal = self.sidebar.reveal.take().and_then(|(visit, index)| {
            if visit != self.history_visit() || self.current_branch_index() != Some(index) {
                return None;
            }
            rows.iter()
                .position(|row| matches!(row, Row::Leaf { index: i, .. } if *i == index))
        });
        let nav = &mut self.sidebar;
        nav.loading = false;
        nav.highlight = if let Some(row) = reveal {
            nav.scroll
                .scroll_to_item_strict(row, ScrollStrategy::Center);
            Some(row)
        } else if nav.filter.text.is_empty() {
            None
        } else {
            rows.iter().position(Row::selectable)
        };
        nav.rows = rows;
    }
}

fn current_branch(refs: &[Ref], branch: &str, head: &str) -> Option<usize> {
    let expected = format!("refs/heads/{branch}");
    refs.binary_search_by(|r| r.full_name.cmp(&expected))
        .ok()
        .filter(|&i| {
            let r = &refs[i];
            r.kind == RefKind::Local && r.current && r.name == branch && r.id == head
        })
}

impl Shell {
    pub fn bind_side_filter(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if t.sidebar.input.is_some() {
            return;
        }
        let input = TextInput::create("筛选工作树、分支、标签", cx);
        let id = t.id;
        cx.observe(&input, move |s, field, cx| {
            let Some(t) = s.tabs.iter_mut().find(|t| t.id == id) else {
                return;
            };
            if field.read(cx).is_composing() {
                return;
            }
            let text = field.read(cx).content.trim().to_lowercase();
            if t.sidebar.filter.text != text {
                t.sidebar.filter.text = text;
                t.sidebar
                    .scroll
                    .scroll_to_item_strict(0, ScrollStrategy::Top);
                if !t.parked {
                    t.outline(&s.jobs)
                }
                cx.notify()
            }
        })
        .detach();
        t.sidebar.input = Some(input);
    }
    pub fn side_keys(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.overview || self.nav.palette.is_some() || self.dashboard.has_modal() {
            return false;
        }
        let Some(t) = self.tabs.get_mut(self.active) else {
            return false;
        };
        let ready = OutlineFrame::new(t).current(t);
        let side = &mut t.sidebar;
        let Some(field) = side.input.clone() else {
            return false;
        };
        let key = &e.keystroke;
        let focus = field.focus_handle(cx);
        if !self.settings.choices.classic_keys
            && key.key == "b"
            && key.modifiers.control
            && key.modifiers.shift
            && !key.modifiers.alt
        {
            self.settings.collapse_sidebar = false;
            self.nav.zen = false;
            focus.focus(w, cx);
            field.update(cx, |s, cx| s.select_all(w, cx));
            cx.notify();
            return true;
        }
        let on_list = side.focus.get().is_some_and(|f| f.is_focused(w));
        if !focus.is_focused(w) && !on_list {
            return false;
        }
        if on_list
            && (key.modifiers.modified()
                || !matches!(key.key.as_str(), "escape" | "up" | "down" | "enter"))
        {
            return false;
        }
        side.first = None;
        if field.read(cx).is_composing()
            || (matches!(key.key.as_str(), "enter" | "up" | "down")
                && (!ready || !side.filter_applied(cx)))
        {
            return true;
        }
        match key.key.as_str() {
            "escape" => {
                if !on_list {
                    field.update(cx, |s, cx| s.reset(w, cx));
                }
                self.focus.focus(w, cx);
            }
            "up" | "down" => {
                let up = key.key == "up";
                let n = side.rows.len();
                if n > 0 {
                    let origin = side.highlight.unwrap_or(if up { 0 } else { n - 1 });
                    side.highlight = (1..=n)
                        .map(|i| {
                            if up {
                                (origin + n - i) % n
                            } else {
                                (origin + i) % n
                            }
                        })
                        .find(|i| side.rows[*i].selectable());
                    if let Some(i) = side.highlight {
                        side.scroll.scroll_to_item(i, ScrollStrategy::Nearest)
                    }
                }
            }
            "enter" if !e.is_held => match side.highlight.and_then(|i| side.rows.get(i)) {
                Some(Row::Pinned(index)) => {
                    let index = *index;
                    if let Some(target) = pins::PinTarget::new(t, index) {
                        self.open_pinned_branch(&target, w, cx)
                    }
                }
                Some(Row::Leaf { index, .. }) => {
                    let id = t.refs[*index].id.clone();
                    self.jump(&id, w, cx)
                }
                Some(Row::Tree(i)) => {
                    let tree = t.trees[*i].clone();
                    self.open_outline_tree(tree, w, cx);
                }
                _ => {}
            },
            _ => return !key.modifiers.control,
        }
        cx.notify();
        true
    }

    fn group_row(&self, group: Group, total: usize, p: Colors, cx: &Context<Self>) -> AnyElement {
        let t = &self.tabs[self.active];
        let expanded = t.sidebar.filter.expanded(group);
        let can_write = !self.actions.readonly;
        let mut header = row().w_full().h(px(30.)).px_1().gap_1().child(
            btn(("side-group", group as usize), p, false)
                .px_1()
                .gap_1()
                .flex_1()
                .flex_shrink(1.)
                .min_w_0()
                .child(draw(
                    if expanded {
                        Glyph::Down
                    } else {
                        Glyph::Chevron
                    },
                    12.,
                ))
                .child(
                    cut()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(p.font(12.))
                        .child(group.title()),
                )
                .child(
                    div()
                        .text_size(p.font(11.))
                        .text_color(rgb(p.dim))
                        .child(total.to_string()),
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    let t = &mut s.tabs[s.active];
                    let cfg = &mut t.sidebar.filter;
                    if cfg.text.is_empty() {
                        cfg.closed[group as usize] = !cfg.closed[group as usize];
                        t.outline(&s.jobs);
                        cx.notify()
                    }
                })),
        );
        if group == Group::Trees {
            header = header.child(
                btn("tree-manager", p, false)
                    .h(px(23.))
                    .px_1()
                    .text_size(p.font(12.))
                    .child("管理")
                    .tooltip(tip("管理所有工作树", p))
                    .on_click(cx.listener(|s, _, w, cx| s.open_hub(Page::Trees, w, cx))),
            );
        }
        if group == Group::Remote {
            header = header.child(
                btn("side-remotes", p, false)
                    .h(px(24.))
                    .px_1()
                    .child(draw(Glyph::Settings, 15.))
                    .aria_label("管理远程配置")
                    .tooltip(tip("管理远程配置", p))
                    .on_click(
                        cx.listener(|s, _, w, cx| s.open_connect(connect::Page::Remotes, w, cx)),
                    ),
            );
        } else if can_write && group != Group::Pinned {
            let create = match group {
                Group::Trees => ("add-worktree", "新建工作树"),
                Group::Local => ("side-branch", "在当前提交创建分支"),
                Group::Tags => ("side-tag", "在当前提交创建标签"),
                Group::Remote | Group::Pinned => unreachable!(),
            };
            header = header.child(
                btn(create.0, p, false)
                    .h(px(24.))
                    .px_1()
                    .child(draw(Glyph::Add, 15.))
                    .aria_label(create.1)
                    .tooltip(tip(create.1, p))
                    .on_click(cx.listener(move |s, _, w, cx| match group {
                        Group::Trees => s.start_tree(None, w, cx),
                        Group::Local => s.dialog(actions::Op::Branch, w, cx),
                        Group::Tags => {
                            if let Some(id) =
                                s.tabs[s.active].repo.as_ref().and_then(|r| r.head.clone())
                            {
                                s.start_plan(plans::Intent::Tag(id), w, cx)
                            }
                        }
                        Group::Remote | Group::Pinned => {}
                    })),
            );
        }
        header.into_any_element()
    }

    fn outline_row(&self, n: usize, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let t = self.tabs.get(self.active)?;
        let frame = OutlineFrame::new(t);
        let nav = &t.sidebar;
        let active = nav.highlight == Some(n);
        match nav.rows.get(n)? {
            Row::Title(g, total) => Some(self.group_row(*g, *total, p, cx)),
            Row::Pinned(index) => self.pinned_branch_row(t, *index, active, p, cx),
            Row::Tree(index) => {
                let tree = t.trees.get(*index)?;
                let hit = Hit::tree(t, n, *index);
                let path = tree.path.clone();
                let detail = path.clone();
                let expected = tree.clone();
                let current = t.repo.as_ref().is_some_and(|repo| repo.root == path);
                let icon = if tree.locked.is_some() {
                    Glyph::Lock
                } else if *index == 0 {
                    Glyph::Repo
                } else {
                    Glyph::Worktree
                };
                let branch = tree.branch.clone().unwrap_or_else(|| {
                    if tree.bare {
                        "裸仓库".into()
                    } else {
                        format!("分离 · {}", short(tree.head.as_deref().unwrap_or_default()))
                    }
                });
                let hint = format!(
                    "{}\n{}\n{}{}\n单击选择，双击或按 Enter 打开工作树",
                    path.display(),
                    branch,
                    tree.head.as_deref().unwrap_or("未提交"),
                    tree.locked
                        .as_ref()
                        .map(|v| format!("\n已锁定 · {v}"))
                        .unwrap_or_default()
                );
                let title = self
                    .settings
                    .library
                    .active()
                    .get(&path)
                    .map(catalog::Item::title)
                    .unwrap_or_else(|| label(&path));
                let color = if tree.prunable.is_some() {
                    p.red
                } else if current {
                    p.accent
                } else {
                    p.dim
                };
                let mut item = btn(
                    ("wt", *index),
                    p,
                    active || current && nav.highlight.is_none(),
                )
                .h(px(30.))
                .gap_2()
                .w_full()
                .pl(px(17.))
                .child(draw(icon, 15.).text_color(rgb(color)))
                .child(cut().flex_1().child(title.clone()));
                if title != branch {
                    item = item.child(
                        cut()
                            .text_size(p.font(11.))
                            .max_w(relative(0.48))
                            .text_color(rgb(p.dim))
                            .child(branch),
                    );
                } else if current {
                    item = item.child(draw(Glyph::Check, 13.));
                }
                if active {
                    item = probe::instrument(item, &"side-tree-selected".into());
                }
                Some(
                    item.tooltip(tip(hint, p))
                        .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                            match hit.click(s, event, cx) {
                                Some(Gesture::Select) if !event.is_keyboard() => {
                                    let nav = &mut s.tabs[s.active].sidebar;
                                    nav.highlight = Some(n);
                                    nav.focus(cx).focus(w, cx);
                                    cx.notify();
                                }
                                Some(_) => s.open_outline_tree(expected.clone(), w, cx),
                                None => {}
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, _, w, cx| {
                                if !frame.active(s, cx) {
                                    return;
                                }
                                s.open_hub_target(
                                    Page::Trees,
                                    hub::Target::Tree(detail.clone()),
                                    w,
                                    cx,
                                )
                            }),
                        )
                        .into_any_element(),
                )
            }
            Row::Folder {
                group,
                prefix,
                depth,
                total,
            } => {
                let folded = nav.filter.folder_closed(*group, prefix);
                let name = prefix.rsplit('/').next()?.to_owned();
                let prefix = prefix.clone();
                let group = *group;
                Some(
                    btn(("ref-folder", n), p, false)
                        .h(px(30.))
                        .w_full()
                        .pl(px(13. + *depth as f32 * 12.))
                        .gap_1()
                        .child(draw(if folded { Glyph::Chevron } else { Glyph::Down }, 12.))
                        .child(draw(Glyph::Folder, 15.).text_color(rgb(p.dim)))
                        .child(cut().flex_1().child(name))
                        .child(
                            div()
                                .text_color(rgb(p.dim))
                                .text_size(p.font(11.))
                                .child(total.to_string()),
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if !frame.active(s, cx) {
                                return;
                            }
                            let t = &mut s.tabs[s.active];
                            t.sidebar.filter.toggle(group, prefix.clone());
                            t.outline(&s.jobs);
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            }
            Row::Leaf {
                index,
                depth,
                offset,
                checkout,
            } => {
                let r = t.refs.get(*index)?;
                let kind = r.kind;
                let icon = match kind {
                    RefKind::Local => Glyph::Branch,
                    RefKind::Remote => Glyph::Remote,
                    RefKind::Tag => Glyph::Tag,
                };
                let id = r.id.clone();
                let hit = Hit::leaf(t, n, *index);
                let full = r.full_name.clone();
                let name = r.name.clone();
                let upstream = r
                    .upstream
                    .as_deref()
                    .map_or(String::new(), |u| format!(" → {u}"));
                let mut hint = format!("{}{upstream}\n{}", r.full_name, r.id);
                if kind == RefKind::Remote
                    && !self.actions.readonly
                    && t.repo.as_ref().is_some_and(|r| !r.bare)
                {
                    hint.push_str("\n双击创建本地跟踪分支，工作区干净时自动切换");
                }
                let mut item = btn(("ref", *index), p, r.current || active)
                    .h(px(30.))
                    .gap_2()
                    .w_full()
                    .pl(px(17. + *depth as f32 * 12.))
                    .when(kind == RefKind::Local, |d| {
                        d.gap_1().pr_1().pl(px((17. + *depth as f32 * 12.)
                            .min((self.nav.panels.sidebar - 124.).max(8.))))
                    })
                    .child(draw(icon, 15.).text_color(rgb(if r.current {
                        p.accent
                    } else {
                        p.dim
                    })))
                    .child(cut().flex_1().child(r.name.get(*offset..)?.to_owned()));
                let associated = checkout.and_then(|i| t.trees.get(i));
                let missing = associated.is_some_and(|tree| tree.prunable.is_some());
                let occupied = associated.cloned();
                if r.current {
                    item = item.child(draw(Glyph::Check, 13.));
                    if active {
                        item = probe::instrument(item, &"side-current-selected".into());
                    }
                } else if let Some(tree) = occupied.clone() {
                    hint.push_str(&format!("\n已在 {} 检出", tree.path.display()));
                    item = item.child(
                        btn(("open-linked", *index), p, false)
                            .h(px(22.))
                            .px_1()
                            .child(draw(Glyph::Worktree, 14.))
                            .tooltip(tip(
                                format!(
                                    "{} {}",
                                    if missing {
                                        "检查失效登记"
                                    } else {
                                        "打开"
                                    },
                                    tree.path.display()
                                ),
                                p,
                            ))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                if !frame.active(s, cx) {
                                    return;
                                }
                                s.open_outline_tree(tree.clone(), w, cx);
                            })),
                    );
                } else if !self.actions.readonly && !self.actions.busy {
                    if kind == RefKind::Local && t.repo.as_ref().is_some_and(|r| !r.bare) {
                        hint.push_str("\n双击切换分支，有本地改动时先核对。右键可先预览。");
                    }
                    let source = match kind {
                        RefKind::Local => plans::Start::Local,
                        RefKind::Remote => plans::Start::Track,
                        RefKind::Tag => plans::Start::Tag,
                    };
                    let intent = plans::Intent::Add {
                        start: id.clone(),
                        source,
                        branch: name.clone(),
                    };
                    item = item.child(
                        btn(("add-linked", *index), p, false)
                            .h(px(22.))
                            .px_1()
                            .child(draw(Glyph::Add, 13.))
                            .aria_label("从此引用创建工作树")
                            .tooltip(tip(format!("从 {} 创建工作树", r.full_name), p))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                cx.stop_propagation();
                                if !frame.active(s, cx) {
                                    return;
                                }
                                s.start_plan(intent.clone(), w, cx);
                            })),
                    );
                }
                if kind == RefKind::Local {
                    item = item.child(self.branch_pin_button(t, *index, false, p, cx));
                }
                let can_switch = kind == RefKind::Local
                    && !r.current
                    && (occupied.is_some() || !self.actions.readonly);
                Some(
                    item.tooltip(tip(hint, p))
                        .on_click(cx.listener(move |s, event: &ClickEvent, w, cx| {
                            let Some(gesture) = hit.click(s, event, cx) else {
                                return;
                            };
                            if gesture == Gesture::Activate && kind == RefKind::Remote {
                                if !s.actions.readonly
                                    && let Some((reference, oid)) = hit.remote(&s.tabs[s.active])
                                {
                                    s.auto_track_branch(reference, oid, w, cx);
                                }
                            } else if gesture == Gesture::Activate && can_switch {
                                if let Some(tree) = occupied.clone() {
                                    s.open_outline_tree(tree, w, cx);
                                } else {
                                    s.switch_local_branch(&name, &id, w, cx)
                                }
                            } else {
                                s.jump(&id, w, cx);
                                if kind == RefKind::Remote || can_switch {
                                    hit.record_jump(&mut s.tabs[s.active]);
                                }
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |s, _, w, cx| {
                                if !frame.active(s, cx) {
                                    return;
                                }
                                s.open_hub_target(
                                    if kind == RefKind::Tag {
                                        Page::Tags
                                    } else {
                                        Page::Branches
                                    },
                                    hub::Target::Reference(full.clone()),
                                    w,
                                    cx,
                                )
                            }),
                        )
                        .into_any_element(),
                )
            }
        }
    }

    pub fn sidebar(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let t = &self.tabs[self.active];
        let nav = &t.sidebar;
        let slim = self.nav.panels.sidebar < 207.;
        let mut panel = col()
            .w(px(self.nav.panels.sidebar))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .overflow_hidden()
            .child(
                col()
                    .px_2()
                    .pt_2()
                    .flex_shrink_0()
                    .gap_1()
                    .child(
                        btn("history", p, !t.show_local)
                            .h(px(31.))
                            .child(glyph(Glyph::History))
                            .child("提交历史")
                            .child(div().flex_1())
                            .child(badge(p, t.history.commits.len().to_string()))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.nav.zen = false;
                                s.enter_history();
                                s.focus.focus(w, cx);
                                cx.notify()
                            })),
                    )
                    .when(!t.demo && !t.repo.as_ref().is_some_and(|r| r.bare), |d| {
                        d.child(
                            btn("local", p, t.show_local)
                                .h(px(31.))
                                .child(glyph(Glyph::Changes))
                                .child("本地修改")
                                .child(div().flex_1())
                                .child(badge(
                                    p,
                                    t.status
                                        .as_ref()
                                        .map_or("…".into(), |v| v.len().to_string()),
                                ))
                                .on_click(cx.listener(|s, _, w, cx| {
                                    trace(s.startup, "local-open");
                                    s.tabs[s.active].local(false, &s.jobs);
                                    s.focus.focus(w, cx);
                                    cx.notify()
                                })),
                        )
                    }),
            );
        let Some(repo) = &t.repo else {
            return panel
                .child(div().px_3().pt_4().text_color(rgb(p.dim)).child(if t.demo {
                    "虚拟历史与差异视图"
                } else if t.loading {
                    "正在打开仓库…"
                } else {
                    "未能加载仓库"
                }))
                .into_any_element();
        };
        let visit = t.history_visit();
        let has_tree =
            t.current_history_id().is_some() || (t.selected.is_none() && repo.head.is_some());
        let tool = |key: &'static str, label: &'static str, symbol: Glyph| {
            btn(key, p, false)
                .flex_1()
                .gap_1()
                .px_1()
                .justify_center()
                .text_size(p.font(12.))
                .text_color(rgb(p.dim))
                .when(slim, |d| d.child(glyph(symbol)))
                .when(!slim, |d| d.child(label))
                .aria_label(label)
                .tooltip(tip(label, p))
        };
        panel =
            panel.child(
                row()
                    .gap_px()
                    .py_1()
                    .px_2()
                    .flex_shrink_0()
                    .when(has_tree, |d| {
                        d.child(tool("open-revision", "文件树", Glyph::Folder).on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.run_history_action(visit, history::HistoryAction::FileTree, w, cx)
                            }),
                        ))
                    })
                    .child(
                        tool("open-reflog", "引用日志", Glyph::Clock).on_click(cx.listener(
                            move |s, _, w, cx| {
                                if s.active_history_visit(visit).is_some() {
                                    s.open_reflog(w, cx)
                                }
                            },
                        )),
                    )
                    .child(
                        tool("open-stats", "统计", Glyph::Layers).on_click(cx.listener(
                            move |s, _, w, cx| {
                                if s.active_history_visit(visit).is_some() {
                                    s.open_stats(w, cx)
                                }
                            },
                        )),
                    ),
            );
        if let Some(input) = nav.input.clone() {
            let clear = input.clone();
            panel = panel.child(
                row()
                    .mx_2()
                    .mb_1()
                    .gap_px()
                    .flex_shrink_0()
                    .child(
                        probe::instrument(row().id("side-filter"), &"side-filter".into())
                            .h(px(30.))
                            .pl_2()
                            .flex_1()
                            .min_w_0()
                            .border_1()
                            .border_color(rgb(p.line))
                            .bg(rgb(p.bg))
                            .rounded_md()
                            .gap_1()
                            .text_size(p.font(12.))
                            .child(draw(Glyph::Search, 14.).text_color(rgb(p.dim)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(input.clone()),
                            )
                            .when(!nav.filter.text.is_empty(), |d| {
                                d.child(
                                    btn("side-clear", p, false)
                                        .px_1()
                                        .child(draw(Glyph::Close, 14.))
                                        .on_click(cx.listener(move |_, _, w, cx| {
                                            clear.update(cx, |e, cx| e.reset(w, cx))
                                        })),
                                )
                            }),
                    )
                    .child(
                        btn("side-flat", p, nav.filter.flat)
                            .px_1()
                            .child(draw(Glyph::Layers, 15.))
                            .aria_label("切换引用列表或分组")
                            .tooltip(tip(
                                if self.settings.choices.classic_keys {
                                    "切换引用列表或分组"
                                } else {
                                    "切换引用列表或分组 · Ctrl+Shift+B 搜索"
                                },
                                p,
                            ))
                            .on_click(cx.listener(|s, _, _, cx| {
                                let t = &mut s.tabs[s.active];
                                t.sidebar.filter.flat = !t.sidebar.filter.flat;
                                t.sidebar
                                    .scroll
                                    .scroll_to_item_strict(0, ScrollStrategy::Top);
                                t.outline(&s.jobs);
                                cx.notify()
                            })),
                    ),
            );
        }
        let frame = OutlineFrame::new(t);
        let list = uniform_list(
            frame.element(frame.active(self, cx) || gestures::continuing_jump(t)),
            nav.rows.len(),
            cx.processor(move |s, r: std::ops::Range<usize>, _, cx| {
                if s.tabs
                    .get(s.active)
                    .is_none_or(|t| OutlineFrame::new(t) != frame)
                {
                    return vec![];
                }
                r.filter_map(|n| s.outline_row(n, p, cx)).collect()
            }),
        );
        let content = if nav.rows.is_empty() {
            col().flex_1().p_3().text_color(rgb(p.dim)).child(
                if nav.loading || t.topology_pending {
                    "正在读取引用…"
                } else {
                    "没有匹配的引用"
                },
            )
        } else {
            scroll_list("rail-sidebar", list, &nav.scroll, p, cx)
        };
        panel = panel.child(
            col()
                .px_1()
                .flex_1()
                .overflow_hidden()
                .track_focus(nav.focus(cx))
                .capture_any_mouse_down(cx.listener(|s, e: &MouseDownEvent, _, _| {
                    // A button or pin can consume the click before the row sees it.
                    if (e.click_count != 2
                        || e.button != MouseButton::Left
                        || e.modifiers.modified())
                        && let Some(tab) = s.tabs.get_mut(s.active)
                    {
                        tab.sidebar.first = None;
                    }
                }))
                .on_mouse_down_out(cx.listener(|s, _, _, _| {
                    if let Some(tab) = s.tabs.get_mut(s.active) {
                        tab.sidebar.first = None;
                    }
                }))
                .child(content),
        );
        let mut buttons = row()
            .px_1()
            .gap_px()
            .flex_shrink_0()
            .h(px(37.))
            .border_t_1()
            .border_color(rgb(p.line));
        for (page, key, symbol) in [
            (Page::Trees, "manage-trees", Glyph::Worktree),
            (Page::Branches, "manage-branches", Glyph::Branch),
            (Page::Tags, "manage-tags", Glyph::Tag),
            (Page::Stashes, "manage-stash", Glyph::Stash),
            (Page::State, "manage-state", Glyph::Merge),
        ] {
            buttons = buttons.child(
                btn(key, p, false)
                    .flex_1()
                    .px_1()
                    .justify_center()
                    .child(glyph(symbol))
                    .aria_label(page.label())
                    .tooltip(tip(format!("管理{}", page.label()), p))
                    .on_click(cx.listener(move |s, _, w, cx| s.open_hub(page, w, cx))),
            );
        }
        panel.child(buttons).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, Event, Jobs, OutlineFrame, Payload, Ref, RefKind, Row, Scope, ScrollStrategy, Sidebar,
        Tab,
    };
    use crate::open_location::companion_tests::{Sample, init};

    #[test]
    fn outline_press_cannot_cross_a_reload_visit_or_incomplete_filter() {
        let mut t = Tab::new(2, "repo".into(), false);
        let old = OutlineFrame::new(&t);
        assert!(old.current(&t));
        assert_ne!(old.element(true), old.element(false));
        t.requests[Scope::Load as usize].next();
        assert!(!old.current(&t));
        let changed = OutlineFrame::new(&t);
        assert_ne!(old.element(true), changed.element(true));
        t.visited += 1;
        assert!(!changed.current(&t));
        assert_ne!(changed.element(true), OutlineFrame::new(&t).element(true));
        assert!(Sidebar::matches_filter("  Desk/版本  ", false, "desk/版本"));
        assert!(!Sidebar::matches_filter("desk/版本", true, "desk/版本"));
        assert!(!Sidebar::matches_filter("desk/419", false, "desk/4199"));
        assert!(!Sidebar::matches_filter("", false, "desk/419"));
    }

    #[test]
    fn asynchronous_head_reveal_targets_the_displayed_leaf_and_rejects_a_previous_visit() {
        let sample = Sample::new();
        let mut repo = init(&sample.0);
        let name = "team/current";
        let id = "a".repeat(40);
        repo.head = Some(id.clone());
        repo.branch = Some(name.into());
        let mut t = Tab::new(2, repo.root.clone(), false);
        t.repo = Some(repo);
        let current = 4100;
        t.refs = Arc::new(
            (0..=current)
                .map(|i| {
                    let name = if i == current {
                        name.to_owned()
                    } else {
                        format!("earlier/{i:04}")
                    };
                    Ref {
                        full_name: format!("refs/heads/{name}"),
                        name,
                        kind: RefKind::Local,
                        id: id.clone(),
                        current: i == current,
                        upstream: None,
                    }
                })
                .collect(),
        );
        let (jobs, events) = Jobs::new();
        t.sidebar.filter.reveal_local(&t.refs[current]);
        t.sidebar.filter.pins = Arc::new(super::model::PinOrder::new(std::slice::from_ref(
            &t.refs[current].full_name,
        )));
        t.sidebar.filter.closed[super::Group::Pinned as usize] = false;
        let read = |tab: &mut Tab| {
            tab.build_outline(&jobs, Some(current));
            assert!(tab.sidebar.loading);
            let Event(key, Payload::Outline(rows)) = events.recv_blocking().unwrap() else {
                panic!("expected an outline");
            };
            assert_eq!(key, tab.key(Scope::Summary));
            rows
        };
        let stale = read(&mut t);
        t.visited += 1;
        t.set_outline(stale);
        assert!(t.sidebar.highlight.is_none());
        assert!(
            t.sidebar
                .scroll
                .0
                .borrow()
                .deferred_scroll_to_item
                .is_none()
        );
        let rows = read(&mut t);
        t.set_outline(rows);
        let row = t.sidebar.highlight.unwrap();
        assert_ne!(row, current);
        assert!(matches!(t.sidebar.rows[1], Row::Pinned(i) if i == current));
        assert!(matches!(t.sidebar.rows[row], Row::Leaf { index, .. } if index == current));
        let scroll = t.sidebar.scroll.0.borrow().deferred_scroll_to_item.unwrap();
        assert_eq!(scroll.item_index, row);
        assert_eq!(scroll.strategy, ScrollStrategy::Center);
    }
}
