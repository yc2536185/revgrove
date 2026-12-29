//! Export and review are separate from applying a patch. Confirmations hold
//! exact bytes and validated Git paths, never the truncated visual preview.

use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_diff::{PatchBuilder, PatchDirection};
use revgrove_git::{CancelToken, Error, ErrorKind};
use revgrove_operations::{
    Operations, PatchChange, PatchPlan, PatchTarget, read_patch, save_patch,
};
use std::{ops::RangeInclusive, sync::Weak};
#[path = "mail_patch.rs"]
mod mail;
#[path = "mail_import.rs"]
mod mail_import;
#[path = "file_pair_patch.rs"]
mod pair;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Export,
    Apply,
    Restore,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    File,
    Selection,
    All,
    Lines,
}

struct ExportSet {
    target: DiffTarget,
    files: Vec<Change>,
    current: Option<Change>,
    selected: Vec<Change>,
    lines: Option<(Arc<DiffDocument>, RangeInclusive<usize>)>,
    history: Option<PathBuf>,
}

impl ExportSet {
    fn from_tab(tab: &Tab) -> Option<Self> {
        let current = tab.file.and_then(|i| tab.files.get(i)).cloned();
        let lines =
            if tab.options == revgrove_git::DiffOptions::default() && tab.inspecting.is_none() {
                tab.partial_choices()
                    .lines
                    .zip(tab.patch.clone())
                    .map(|((a, b), doc)| (doc, a..=b))
            } else {
                None
            };
        let selected = tab.change_list.selected_changes(&tab.files);
        if tab.files.is_empty() {
            return None;
        }
        Some(Self {
            target: tab.target.clone()?,
            files: tab.files.clone(),
            current,
            selected,
            lines,
            history: None,
        })
    }
    fn changes(&self, scope: Scope) -> &[Change] {
        match scope {
            Scope::File | Scope::Lines => self.current.as_slice(),
            Scope::Selection => &self.selected,
            Scope::All => &self.files,
        }
    }
    fn title(&self) -> String {
        match &self.target {
            DiffTarget::Commit(id) => format!("提交 {} 与其第一父提交的差异", short(id)),
            DiffTarget::Range(a, b) => format!("{} → {}", short(a), short(b)),
            DiffTarget::Staged => "暂存区与 HEAD 的差异".into(),
            DiffTarget::Worktree => "工作区与暂存区的差异（含选中的未跟踪文件）".into(),
            DiffTarget::Untracked => "未跟踪文件".into(),
        }
    }
}

#[derive(Clone)]
struct Checked {
    plan: Arc<PatchPlan>,
    file: Option<(PathBuf, Arc<[u8]>)>,
}

enum Task {
    PairPreview(Arc<[revgrove_git::FilePairEndpoint; 2]>, PathBuf),
    PairPublish(Arc<revgrove_git::FilePairPatch>),
    MailCheck(PathBuf),
    MailApply(Arc<revgrove_operations::interactive::MailPlan>, String),
    MailPreview(Vec<String>, PathBuf),
    MailPublish(Arc<revgrove_git::MailPatchPlan>),
    Export(Arc<ExportSet>, Scope),
    Save(PathBuf, Arc<[u8]>),
    CheckFile(PathBuf, PatchTarget),
    CheckClipboard(Arc<[u8]>, PatchTarget),
    CheckRecovery(PathBuf),
    Apply(Checked, PathBuf),
    Restore(Arc<PatchPlan>),
}

enum Done {
    PairReady(Arc<revgrove_git::FilePairPatch>),
    PairSaved(PathBuf),
    MailPrepared(Arc<mail_import::Review>),
    MailApplied(String),
    MailReady(Arc<revgrove_git::MailPatchPlan>),
    MailSaved(PathBuf),
    Export(Arc<[u8]>, bool),
    Saved(PathBuf),
    Checked(Checked),
    Applied(PathBuf),
    Restored(String),
}

fn invalid(message: &str) -> Error {
    Error {
        kind: ErrorKind::InvalidInput,
        code: None,
        message: message.to_owned(),
    }
}

fn copyable(bytes: &[u8]) -> revgrove_git::Result<&str> {
    if bytes.contains(&0) {
        return Err(invalid("补丁含空字节，请保存为文件"));
    }
    std::str::from_utf8(bytes).map_err(|_| invalid("补丁含非 UTF-8 原始字节，请保存为文件以免失真"))
}

fn extract_preview(bytes: &[u8]) -> Vec<String> {
    bytes[..bytes.len().min(16 * 1024)]
        .split(|&b| b == b'\n')
        .take(80)
        .map(|line| {
            String::from_utf8_lossy(&line[..line.len().min(512)])
                .trim_end_matches('\r')
                .replace('\t', "    ")
        })
        .collect()
}

fn patch_fragment(bytes: &[u8], p: Colors) -> Div {
    let lines = extract_preview(bytes);
    let height = lines.len().min(6) as f32 * 21.;
    col()
        .gap_1()
        .flex_shrink_0()
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(p.dim))
                .child("原始补丁片段 · UTF-8 预览，最多 80 行，长行省略"),
        )
        .child(
            uniform_list("patch-fragment", lines.len(), move |range, _, _| {
                range
                    .map(|i| {
                        let line = &lines[i];
                        let color = if line.starts_with("@@") || line.starts_with("diff ") {
                            p.accent
                        } else if line.starts_with('+') {
                            p.green
                        } else if line.starts_with('-') {
                            p.red
                        } else {
                            p.dim
                        };
                        cut()
                            .w_full()
                            .h(px(21.))
                            .bg(rgb(p.bg))
                            .px_2()
                            .text_size(px(12.))
                            .font_family("Consolas")
                            .text_color(rgb(color))
                            .child(line.clone())
                    })
                    .collect()
            })
            .h(px(height))
            .w_full(),
        )
}

