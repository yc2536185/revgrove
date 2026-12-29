use super::*;
use revgrove_operations::Operations;
use ui::*;
#[path = "model_draft.rs"]
mod assistant;
#[cfg(windows)]
#[path = "commit_copy.rs"]
mod commit_copy;
#[path = "commit_composer.rs"]
mod composer;
#[derive(Clone, Copy, PartialEq)]
pub enum Op {
    Menu,
    File,
    Selection,
    Hunk,
    Commit,
    Branch,
    Switch,
    Add,
    Lock,
    Unlock,
    Fetch,
    Pull,
    Push,
    Stash,
}
use Op::*;
#[path = "file_approval.rs"]
mod file_approval;
#[path = "partial_approval.rs"]
mod partial_approval;
pub(crate) use file_approval::FileRead;
use file_approval::FileReview;
use partial_approval::{Bounds as PartialBounds, Review as PartialReview};
impl Op {
    pub fn name(self, staged: bool) -> &'static str {
        match self {
            Menu => "Git 操作",
            File => {
                if staged {
                    "取消暂存文件"
                } else {
                    "暂存文件"
                }
            }
            Selection => {
                if staged {
                    "取消暂存选区"
                } else {
                    "暂存选区"
                }
            }
            Hunk => {
                if staged {
                    "取消暂存此块"
                } else {
                    "暂存此块"
                }
            }
            Commit => "提交已暂存的修改",
            Branch => "创建本地分支",
            Switch => "切换本地分支",
            Add => "添加工作树",
            Lock => "锁定此工作树",
            Unlock => "解锁此工作树",
            Fetch => "获取远程更新",
            Pull => "拉取分支",
            Push => "推送分支",
            Stash => "储藏当前修改",
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Commit => "提交说明",
            _ => "",
        }
    }
}
pub struct DialogState {
    composer: Option<composer::Composer>,
    #[cfg(windows)]
    copy: Option<commit_copy::Panel>,
    assistant: Option<assistant::Panel>,
    last_local_model: Option<(String, String)>,
    signoff: bool,
    submitted_text: Option<SharedString>,
    watch_draft: Option<Subscription>,
    staged_names: Vec<SharedString>,
    staged_scroll: UniformListScrollHandle,
    pub check_id: u64,
    pub approval: Option<revgrove_operations::IndexSnapshot>,
    file_review: Option<FileReview>,
    partial: Option<PartialReview>,
    pub page: Option<Op>,
    pub busy: bool,
    pub readonly: bool,
    pub error: String,
    input: Entity<TextInput>,
    snapshot: Option<(u64, [u64; 5])>,
    menu_tree: Option<Arc<revgrove_operations::WorktreeSelection>>,
}
impl DialogState {
    fn copy_open(&self) -> bool {
        #[cfg(windows)]
        {
            self.copy.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    pub(super) fn submitted(&self, field: &Entity<TextInput>, cx: &App) -> bool {
        field == &self.input && self.submitted_text.as_ref() == Some(&field.read(cx).content)
    }
    pub(super) fn commit_focus(&self, cx: &App) -> Option<FocusHandle> {
        (self.page == Some(Commit)
            && self.composer.is_none()
            && self.assistant.is_none()
            && !self.copy_open())
        .then(|| self.input.focus_handle(cx))
    }
    pub fn new(readonly: bool, cx: &mut App) -> Self {
        Self {
            composer: None,
            #[cfg(windows)]
            copy: None,
            assistant: None,
            last_local_model: None,
            signoff: false,
            submitted_text: None,
            watch_draft: None,
            staged_names: vec![],
            staged_scroll: Default::default(),
            approval: None,
            file_review: None,
            partial: None,
            check_id: 0,
            page: None,
            busy: false,
            readonly,
            error: String::new(),
            input: TextInput::create("", cx),
            snapshot: None,
            menu_tree: None,
        }
    }
}
impl Shell {
    pub fn offer_switch(&mut self, name: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.start_plan(
            plans::Intent::Checkout(revgrove_operations::CheckoutAction::Local(name.into())),
            w,
            cx,
        )
    }
    pub fn dialog(&mut self, op: Op, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview || self.actions.readonly || self.actions.busy || self.actions.copy_open() {
            return;
        }
        if let Some(page) = match op {
            Fetch => Some(sync::Page::Fetch),
            Pull => Some(sync::Page::Pull),
            Push => Some(sync::Page::Push),
            _ => None,
        } {
            self.actions.page = None;
            self.open_sync(page, w, cx);
            return;
        }
        if op == Branch {
            self.actions.page = None;
            if let Some(id) = self
                .tabs
                .get(self.active)
                .and_then(|t| t.repo.as_ref())
                .and_then(|r| r.head.clone())
            {
                self.start_plan(plans::Intent::CreateBranch(id), w, cx)
            } else {
                self.notice = "请先完成仓库的首次提交".into();
                cx.notify()
            }
            return;
        }
        if op == Add {
            self.start_tree(None, w, cx);
            return;
        }
        if op == Switch {
            self.offer_switch("", w, cx);
            return;
        }
        if op == Stash {
            self.start_plan(
                plans::Intent::CreateStash {
                    scope: revgrove_operations::StashScope::Tracked,
                    keep_index: false,
                },
                w,
                cx,
            );
            return;
        }
        if matches!(op, Lock | Unlock)
            && let Some(t) = self.tabs.get(self.active)
        {
            let Some(shown) = t
                .repo
                .as_ref()
                .and_then(|owner| t.trees.current_write(owner))
                .filter(|shown| {
                    self.actions.page == Some(Menu)
                        && self.actions.snapshot.is_some_and(|(id, _)| id == t.id)
                        && self.actions.menu_tree.as_ref() == Some(shown)
                })
            else {
                self.actions.error = "请先核对当前关联工作树，关闭菜单并按 F5 刷新。".into();
                cx.notify();
                return;
            };
            let intent = if op == Lock {
                plans::Intent::Lock(t.path.clone())
            } else {
                plans::Intent::Unlock(t.path.clone())
            };
            self.start_tree_write(intent, shown, w, cx);
            return;
        }
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if matches!(op, File | Selection | Hunk) && t.preview_locked()
            || matches!(op, Selection | Hunk) && PartialBounds::from_tab(t, op).is_none()
        {
            return;
        }
        self.actions.snapshot = Some((t.id, t.requests.each_ref().map(|r| r.generation)));
        self.actions.menu_tree = t
            .repo
            .as_ref()
            .filter(|_| op == Menu)
            .and_then(|owner| t.trees.current_write(owner));
        self.actions.check_id += 1;
        self.actions.composer = None;
        self.actions.assistant = None;
        self.actions.signoff = false;
        self.actions.submitted_text = None;
        self.actions.watch_draft = None;
        self.actions.staged_names.clear();
        self.actions.staged_scroll = Default::default();
        self.actions.approval = None;
        self.actions.file_review = None;
        self.actions.partial = None;
        if op == File {
            trace(self.startup, "stage-file-dialog");
        }
        if op == Commit
            && let Some(repo) = t.repo.clone()
        {
            let id = self.actions.check_id;
            let expected = t.status.clone();
            self.actions.staged_names = expected
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter(|c| c.index != ' ' && !c.is_untracked() && !c.is_conflicted())
                .map(|c| SharedString::from(c.path.display().to_string()))
                .collect();
            self.jobs
                .run(t.key(Scope::Load), Default::default(), move |c| {
                    let ops = Operations::new(&repo, c);
                    let approval = ops.status_snapshot().map_err(|e| e.to_string()).and_then(
                        |(observed, snapshot)| {
                            if expected.as_deref() == Some(observed.as_slice()) {
                                Ok(snapshot)
                            } else {
                                Err("暂存区变化，请刷新后重试".to_string())
                            }
                        },
                    );
                    Ok(Payload::Checked(id, approval))
                });
        }
        self.menu = None;
        self.actions.page = Some(op);
        self.actions.error.clear();
        if matches!(op, Selection | Hunk) {
            PartialReview::request(t, op, cx, self.actions.check_id);
        }
        if op == File {
            match FileReview::begin(t, self.actions.check_id, cx) {
                Ok(check) => self.actions.file_review = Some(check),
                Err(error) => {
                    self.actions.error = error;
                    trace(self.startup, "stage-file-rejected");
                }
            }
        }
        self.actions.input = if op == Commit {
            t.commit_draft
                .get_or_insert_with(|| TextInput::with_rows("提交摘要，空一行后填写说明", 5, cx))
                .clone()
        } else {
            TextInput::create(op.hint(), cx)
        };
        if op == Commit {
            self.actions.watch_draft = Some(cx.observe(&self.actions.input, |s, _, cx| {
                if s.actions.page == Some(Commit) {
                    cx.notify()
                }
            }));
        }
        if op.hint().is_empty() {
            self.focus.focus(w, cx)
        } else {
            self.actions.input.focus_handle(cx).focus(w, cx)
        }
        cx.notify();
    }
    pub fn dialog_key(&mut self, ev: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.commit_copy_keys(ev, w, cx) {
            cx.stop_propagation();
            return;
        }
        if self.model_draft_keys(ev, w, cx) || self.composer_keys(ev, w, cx) {
            return;
        }
        if self.actions.busy || self.actions.input.read(cx).is_composing() {
            return;
        }
        let k = &ev.keystroke;
        match k.key.as_str() {
            "escape" => {
                self.actions.file_review = None;
                self.actions.partial = None;
                self.actions.page = None;
                self.focus.focus(w, cx);
                cx.notify();
            }
            "enter"
                if !ev.is_held
                    && k.modifiers.control
                    && self.actions.page == Some(Commit)
                    && self.actions.approval.is_some() =>
            {
                self.execute(Commit, self.actions.check_id, cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }
    fn execute(&mut self, op: Op, shown: u64, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        if self.overview
            || self.actions.composer.is_some()
            || self.actions.copy_open()
            || self.actions.assistant.is_some()
            || self.actions.readonly
            || self.actions.busy
            || self.actions.check_id != shown
            || self.actions.page != Some(op)
            || op == Menu
        {
            return;
        }
        if self.actions.snapshot != Some((t.id, t.requests.each_ref().map(|r| r.generation)))
            || t.stale
            || t.dirty.is_some()
            || (matches!(op, File | Selection | Hunk) && t.preview_locked())
            || (matches!(op, Selection | Hunk)
                && self
                    .actions
                    .partial
                    .as_ref()
                    .is_none_or(|review| !review.valid(t, op)))
        {
            if op == File {
                self.actions.file_review = None;
                trace(self.startup, "stage-file-stale");
            }
            self.actions.error = "仓库已有变化，请关闭并刷新后重试".into();
            cx.notify();
            return;
        }
        let Some(repo) = t.repo.clone() else { return };
        let mut text = self.actions.input.read(cx).content.to_string();
        if self.actions.input.read(cx).is_composing() {
            return;
        }
        if op == Commit && (text.trim().is_empty() || self.actions.approval.is_none()) {
            self.actions.error = "请填写提交说明并等待核对完成".into();
            cx.notify();
            return;
        }
        if op != Commit {
            text = text.trim().to_owned();
        }
        let file = t.file.and_then(|i| t.files.get(i)).cloned();
        let patch = t.patch.clone();
        let target = t.target.clone();
        let sel = t.selection();
        let signoff = self.actions.signoff;
        let approval = self.actions.approval.take();
        let file_plan = if op == File {
            let Some(plan) = self
                .actions
                .file_review
                .as_mut()
                .and_then(|review| review.take(t))
            else {
                self.actions.error = "文件或所选侧已经变化，请关闭并重新预览".into();
                trace(self.startup, "stage-file-stale");
                cx.notify();
                return;
            };
            trace(self.startup, "stage-file-confirmed");
            Some(plan)
        } else {
            None
        };
        let opts = t.options;
        if op == Commit {
            self.actions.submitted_text = Some(self.actions.input.read(cx).content.clone());
        }
        self.actions.busy = true;
        self.actions.error.clear();
        self.jobs.write(t.key(Scope::Load), move || {
            let cancel = revgrove_git::CancelToken::default();
            let ops = Operations::new(&repo, &cancel);
            let invalid = || revgrove_git::Error {
                kind: revgrove_git::ErrorKind::InvalidInput,
                code: None,
                message: "预览与当前仓库不一致，或未选中可操作的文件和行".into(),
            };
            match op {
                Menu | Add | Lock | Unlock => Err(invalid()),
                File => ops.file_execute(file_plan.as_deref().ok_or_else(invalid)?),
                Hunk | Selection => {
                    if opts != revgrove_git::DiffOptions::default() {
                        return Err(invalid());
                    }
                    let (a, b) = sel.ok_or_else(invalid)?;
                    let doc = patch.ok_or_else(invalid)?;
                    let file = file.as_ref().ok_or_else(invalid)?;
                    let target = target.as_ref().ok_or_else(invalid)?;
                    if op == Hunk {
                        let index = doc
                            .hunks()
                            .iter()
                            .position(|h| h.header <= a && b < h.end)
                            .ok_or_else(invalid)?;
                        ops.apply_hunk(file, target, &doc, index)
                    } else {
                        ops.apply_lines(file, target, &doc, a..=b)
                    }
                }
                Commit => {
                    let Some(snapshot) = approval else {
                        return Err(invalid());
                    };
                    if signoff {
                        ops.commit_with_signoff(&text, &snapshot)
                    } else {
                        ops.commit_checked(&text, &snapshot)
                    }
                }
                Branch | Fetch | Pull | Push | Stash | Switch => Err(invalid()),
            }
        });
        cx.notify();
    }
    pub fn dialog_view(&self, op: Op, p: Colors, cx: &Context<Self>) -> AnyElement {
        if op == Commit {
            return self.commit_dialog_view(p, cx);
        }
        let t = &self.tabs[self.active];
        let shown = self.actions.check_id;
        let review = self.actions.file_review.as_ref().filter(|_| op == File);
        let staged = review.map_or(t.staged, |r| r.staged);
        let partial = self
            .actions
            .partial
            .as_ref()
            .filter(|r| matches!(op, Selection | Hunk) && r.valid(t, op));
        let ready = match op {
            File => self.actions.error.is_empty() && review.is_some_and(FileReview::ready),
            Selection | Hunk => self.actions.error.is_empty() && partial.is_some(),
            _ => true,
        };
        let mut panel = col()
            .id("action-content")
            .max_h(relative(0.93))
            .overflow_y_scroll()
            .w(px(525.))
            .p_5()
            .gap_3()
            .rounded_lg()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .child(
                row()
                    .gap_2()
                    .child(icon("\u{e8ab}").text_color(rgb(p.accent)))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(17.))
                            .child(op.name(staged)),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(p.dim))
                    .child(t.path.display().to_string()),
            );
        if let Some(repo) = &t.repo {
            let branch = repo.branch.as_deref().unwrap_or("detached HEAD");
            let upstream = t
                .refs
                .iter()
                .find(|r| r.current)
                .and_then(|r| r.upstream.as_deref())
                .unwrap_or("未设置上游");
            panel = panel.child(
                row()
                    .gap_2()
                    .child(badge(p, branch.to_owned()))
                    .child(short(repo.head.as_deref().unwrap_or("无提交")).to_owned())
                    .child("→")
                    .child(upstream.to_owned()),
            );
        }
        if op == Menu {
            for group in [
                vec![Branch, Switch, Add],
                vec![Lock, Unlock, Stash],
                vec![Fetch, Pull, Push],
            ] {
                panel = panel.child(row().gap_2().children(group.into_iter().map(|x| {
                    btn(x.name(false), p, true)
                        .child(x.name(false))
                        .on_click(cx.listener(move |s, _, w, cx| s.dialog(x, w, cx)))
                })));
            }
            if t.repo.as_ref().is_some_and(|r| !r.bare) {
                panel =
                    panel.child(
                        row()
                            .gap_2()
                            .child(btn("repo-settings", p, true).child("仓库设置").on_click(
                                cx.listener(|s, _, w, cx| s.open_repository_settings(w, cx)),
                            ))
                            .child(btn("modules-open", p, true).child("子模块").on_click(
                                cx.listener(|s, _, w, cx| {
                                    s.open_modules(modules::Page::Submodules, w, cx)
                                }),
                            ))
                            .child(btn("lfs-open", p, true).child("Git LFS").on_click(
                                cx.listener(|s, _, w, cx| {
                                    s.open_modules(modules::Page::Lfs, w, cx)
                                }),
                            )),
                    );
            }
            panel = panel.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("暂存与提交位于「本地修改」。工作树锁定和解锁仅适用于当前关联工作树。"),
            );
        } else {
            if matches!(op, File | Selection | Hunk)
                && let Some(file) = review
                    .map(|r| &r.change)
                    .or_else(|| t.file.and_then(|i| t.files.get(i)))
            {
                if op == File
                    && (if staged { file.index } else { file.worktree }) == 'R'
                    && let Some(previous) = &file.old_path
                {
                    panel = panel.child(
                        div()
                            .text_color(rgb(p.dim))
                            .child(format!("原路径  {}", previous.display())),
                    );
                }
                panel = panel.child(div().child(file.path.display().to_string()));
                if let Some(partial) = partial {
                    panel = panel.child(partial.panel(p, &self.actions.staged_scroll, cx));
                } else if matches!(op, Selection | Hunk)
                    && self.actions.partial.is_some()
                    && self.actions.error.is_empty()
                {
                    panel = panel.child(
                        div()
                            .text_color(rgb(p.red))
                            .child("文件或选区已变化，请关闭后重新选择。"),
                    );
                } else if matches!(op, Selection | Hunk) && self.actions.error.is_empty() {
                    panel = panel.child(
                        div()
                            .text_color(rgb(p.dim))
                            .child("正在核对所选增删行与末行边界…"),
                    );
                }
            }
            let text = match op {
                File | Selection | Hunk => "仅修改暂存区，保留工作目录内容。",
                _ => "请确认仓库、分支与操作范围。",
            };
            panel = panel.child(div().text_color(rgb(p.dim)).child(text));
            if op == File && !ready && self.actions.error.is_empty() && !self.actions.busy {
                panel = panel.child(
                    div()
                        .text_color(rgb(p.dim))
                        .child("正在核对文件内容与暂存区…"),
                );
            }
        }
        if op != Menu {
            panel = panel.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child("Git 可能执行仓库配置的钩子和内容过滤器，请确认仓库可信。"),
            );
        }
        if !self.actions.error.is_empty() {
            panel = panel.child(
                div()
                    .id("write-error")
                    .max_h(px(120.))
                    .overflow_y_scroll()
                    .text_color(rgb(p.red))
                    .child(self.actions.error.clone()),
            );
        }
        if self.actions.busy {
            panel = panel.child("Git 正在执行，请等待结果…");
        } else {
            panel = panel.child(
                row()
                    .justify_end()
                    .gap_2()
                    .child(btn("cancel-action", p, false).child("关闭   Esc").on_click(
                        cx.listener(move |s, _, w, cx| {
                            if s.actions.busy
                                || s.actions.check_id != shown
                                || s.actions.page != Some(op)
                            {
                                return;
                            }
                            s.actions.file_review = None;
                            s.actions.partial = None;
                            s.actions.page = None;
                            s.focus.focus(w, cx);
                            cx.notify()
                        }),
                    ))
                    .when(op != Menu && ready, |d| {
                        d.child(
                            btn("run-action", p, true)
                                .id(("run-action", shown))
                                .child(format!("确认{}", op.name(staged)))
                                .on_click(cx.listener(move |s, _, _, cx| s.execute(op, shown, cx))),
                        )
                    }),
            );
        }
        div()
            .absolute()
            .inset_0()
            .bg(rgba(0x03071099))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(panel)
            .into_any_element()
    }
}