impl Task {
    fn perform(self, repo: &Repository, c: &CancelToken) -> revgrove_git::Result<Done> {
        let ops = Operations::new(repo, c);
        match self {
            Task::PairPreview(ends, path) => {
                let plan =
                    repo.preview_file_pair_patch(&ends[0].revision, &ends[1].revision, &path, c)?;
                if plan.endpoints() != ends.as_ref() {
                    return Err(invalid("版本对象已变化，请重新选择 A 和 B"));
                }
                Ok(Done::PairReady(Arc::new(plan)))
            }
            Task::PairPublish(plan) => {
                plan.publish(c)?;
                Ok(Done::PairSaved(plan.destination().to_owned()))
            }
            Task::MailCheck(path) => ops
                .preview_mail_import(&path)
                .map(mail_import::Review::new)
                .map(Arc::new)
                .map(Done::MailPrepared),
            Task::MailApply(plan, approval) => ops
                .confirm_mail_import(&plan, &approval)
                .map(Done::MailApplied),
            Task::MailPreview(ids, path) => repo
                .preview_mail_patch(&ids, &path, c)
                .map(Arc::new)
                .map(Done::MailReady),
            Task::MailPublish(plan) => {
                plan.publish(c)?;
                Ok(Done::MailSaved(plan.destination().to_owned()))
            }
            Task::Export(source, scope) => {
                if repo.git().open(&repo.root, c)? != *repo {
                    return Err(invalid("当前分支已变化，请刷新后重试"));
                }
                let data = if let Some(path) = &source.history {
                    let changes = repo.changes(&source.target, c)?;
                    let entry = changes
                        .iter()
                        .find(|row| row.path == *path || row.old_path.as_ref() == Some(path))
                        .ok_or_else(|| {
                            invalid("该历史记录使用了其他文件名，请定位提交后选择对应文件")
                        })?;
                    repo.export_patch(&source.target, std::slice::from_ref(entry), c)?
                } else if scope == Scope::Lines {
                    let (doc, range) = source
                        .lines
                        .as_ref()
                        .ok_or_else(|| invalid("请选择完整的改动行"))?;
                    let current = source
                        .current
                        .as_ref()
                        .ok_or_else(|| invalid("请先选择文件"))?;
                    if repo.diff_change(&source.target, current, c)? != doc.raw() {
                        return Err(invalid("选区对应的原始差异已变化"));
                    }
                    PatchBuilder::new(doc)
                        .build(range.clone(), PatchDirection::Forward)
                        .map_err(|err| invalid(&err.to_string()))?
                } else {
                    repo.export_patch(&source.target, source.changes(scope), c)?
                };
                let can_copy = copyable(&data).is_ok();
                Ok(Done::Export(data.into(), can_copy))
            }
            Task::Save(path, bytes) => {
                save_patch(&path, &bytes)?;
                Ok(Done::Saved(path))
            }
            Task::CheckFile(path, target) => {
                let bytes = read_patch(&path)?;
                let plan = ops.patch_preview(bytes.clone(), target)?;
                Ok(Done::Checked(Checked {
                    plan: Arc::new(plan),
                    file: Some((path, bytes)),
                }))
            }
            Task::CheckClipboard(bytes, target) => {
                let plan = ops.patch_preview(bytes, target)?;
                Ok(Done::Checked(Checked {
                    plan: Arc::new(plan),
                    file: None,
                }))
            }
            Task::CheckRecovery(dir) => {
                let plan = ops.patch_recovery_preview(&dir)?;
                Ok(Done::Checked(Checked {
                    plan: Arc::new(plan),
                    file: None,
                }))
            }
            Task::Apply(checked, root) => {
                if let Some((path, bytes)) = checked.file
                    && read_patch(&path)? != bytes
                {
                    return Err(invalid("补丁源文件已变化，请重新检查"));
                }
                let point = ops.patch_execute(&checked.plan, &root)?;
                Ok(Done::Applied(point.directory().to_owned()))
            }
            Task::Restore(plan) => ops.patch_restore(&plan).map(Done::Restored),
        }
    }
}

struct Pending {
    cancel: CancelToken,
    writing: bool,
}

// Mouse listeners belong to the last painted frame. A worker may already
// have installed a different form by the time that listener is invoked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    PairPreview,
    PairPublish,
    Generate(Scope),
    Save(Scope),
    Copy(Scope),
    CheckFile(PatchTarget),
    CheckClipboard(PatchTarget),
    CheckRecovery,
    ApplyFile(PatchTarget),
    ApplyClipboard(PatchTarget),
    Restore(PatchTarget),
    MailPreview,
    MailPublish,
    ImportPreview,
    ImportConfirm,
}

impl Step {
    fn checked(
        page: Page,
        target: PatchTarget,
        planned: PatchTarget,
        recovery: bool,
        file: bool,
    ) -> Option<Self> {
        match (page, recovery, file) {
            (Page::Restore, true, false) => Some(Self::Restore(planned)),
            (Page::Apply, false, true) if planned == target => Some(Self::ApplyFile(planned)),
            (Page::Apply, false, false) if planned == target => Some(Self::ApplyClipboard(planned)),
            _ => None,
        }
    }

    fn enter(self) -> bool {
        matches!(
            self,
            Self::Generate(_)
                | Self::PairPreview
                | Self::CheckFile(_)
                | Self::CheckRecovery
                | Self::MailPreview
                | Self::ImportPreview
        )
    }

    fn read_only(self) -> bool {
        matches!(self, Self::Generate(_) | Self::Copy(_))
    }
}

// A weak reference identifies this particular result, even if the next
// check returns equal bytes. The listener cannot revive a discarded plan.
enum Evidence {
    Form,
    Pair(Weak<revgrove_git::FilePairPatch>),
    Export(Weak<[u8]>),
    Checked(Weak<PatchPlan>),
    Mail(Weak<revgrove_git::MailPatchPlan>),
    Import(Weak<mail_import::Review>),
}

impl Evidence {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Form, Self::Form) => true,
            (Self::Pair(a), Self::Pair(b)) => a.ptr_eq(b),
            (Self::Export(a), Self::Export(b)) => a.ptr_eq(b),
            (Self::Checked(a), Self::Checked(b)) => a.ptr_eq(b),
            (Self::Mail(a), Self::Mail(b)) => a.ptr_eq(b),
            (Self::Import(a), Self::Import(b)) => a.ptr_eq(b),
            _ => false,
        }
    }
}

struct Painted {
    tab: u64,
    field: EntityId,
    step: Step,
    evidence: Evidence,
}

impl Painted {
    fn accepts(&self, current: &Self, active: u64, readonly: bool) -> bool {
        self.tab == active
            && self.tab == current.tab
            && self.field == current.field
            && self.step == current.step
            && (!readonly || self.step.read_only())
            && self.evidence.same(&current.evidence)
    }
}

pub(crate) struct PatchDialog {
    tab: u64,
    repo: Repository,
    page: Page,
    scope: Scope,
    target: PatchTarget,
    source: Option<Arc<ExportSet>>,
    pair: Option<pair::Draft>,
    mail: Option<mail::Draft>,
    import: Option<mail_import::Draft>,
    path: Entity<TextInput>,
    exported: Option<Arc<[u8]>>,
    can_copy: bool,
    checked: Option<Checked>,
    pending: Option<Arc<Pending>>,
    problem: String,
    message: String,
}

impl PatchDialog {
    fn button(&self, clipboard: bool) -> Option<Painted> {
        if self.pending.is_some() {
            return None;
        }
        let (step, evidence) = if let Some(pair) = &self.pair {
            if clipboard || pair.saved.is_some() {
                return None;
            }
            match &pair.plan {
                None => (Step::PairPreview, Evidence::Form),
                Some(plan) => (Step::PairPublish, Evidence::Pair(Arc::downgrade(plan))),
            }
        } else if let Some(mail) = &self.mail {
            if clipboard || mail.saved.is_some() {
                return None;
            }
            match &mail.plan {
                None => (Step::MailPreview, Evidence::Form),
                Some(plan) => (Step::MailPublish, Evidence::Mail(Arc::downgrade(plan))),
            }
        } else if let Some(import) = &self.import {
            if clipboard || !self.message.is_empty() {
                return None;
            }
            match &import.review {
                None => (Step::ImportPreview, Evidence::Form),
                Some(review) => (
                    Step::ImportConfirm,
                    Evidence::Import(Arc::downgrade(review)),
                ),
            }
        } else if let Some(checked) = &self.checked {
            if clipboard {
                return None;
            }
            let step = Step::checked(
                self.page,
                self.target,
                checked.plan.target(),
                checked.plan.is_recovery(),
                checked.file.is_some(),
            )?;
            (step, Evidence::Checked(Arc::downgrade(&checked.plan)))
        } else {
            match (self.page, clipboard, &self.exported) {
                (Page::Export, false, None) if self.source.is_some() => {
                    (Step::Generate(self.scope), Evidence::Form)
                }
                (Page::Export, false, Some(bytes)) => (
                    Step::Save(self.scope),
                    Evidence::Export(Arc::downgrade(bytes)),
                ),
                (Page::Export, true, Some(bytes)) if self.can_copy => (
                    Step::Copy(self.scope),
                    Evidence::Export(Arc::downgrade(bytes)),
                ),
                (Page::Apply, false, None) => (Step::CheckFile(self.target), Evidence::Form),
                (Page::Apply, true, None) => (Step::CheckClipboard(self.target), Evidence::Form),
                (Page::Restore, false, None) => (Step::CheckRecovery, Evidence::Form),
                _ => return None,
            }
        };
        Some(Painted {
            tab: self.tab,
            field: self.path.entity_id(),
            step,
            evidence,
        })
    }

    fn submit_click(
        &self,
        clipboard: bool,
        cx: &Context<Shell>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let painted = self.button(clipboard);
        cx.listener(move |s, _, w, cx| {
            if let Some(button) = &painted {
                s.patch_submit(button, w, cx);
            }
        })
    }
}

impl Drop for PatchDialog {
    fn drop(&mut self) {
        if let Some(job) = self.pending.take() {
            job.cancel.cancel();
        }
    }
}

impl Shell {
    /// A read-only Diff selection may be exported as a patch without ever
    /// making it a staging range. Use the normal worker's source recheck,
    /// PatchBuilder and UTF-8 gate before exposing the clipboard button.
    pub(crate) fn review_reader_patch(
        &mut self,
        rows: RangeInclusive<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.patch_dialog.is_some() || self.actions.busy {
            return;
        }
        let Some(doc) = self.tabs.get(self.active).and_then(|t| t.patch.clone()) else {
            return;
        };
        self.open_patch_dialog(None, w, cx);
        let Some(dialog) = self.patch_dialog.as_mut() else {
            return;
        };
        let Some(shared) = dialog.source.as_mut() else {
            return;
        };
        let Some(source) = Arc::get_mut(shared) else {
            return;
        };
        source.lines = Some((doc, rows));
        dialog.scope = Scope::Lines;
        let job = Task::Export(Arc::clone(shared), Scope::Lines);
        self.patch_task(job, w, cx);
    }

    pub(crate) fn open_patch_dialog(
        &mut self,
        history: Option<(String, PathBuf)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overview
            || self.actions.busy
            || self.actions.page.is_some()
            || self.patch_dialog.is_some()
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.comparing_file_revisions() {
            self.notice = "历史版本对照仅供阅读，请先返回文件历史".into();
            cx.notify();
            return;
        }
        let Some(repo) = tab.repo.clone() else { return };
        let source = if let Some((id, path)) = history {
            Some(ExportSet {
                target: DiffTarget::Commit(id),
                history: Some(path),
                files: vec![],
                current: None,
                selected: vec![],
                lines: None,
            })
        } else {
            ExportSet::from_tab(tab)
        };
        let scope = match source.as_ref() {
            Some(s) if s.selected.len() > 1 => Scope::Selection,
            Some(s) if s.current.is_some() || s.history.is_some() => Scope::File,
            _ => Scope::All,
        };
        let page = if source.is_some() || self.actions.readonly || repo.bare {
            Page::Export
        } else {
            Page::Apply
        };
        let path = TextInput::create("补丁文件或恢复点的绝对路径", cx);
        self.patch_dialog = Some(PatchDialog {
            tab: tab.id,
            repo,
            page,
            scope,
            target: PatchTarget::Worktree,
            source: source.map(Arc::new),
            pair: None,
            mail: None,
            import: None,
            path,
            exported: None,
            can_copy: false,
            checked: None,
            pending: None,
            problem: String::new(),
            message: String::new(),
        });
        self.menu = None;
        self.focus.focus(w, cx);
        trace(self.startup, "patch-dialog");
        cx.notify();
    }

    fn patch_page(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        if d.pending.is_some()
            || d.checked.is_some()
            || d.import.is_some()
            || d.mail.is_some()
            || d.pair.is_some()
            || (page != Page::Export && (self.actions.readonly || d.repo.bare))
        {
            return;
        }
        d.page = page;
        d.checked = None;
        d.exported = None;
        d.message.clear();
        d.problem.clear();
        d.path.update(cx, |field, c| field.reset(w, c));
        if page == Page::Export {
            self.focus.focus(w, cx);
        } else {
            d.path.focus_handle(cx).focus(w, cx);
        }
        cx.notify();
    }

    fn patch_task(&mut self, job: Task, w: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.patch_dialog.as_mut() else {
            return;
        };
        let writing = matches!(
            job,
            Task::Save(..)
                | Task::PairPublish(_)
                | Task::Apply(..)
                | Task::Restore(..)
                | Task::MailPublish(_)
                | Task::MailApply(..)
        );
        if self.actions.busy || dialog.pending.is_some() || (writing && self.actions.readonly) {
            return;
        }
        let pending = Arc::new(Pending {
            cancel: CancelToken::new(),
            writing,
        });
        dialog.pending = Some(pending.clone());
        dialog.message.clear();
        dialog.problem.clear();
        self.actions.busy = writing;
        let repo = dialog.repo.clone();
        let token = pending.cancel.clone();
        let group =
            revgrove_git::journal::Request::new(dialog.tab, revgrove_git::journal::Task::Patch);
        let task = cx
            .background_executor()
            .spawn(async move { group.run(|| job.perform(&repo, &token)) });
        self.focus.focus(w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(d) = s
                    .patch_dialog
                    .as_mut()
                    .filter(|v| v.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &pending)))
                else {
                    return;
                };
                d.pending = None;
                if writing {
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        match d.page {
                            _ if d.import.is_some() => "导入邮件补丁",
                            Page::Export if d.pair.is_some() => "导出文件版本补丁",
                            Page::Export if d.mail.is_some() => "导出邮件补丁",
                            Page::Export => "导出补丁",
                            Page::Apply => "应用补丁",
                            Page::Restore => "恢复补丁",
                        },
                        activity::Outcome::from_result(&result),
                    );
                }
                match result {
                    Err(error) => {
                        d.problem = error.to_string();
                        d.checked = None;
                        if let Some(pair) = &mut d.pair {
                            pair.plan = None;
                            d.path.focus_handle(cx).focus(w, cx);
                            trace(s.startup, "file-pair-patch-failed");
                        } else if let Some(import) = &mut d.import {
                            import.clear(w, cx);
                            d.path.focus_handle(cx).focus(w, cx);
                            trace(
                                s.startup,
                                if writing { "am-refused" } else { "am-rejected" },
                            );
                        } else if let Some(mail) = &mut d.mail {
                            mail.plan = None;
                            d.path.focus_handle(cx).focus(w, cx);
                            trace(s.startup, "mail-failed");
                        } else {
                            trace(s.startup, "patch-failed");
                        }
                    }
                    Ok(Done::PairReady(plan)) => {
                        if let Some(pair) = &mut d.pair {
                            if !s.actions.readonly
                                && s.tabs.get(s.active).is_some_and(|t| pair.current(t))
                                && pair.accepts(&plan, &d.path.read(cx).content)
                            {
                                pair.plan = Some(plan);
                                trace(s.startup, "file-pair-patch-ready");
                            } else {
                                d.problem = "版本或目标已变化，请重新选择并预览".into();
                                trace(s.startup, "file-pair-patch-failed");
                            }
                        }
                    }
                    Ok(Done::PairSaved(path)) => {
                        if let Some(pair) = &mut d.pair {
                            pair.saved = Some(path);
                            pair.plan = None;
                            trace(s.startup, "file-pair-patch-saved");
                        }
                    }
                    Ok(Done::MailPrepared(review)) => {
                        if let Some(import) = &mut d.import {
                            import.install(review, s.startup, w, cx);
                        }
                    }
                    Ok(Done::MailApplied(message)) => {
                        if let Some(import) = &mut d.import {
                            import.clear(w, cx);
                            d.message = message;
                            trace(s.startup, "am-published");
                        }
                        if let Some(tab) = s.tabs.iter_mut().find(|t| t.id == d.tab) {
                            tab.refresh(&s.jobs);
                        }
                    }
                    Ok(Done::MailReady(plan)) => {
                        if let Some(mail) = &mut d.mail {
                            trace(
                                s.startup,
                                &format!(
                                    "mail-ready commits={} files={} bytes={}",
                                    plan.commits().len(),
                                    plan.commits().iter().map(|c| c.files.len()).sum::<usize>(),
                                    plan.bytes().len()
                                ),
                            );
                            mail.plan = Some(plan);
                        }
                    }
                    Ok(Done::MailSaved(path)) => {
                        if let Some(mail) = &mut d.mail {
                            mail.saved = Some(path);
                            mail.plan = None;
                            trace(s.startup, "mail-saved");
                        }
                    }
                    Ok(Done::Export(bytes, can_copy)) => {
                        d.exported = Some(bytes);
                        d.can_copy = can_copy;
                        trace(s.startup, "patch-exported");
                    }
                    Ok(Done::Saved(path)) => {
                        d.message = format!("已保存 {}", path.display());
                        trace(s.startup, "patch-saved");
                    }
                    Ok(Done::Checked(checked)) => {
                        d.checked = Some(checked);
                        trace(s.startup, "patch-checked");
                    }
                    Ok(outcome) => {
                        d.checked = None;
                        if let Done::Applied(point) = outcome {
                            d.page = Page::Restore;
                            d.path.update(cx, |field, c| {
                                field.set_value(point.display().to_string(), w, c)
                            });
                            d.message = format!("补丁已应用。恢复点保存在 {}", point.display());
                            trace(s.startup, "patch-applied");
                        } else if let Done::Restored(message) = outcome {
                            d.path.update(cx, |field, c| field.reset(w, c));
                            d.message = message;
                            trace(s.startup, "patch-restored");
                        }
                        if let Some(tab) = s.tabs.iter_mut().find(|t| t.id == d.tab) {
                            tab.refresh(&s.jobs);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn patch_pick(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.patch_dialog else { return };
        let page = d.page;
        let importing = d.import.is_some();
        let file_pair = d.pair.is_some();
        let input = d.path.clone();
        let initial = file_pair.then(|| input.read(cx).content.clone());
        let mail_name = d.mail.as_ref().map(mail::Draft::suggested_name);
        cx.spawn_in(w, async move |this, cx| {
            let picker = rfd::AsyncFileDialog::new();
            let picked = match page {
                _ if importing => {
                    picker
                        .set_title("选择邮件补丁")
                        .add_filter("Git 邮件", &["patch", "mbox"])
                        .pick_file()
                        .await
                }
                Page::Export if file_pair => {
                    picker
                        .set_title("导出文件版本补丁到仓库外的新文件")
                        .add_filter("Git 补丁", &["patch"])
                        .set_file_name("file-versions.patch")
                        .save_file()
                        .await
                }
                Page::Export if mail_name.is_some() => {
                    picker
                        .set_title("导出邮件补丁到仓库外的新文件")
                        .add_filter("Git 邮件补丁", &["patch", "mbox"])
                        .set_file_name(mail_name.unwrap_or_default())
                        .save_file()
                        .await
                }
                Page::Export => {
                    picker
                        .set_title("保存原始补丁")
                        .set_file_name("changes.patch")
                        .save_file()
                        .await
                }
                Page::Apply => picker.set_title("选择补丁文件").pick_file().await,
                Page::Restore => {
                    picker
                        .set_title("选择 sg-patch-* 恢复点目录")
                        .pick_folder()
                        .await
                }
            };
            if let Some(path) = picked {
                let _ = this.update_in(cx, |s, w, cx| {
                    if let Some(d) = s.patch_dialog.as_ref()
                        && d.path == input
                        && d.page == page
                        && d.import.is_some() == importing
                        && d.pair.is_some() == file_pair
                        && initial
                            .as_ref()
                            .is_none_or(|text| text == &d.path.read(cx).content)
                        && d.pair.as_ref().is_none_or(|m| {
                            m.plan.is_none()
                                && m.saved.is_none()
                                && s.tabs.get(s.active).is_some_and(|t| m.current(t))
                        })
                        && d.import
                            .as_ref()
                            .is_none_or(|m| m.review.is_none() && d.message.is_empty())
                        && d.pending.is_none()
                        && d.checked.is_none()
                        && d.mail
                            .as_ref()
                            .is_none_or(|m| m.plan.is_none() && m.saved.is_none())
                    {
                        input.update(cx, |f, c| {
                            f.set_value(path.path().display().to_string(), w, c)
                        });
                        input.focus_handle(cx).focus(w, cx);
                    }
                });
            }
        })
        .detach();
    }

    fn patch_enter(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(button) = self.patch_dialog.as_ref().and_then(|d| d.button(false))
            && button.step.enter()
        {
            self.patch_submit(&button, w, cx);
        }
    }

    fn patch_submit(&mut self, painted: &Painted, w: &mut Window, cx: &mut Context<Self>) {
        if self.overview || self.actions.busy || self.input_menu.is_some() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        let clipboard = matches!(painted.step, Step::CheckClipboard(_) | Step::Copy(_));
        let Some(current) = d.button(clipboard) else {
            return;
        };
        if !painted.accepts(&current, tab.id, self.actions.readonly)
            || d.path.read(cx).is_composing()
        {
            return;
        }
        if tab.repo.as_ref() != Some(&d.repo) {
            d.problem = "仓库状态已变化，请关闭补丁窗口并重新打开。".into();
            cx.notify();
            return;
        }
        let path = PathBuf::from(d.path.read(cx).content.trim().trim_matches('"'));
        let job = match painted.step {
            Step::PairPreview | Step::PairPublish => return self.submit_pair(w, cx),
            Step::MailPreview => return self.submit_mail(false, w, cx),
            Step::MailPublish => return self.submit_mail(true, w, cx),
            Step::ImportPreview => return self.submit_import(false, w, cx),
            Step::ImportConfirm => return self.submit_import(true, w, cx),
            Step::Generate(scope) => {
                let Some(source) = &d.source else { return };
                Task::Export(source.clone(), scope)
            }
            Step::Save(_) => {
                let Some(bytes) = &d.exported else { return };
                Task::Save(path, bytes.clone())
            }
            Step::Copy(_) => {
                let Some(bytes) = &d.exported else { return };
                match copyable(bytes) {
                    Ok(value) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(value.to_owned()));
                        d.message = "已复制补丁文本".into();
                    }
                    Err(e) => d.problem = e.to_string(),
                }
                cx.notify();
                return;
            }
            Step::CheckFile(target) => Task::CheckFile(path, target),
            Step::CheckClipboard(target) => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    d.problem = "剪贴板中没有文本补丁".into();
                    cx.notify();
                    return;
                };
                Task::CheckClipboard(text.into_bytes().into(), target)
            }
            Step::CheckRecovery => Task::CheckRecovery(path),
            Step::ApplyFile(_) | Step::ApplyClipboard(_) => {
                let Some(check) = d.checked.clone() else {
                    return;
                };
                let Some(root) = recovery::location() else {
                    d.problem = "没有可用的本地恢复目录".into();
                    cx.notify();
                    return;
                };
                Task::Apply(check, root)
            }
            Step::Restore(_) => {
                let Some(check) = &d.checked else { return };
                Task::Restore(check.plan.clone())
            }
        };
        self.patch_task(job, w, cx);
    }

    fn close_patch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        if d.pending.as_ref().is_some_and(|p| p.writing) {
            return;
        }
        if d.pending.is_none() && d.checked.take().is_some() {
            d.problem.clear();
        } else {
            self.patch_dialog = None;
            self.focus.focus(w, cx);
        }
        cx.notify();
    }

    pub(crate) fn patch_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = self.patch_dialog.as_ref() else {
            return false;
        };
        if d.path.read(cx).is_composing() {
            return true;
        }
        if d.pair.is_some() {
            self.pair_patch_keys(event, w, cx);
            return true;
        }
        if d.mail.is_some() {
            self.mail_keys(event, w, cx);
            return true;
        }
        if d.import.is_some() {
            self.import_keys(event, w, cx);
            return true;
        }
        if event.keystroke.key == "escape" {
            self.close_patch(w, cx);
        } else if event.keystroke.key == "enter" {
            self.patch_enter(w, cx);
        }
        true
    }

    pub(crate) fn patch_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let d = self.patch_dialog.as_ref().expect("active patch dialog");
        if let Some(pair) = &d.pair {
            return pair.view(d, p, cx);
        }
        if let Some(mail) = &d.mail {
            return mail.view(d, p, cx);
        }
        if let Some(import) = &d.import {
            return import.view(d, p, cx);
        }
        let mut panel = col()
            .id("patch-main")
            .w(px(694.))
            .max_w(relative(0.94))
            .max_h(relative(0.92))
            .overflow_y_scroll()
            .p_5()
            .gap_3()
            .rounded_lg()
            .bg(rgb(p.panel))
            .text_color(rgb(p.text))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .child(
                row()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.))
                    .child(glyph(Glyph::File))
                    .child("Git 补丁"),
            )
            .child(
                cut()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(d.repo.root.display().to_string()),
            );
        let quiet = |s: &str| {
            div()
                .text_size(px(12.))
                .text_color(rgb(p.dim))
                .child(s.to_owned())
        };
        let mut submit = None;
        let mut clipboard = None;
        let mut path = false;
        let mut back = Some("关闭");
        if let Some(pending) = &d.pending {
            if pending.writing {
                back = None;
            }
            panel = panel.child(row().gap_2().child(glyph(Glyph::Clock)).child(
                if pending.writing {
                    "正在写入并验证结果…"
                } else {
                    "正在读取并核对补丁…"
                },
            ));
        } else if let Some(snapshot) = &d.checked {
            let plan = snapshot.plan.clone();
            let restore = plan.is_recovery();
            back = Some("返回");
            submit = Some(if restore {
                "确认恢复"
            } else {
                "确认应用"
            });
            panel = panel
                .child(div().rounded_md().bg(rgb(p.bg)).p_3().child(plan.summary()))
                .child(quiet(match plan.target() {
                    PatchTarget::Worktree => "只修改列出的工作区文件，保留暂存区。",
                    PatchTarget::Index => "只修改列出的暂存区条目，保留工作区原文件。",
                }));
            let count = plan.files().len();
            panel = panel.child(
                uniform_list("patch-paths", count, move |range, _, _| {
                    range
                        .map(|i| {
                            let info = &plan.files()[i];
                            let (label, color) = match info.change {
                                PatchChange::Create => ("新增", p.green),
                                PatchChange::Delete => ("删除", p.red),
                                PatchChange::Modify => ("修改", p.accent),
                            };
                            let count = match (info.added, info.deleted) {
                                (Some(a), Some(b)) => format!("+{a}   −{b}"),
                                _ => "二进制".into(),
                            };
                            let name = info.path.display().to_string();
                            row()
                                .id(("patch-path", i))
                                .h(px(27.))
                                .w_full()
                                .gap_2()
                                .child(div().text_color(rgb(color)).child(label))
                                .child(cut().flex_1().child(name.clone()))
                                .child(count)
                                .tooltip(tip(name, p))
                        })
                        .collect()
                })
                .w_full()
                .h(px(count.min(9) as f32 * 27.))
                .flex_shrink_0(),
            );
            if let Some((path, _)) = &snapshot.file {
                panel = panel.child(quiet(&format!("来源   {}", path.display())));
            }
            panel=panel.child(quiet(if restore {
                "仅恢复本应用创建的可信记录。将反向应用原补丁，恢复后重新核对原始字节。"
            }else{
                "已通过 Git 检查。确认后会再次核对仓库和文件，先把原始内容保存到本机明文恢复点，再应用补丁。"
            }));
        } else {
            let mut modes = row().gap_2();
            for (page, id, name) in [
                (Page::Export, "patch-export", "导出与复制"),
                (Page::Apply, "patch-apply", "检查与应用"),
                (Page::Restore, "patch-restore", "恢复应用"),
            ] {
                if page == Page::Export || (!self.actions.readonly && !d.repo.bare) {
                    modes = modes.child(
                        btn(id, p, d.page == page)
                            .child(name)
                            .on_click(cx.listener(move |s, _, w, cx| s.patch_page(page, w, cx))),
                    );
                }
            }
            if !self.actions.readonly && !d.repo.bare {
                modes = modes.child(
                    btn("patch-mail-import", p, false)
                        .child("导入邮件…")
                        .tooltip(tip(
                            "在隔离工作树预演 git am，核对后再在干净的本地分支导入",
                            p,
                        ))
                        .on_click(cx.listener(|s, _, w, cx| s.open_mail_import(w, cx))),
                );
            }
            panel = panel.child(modes);
            match d.page {
                Page::Export => {
                    if let Some(set) = &d.source {
                        panel = panel.child(quiet(&set.title()));
                        if let Some(name) = &set.history {
                            panel = panel.child(cut().child(name.display().to_string()));
                        } else {
                            let mut choices = row().gap_1().flex_wrap();
                            for (scope, id, label, visible) in [
                                (
                                    Scope::File,
                                    "patch-current",
                                    "当前文件",
                                    set.current.is_some(),
                                ),
                                (
                                    Scope::Selection,
                                    "patch-selected",
                                    "已选文件",
                                    !set.selected.is_empty(),
                                ),
                                (Scope::All, "patch-all", "本组全部", !set.files.is_empty()),
                                (Scope::Lines, "patch-lines", "选中行", set.lines.is_some()),
                            ] {
                                if visible {
                                    let title = if scope == Scope::Lines {
                                        label.to_owned()
                                    } else {
                                        format!("{label} ({})", set.changes(scope).len())
                                    };
                                    choices = choices.child(
                                        btn(id, p, d.scope == scope).child(title).on_click(
                                            cx.listener(move |s, _, _, cx| {
                                                if let Some(d) = s.patch_dialog.as_mut()
                                                    && d.pending.is_none()
                                                    && d.page == Page::Export
                                                    && d.mail.is_none()
                                                    && d.import.is_none()
                                                {
                                                    d.scope = scope;
                                                    d.exported = None;
                                                    d.problem.clear();
                                                    d.message.clear();
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    );
                                }
                            }
                            panel = panel.child(choices);
                            let count = set.changes(d.scope).len();
                            let chosen = set.clone();
                            let scope = d.scope;
                            if count > 0 {
                                panel = panel.child(
                                    uniform_list("patch-export-list", count, move |range, _, _| {
                                        range
                                            .map(|i| {
                                                let file = &chosen.changes(scope)[i];
                                                let name = if let Some(old) = &file.old_path {
                                                    format!(
                                                        "{} → {}",
                                                        old.display(),
                                                        file.path.display()
                                                    )
                                                } else {
                                                    file.path.display().to_string()
                                                };
                                                cut()
                                                    .id(("patch-export-row", i))
                                                    .h(px(23.))
                                                    .child(name.clone())
                                                    .tooltip(tip(name, p))
                                            })
                                            .collect()
                                    })
                                    .w_full()
                                    .h(px(count.min(4) as f32 * 23.))
                                    .flex_shrink_0(),
                                );
                            }
                        }
                        if let Some(bytes) = &d.exported {
                            panel = panel.child(format!("{} 字节 · 已生成补丁", bytes.len()));
                            if d.can_copy {
                                clipboard = Some("复制补丁");
                            } else {
                                panel =
                                    panel.child(quiet("包含非 UTF-8 字节，只能按原始字节保存。"));
                            }
                            if !self.actions.readonly {
                                path = true;
                                submit = Some("保存文件");
                            } else {
                                panel = panel.child(quiet(
                                    "只读模式 · 可预览补丁，不可保存文件或应用更改。",
                                ));
                            }
                        } else {
                            submit = Some("生成补丁");
                            panel=panel.child(quiet("导出原始内容，不使用忽略空白的显示结果。重命名按删除旧路径和新增新路径表示。"));
                        }
                    } else {
                        panel = panel
                            .child(quiet("没有可导出的文件。请选择提交、比较区间或本地修改。"));
                    }
                }
                Page::Apply => {
                    let mut targets = row().gap_2().child("应用位置");
                    for (target, id) in [
                        (PatchTarget::Worktree, "patch-worktree"),
                        (PatchTarget::Index, "patch-index"),
                    ] {
                        targets = targets.child(
                            btn(id, p, d.target == target)
                                .child(target.label())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let Some(dialog) = s.patch_dialog.as_mut()
                                        && dialog.pending.is_none()
                                        && dialog.checked.is_none()
                                        && dialog.page == Page::Apply
                                        && dialog.import.is_none()
                                    {
                                        dialog.target = target;
                                        cx.notify();
                                    }
                                })),
                        );
                    }
                    panel=panel.child(targets).child(quiet(
                        "选择 Git 补丁或带 a/、b/ 前缀的统一差异。请先检查所有文件，确认前不会写入目标。"
                    ));
                    path = true;
                    submit = Some("检查文件");
                    clipboard = Some("检查剪贴板");
                }
                Page::Restore => {
                    panel = panel.child(quiet(
                        "选择当前工作树的 sg-patch-* 恢复目录。仅加载本机可信记录。",
                    ));
                    if let Some(root) = recovery::location() {
                        panel = panel.child(quiet(&format!("默认位置   {}", root.display())));
                    }
                    path = true;
                    submit = Some("检查恢复点");
                }
            }
        }
        if d.pending.is_none() {
            if let Some(snapshot) = &d.checked {
                panel = panel.child(patch_fragment(snapshot.plan.raw(), p));
            } else if let Some(bytes) = &d.exported {
                panel = panel.child(patch_fragment(bytes, p));
            }
        }
        if path {
            panel = panel.child(
                row()
                    .gap_2()
                    .child(
                        crate::probe::instrument(div().id("patch-path"), &"patch-path".into())
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(input_field(&d.path, p)),
                    )
                    .child(
                        btn("patch-browse", p, false)
                            .child(glyph(Glyph::Folder))
                            .child("选择")
                            .on_click(cx.listener(|s, _, w, cx| s.patch_pick(w, cx))),
                    ),
            );
        }
        if !d.message.is_empty() {
            panel = panel.child(
                div()
                    .bg(rgb(p.add))
                    .p_2()
                    .rounded_md()
                    .child(d.message.clone()),
            );
        }
        if !d.problem.is_empty() {
            panel = panel.child(
                div()
                    .bg(rgb(p.del))
                    .text_color(rgb(p.red))
                    .p_2()
                    .rounded_md()
                    .child(d.problem.clone()),
            );
        }
        let mut buttons = row().gap_2().justify_end();
        if let Some(label) = back {
            buttons = buttons.child(
                btn("patch-close", p, false)
                    .child(label)
                    .on_click(cx.listener(|s, _, w, cx| s.close_patch(w, cx))),
            );
        }
        if let Some(label) = clipboard {
            buttons = buttons.child(
                btn("patch-clipboard", p, false)
                    .child(glyph(Glyph::Copy))
                    .child(label)
                    .on_click(d.submit_click(true, cx)),
            );
        }
        if let Some(label) = submit {
            buttons = buttons.child(
                primary(
                    if d.checked.is_some() {
                        "patch-confirm"
                    } else {
                        "patch-submit"
                    },
                    p,
                )
                .child(label)
                .on_click(d.submit_click(false, cx)),
            );
        }
        overlay(panel.child(buttons))
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Evidence, Page, Painted, PatchTarget, Scope, Step, copyable};

    fn button(step: Step) -> Painted {
        Painted {
            tab: 4,
            field: 27u64.into(),
            step,
            evidence: Evidence::Form,
        }
    }

    #[test]
    fn an_earlier_paint_cannot_escalate_a_check_or_export_into_a_write() {
        use PatchTarget::{Index, Worktree};
        use Step::*;
        // Deliberately give both actions identical owners and evidence to
        // isolate the listener's phase check, including a late clipboard click.
        for (first, next) in [
            (Generate(Scope::File), Save(Scope::File)),
            (Generate(Scope::File), Generate(Scope::All)),
            (Copy(Scope::Lines), Save(Scope::Lines)),
            (CheckFile(Index), CheckFile(Worktree)),
            (CheckClipboard(Index), CheckFile(Index)),
            (CheckFile(Worktree), ApplyFile(Worktree)),
            (CheckClipboard(Index), ApplyClipboard(Index)),
            (CheckClipboard(Worktree), ApplyFile(Worktree)),
            (ApplyFile(Worktree), ApplyClipboard(Worktree)),
            (ApplyFile(Index), ApplyFile(Worktree)),
            (CheckRecovery, Restore(Index)),
            (Restore(Index), ApplyFile(Index)),
            (MailPreview, MailPublish),
            (PairPreview, PairPublish),
            (PairPublish, MailPublish),
            (ImportPreview, ImportConfirm),
            (ImportConfirm, MailPublish),
        ] {
            assert!(
                !button(first).accepts(&button(next), 4, false),
                "{first:?} -> {next:?}"
            );
            assert!(!button(next).accepts(&button(first), 4, false));
        }
    }

    #[test]
    fn an_equal_rebuilt_preview_another_tab_and_a_reopened_dialog_require_new_clicks() {
        let save = |bytes: &Arc<[u8]>| Painted {
            evidence: Evidence::Export(Arc::downgrade(bytes)),
            ..button(Step::Save(Scope::Selection))
        };
        let first: Arc<[u8]> = Arc::from(&b"same data"[..]);
        let other: Arc<[u8]> = Arc::from(&b"same data"[..]);
        let painted = save(&first);
        let mut current = save(&first);
        assert!(painted.accepts(&current, 4, false));
        assert!(!painted.accepts(&current, 4, true));
        assert!(!painted.accepts(&current, 5, false));
        current.tab = 5;
        assert!(!painted.accepts(&current, 4, false));
        current.tab = 4;
        current.field = 28u64.into();
        assert!(!painted.accepts(&current, 4, false));
        assert!(!painted.accepts(&save(&other), 4, false));
        drop(first);
        assert!(!painted.accepts(&save(&other), 4, false));
    }

    #[test]
    fn a_confirmed_patch_must_match_its_page_source_and_destination() {
        use PatchTarget::{Index, Worktree};
        assert_eq!(
            Step::checked(Page::Apply, Index, Index, false, true),
            Some(Step::ApplyFile(Index))
        );
        assert_eq!(
            Step::checked(Page::Apply, Index, Index, false, false),
            Some(Step::ApplyClipboard(Index))
        );
        assert_eq!(
            Step::checked(Page::Restore, Worktree, Index, true, false),
            Some(Step::Restore(Index))
        );
        for (page, target, recovery, file) in [
            (Page::Export, Index, false, true),
            (Page::Apply, Worktree, false, true),
            (Page::Apply, Index, true, false),
            (Page::Restore, Index, false, false),
            (Page::Restore, Index, true, true),
        ] {
            assert!(Step::checked(page, target, Index, recovery, file).is_none());
        }
    }

    #[test]
    fn enter_is_preview_only_and_readonly_is_limited_to_patch_generation_and_copy() {
        use PatchTarget::{Index, Worktree};
        use Step::*;
        for step in [
            Generate(Scope::File),
            CheckFile(Worktree),
            CheckRecovery,
            PairPreview,
            MailPreview,
            ImportPreview,
        ] {
            assert!(step.enter());
        }
        for step in [
            Save(Scope::File),
            Copy(Scope::All),
            CheckClipboard(Index),
            ApplyFile(Index),
            ApplyClipboard(Worktree),
            Restore(Index),
            PairPublish,
            MailPublish,
            ImportConfirm,
        ] {
            assert!(!step.enter());
        }
        for step in [Generate(Scope::Lines), Copy(Scope::File)] {
            assert!(button(step).accepts(&button(step), 4, true));
        }
        for step in [
            Save(Scope::File),
            CheckFile(Worktree),
            CheckClipboard(Index),
            CheckRecovery,
            ApplyFile(Index),
            ApplyClipboard(Worktree),
            Restore(Index),
            PairPreview,
            PairPublish,
            MailPreview,
            MailPublish,
            ImportPreview,
            ImportConfirm,
        ] {
            assert!(!button(step).accepts(&button(step), 4, true));
        }
    }

    #[test]
    fn clipboard_export_never_replaces_unknown_bytes_or_embedded_nuls() {
        assert!(copyable(b"+a\0b\n").is_err());
        assert!(copyable(b"-\xff\n").is_err());
        assert_eq!(copyable("+中文\r\n".as_bytes()).unwrap(), "+中文\r\n");
    }
}
