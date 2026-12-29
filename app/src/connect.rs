//! Repository creation and remote-management dialogs.
//! Workers return only sanitized errors and typed progress. The UI never
//! receives raw transport output or writes URLs to its diagnostic log.

use super::*;
use crate::glyph::{Glyph, glyph};
use crate::review::{Review, ReviewId};
use revgrove_git::{
    CancelToken, CloneOptions, CloneProgress, CloneStage, RemoteEdit, RemoteInfo, RemotePlan,
};
use ui::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Init,
    Clone,
    Remotes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit {
    Add,
    Fetch,
    Push,
    Rename,
    Remove,
}

impl Edit {
    fn title(self) -> &'static str {
        match self {
            Self::Add => "添加远程",
            Self::Fetch => "更改抓取地址",
            Self::Push => "更改推送地址",
            Self::Rename => "重命名远程",
            Self::Remove => "移除远程",
        }
    }
}

enum Job {
    Init(PathBuf, String, bool),
    Clone(PathBuf, String, CloneOptions),
    List(Repository),
    Preview(Repository, RemoteEdit),
    Apply(Repository, Arc<RemotePlan>),
}
enum Outcome {
    Open(PathBuf),
    Remotes(Vec<RemoteInfo>),
    Preview(RemotePlan),
    Applied(String),
}

impl Job {
    fn run(
        self,
        token: &CancelToken,
        send: async_channel::Sender<CloneProgress>,
    ) -> revgrove_git::Result<Outcome> {
        match self {
            Self::Init(path, branch, bare) => crate::runtime::git()
                .init_repository(&path, &branch, bare, token)
                .map(|r| Outcome::Open(r.root)),
            Self::Clone(path, source, options) => crate::runtime::git()
                .clone_repository_with_options(&source, &path, &options, token, |event| {
                    // A slow window must not block draining the Git stderr pipe.
                    let _ = send.try_send(event);
                })
                .map(|r| Outcome::Open(r.root)),
            Self::List(repo) => repo.remotes(token).map(Outcome::Remotes),
            Self::Preview(repo, edit) => repo.preview_remote(edit, token).map(Outcome::Preview),
            Self::Apply(repo, plan) => repo.apply_remote(&plan, token).map(Outcome::Applied),
        }
    }
}

struct Pending {
    token: CancelToken,
    cloning: bool,
    writing: bool,
}

pub(crate) struct ConnectDialog {
    page: Page,
    /// The tab and checkout that were explicitly selected when opening.
    repo: Option<(u64, Repository)>,
    name: Entity<TextInput>,
    url: Entity<TextInput>,
    destination: Entity<TextInput>,
    bare: bool,
    depth: Entity<TextInput>,
    single_branch: bool,
    no_tags: bool,
    remotes: Arc<Vec<RemoteInfo>>,
    selected: Option<usize>,
    edit: Option<Edit>,
    plan: Option<Review<RemotePlan>>,
    pending: Option<Arc<Pending>>,
    progress: Option<CloneProgress>,
    problem: String,
}

impl Drop for ConnectDialog {
    fn drop(&mut self) {
        if let Some(job) = self.pending.take() {
            job.token.cancel();
        }
    }
}

impl ConnectDialog {
    fn active_remote(&self) -> Option<&RemoteInfo> {
        self.remotes.get(self.selected?)
    }

    fn fields(&self) -> Vec<&Entity<TextInput>> {
        if self.pending.is_some() || self.plan.is_some() {
            return vec![];
        }
        match self.page {
            Page::Init => vec![&self.destination, &self.name],
            Page::Clone => vec![&self.url, &self.destination, &self.name, &self.depth],
            Page::Remotes => match self.edit {
                Some(Edit::Add) => vec![&self.name, &self.url],
                Some(Edit::Fetch | Edit::Push) => vec![&self.url],
                Some(Edit::Rename) => vec![&self.name],
                _ => vec![],
            },
        }
    }

    fn composing(&self, cx: &App) -> bool {
        self.fields().iter().any(|f| f.read(cx).is_composing())
    }

    fn form_job(&self, cx: &App) -> Result<Job, &'static str> {
        if self.page != Page::Remotes {
            let path = PathBuf::from(self.destination.read(cx).content.trim());
            if !path.is_absolute() {
                return Err("请填写目标目录的完整绝对路径");
            }
            return if self.page == Page::Init {
                let branch = self.name.read(cx).content.trim().to_owned();
                if branch.is_empty() {
                    return Err("请填写初始分支名");
                }
                Ok(Job::Init(path, branch, self.bare))
            } else {
                let url = self.url.read(cx).content.trim().to_owned();
                if url.is_empty() {
                    return Err("请填写源仓库地址或本地路径");
                }
                let branch = self.name.read(cx).content.trim();
                let options = CloneOptions {
                    bare: self.bare,
                    branch: (!branch.is_empty()).then(|| branch.to_owned()),
                    depth: clone_depth(&self.depth.read(cx).content)?,
                    single_branch: self.single_branch,
                    no_tags: self.no_tags,
                };
                Ok(Job::Clone(path, url, options))
            };
        }
        let repo = self.repo.as_ref().ok_or("请打开仓库")?.1.clone();
        let selected = || {
            self.active_remote()
                .map(|r| r.name.clone())
                .ok_or("请选择要修改的远程")
        };
        let name = || self.name.read(cx).content.trim().to_owned();
        let url = || self.url.read(cx).content.trim().to_owned();
        let edit = match self.edit.ok_or("请选择远程操作")? {
            Edit::Add => RemoteEdit::Add {
                name: name(),
                url: url(),
            },
            Edit::Fetch | Edit::Push => RemoteEdit::SetUrl {
                name: selected()?,
                url: url(),
                push: self.edit == Some(Edit::Push),
            },
            Edit::Rename => RemoteEdit::Rename {
                name: selected()?,
                new_name: name(),
            },
            Edit::Remove => RemoteEdit::Remove { name: selected()? },
        };
        Ok(Job::Preview(repo, edit))
    }
}

fn clone_depth(text: &str) -> Result<Option<u32>, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.bytes().all(|b| b.is_ascii_digit())
        && let Ok(depth @ 1..) = text.parse::<i32>()
    {
        return Ok(Some(depth as u32));
    }
    Err("浅克隆深度请填 1 到 2147483647 之间的整数，或留空获取完整历史")
}

fn progress_name(stage: CloneStage) -> &'static str {
    match stage {
        CloneStage::Preparing => "正在检查目标目录",
        CloneStage::Connecting => "正在连接仓库",
        CloneStage::Enumerating => "正在枚举对象",
        CloneStage::Counting => "正在统计对象",
        CloneStage::Compressing => "正在压缩对象",
        CloneStage::Receiving => "正在接收对象",
        CloneStage::Resolving => "正在解析增量",
        CloneStage::Checkout => "正在检出文件",
        CloneStage::Opening => "正在打开仓库",
        CloneStage::Complete => "克隆完成",
    }
}

impl Shell {
    pub(crate) fn open_connect(&mut self, page: Page, w: &mut Window, cx: &mut Context<Self>) {
        if (self.overview && page == Page::Remotes)
            || self.actions.busy
            || self.actions.page.is_some()
            || self.connect.is_some()
        {
            return;
        }
        if self.actions.readonly && page != Page::Remotes {
            return;
        }
        let repo = self
            .tabs
            .get(self.active)
            .and_then(|t| t.repo.clone().map(|r| (t.id, r)));
        if page == Page::Remotes && repo.is_none() {
            return;
        }
        let name = TextInput::create(
            match page {
                Page::Init => "初始分支名",
                Page::Clone => "留空使用默认分支",
                Page::Remotes => "远程名称",
            },
            cx,
        );
        if page == Page::Init {
            name.update(cx, |f, c| f.set_value("main", w, c));
        }
        let url = TextInput::create("HTTPS、SSH 地址或本地仓库路径", cx);
        let destination = TextInput::create("新的目录或已有空目录（绝对路径）", cx);
        let dialog = ConnectDialog {
            page,
            repo: repo.clone(),
            name,
            url,
            destination,
            bare: false,
            depth: TextInput::create("完整历史", cx),
            single_branch: false,
            no_tags: false,
            remotes: Arc::new(vec![]),
            selected: None,
            edit: None,
            plan: None,
            pending: None,
            progress: None,
            problem: String::new(),
        };
        self.menu = None;
        if let Some(first) = dialog.fields().first() {
            first.focus_handle(cx).focus(w, cx);
        } else {
            self.focus.focus(w, cx);
        }
        self.connect = Some(dialog);
        if page == Page::Remotes
            && let Some((_, repo)) = repo
        {
            self.start_connect_job(Job::List(repo), w, cx);
        }
        trace(self.startup, "connect-open");
        cx.notify();
    }

    fn start_connect_job(&mut self, job: Job, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.connect.as_mut() else {
            return;
        };
        let writing = matches!(job, Job::Init(..) | Job::Clone(..) | Job::Apply(..));
        if self.actions.busy || (writing && self.actions.readonly) || d.pending.is_some() {
            return;
        }
        let pending = Arc::new(Pending {
            token: CancelToken::new(),
            cloning: matches!(job, Job::Clone(..)),
            writing,
        });
        d.pending = Some(pending.clone());
        d.progress = None;
        d.problem.clear();
        self.actions.busy = writing;
        self.focus.focus(w, cx);
        let (tx, rx) = async_channel::bounded(12);
        let cancel = pending.token.clone();
        let group = revgrove_git::journal::Request::new(
            d.repo.as_ref().map_or(0, |(tab, _)| *tab),
            revgrove_git::journal::Task::Clone,
        );
        let task = cx
            .background_executor()
            .spawn(async move { group.run(|| job.run(&cancel, tx)) });
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this
                    .update_in(cx, |s, _, cx| {
                        if let Some(d) = s.connect.as_mut()
                            && d.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &pending))
                        {
                            d.progress = Some(event);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    pending.token.cancel();
                    return;
                }
            }
            let result = task.await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(d) = s
                    .connect
                    .as_mut()
                    .filter(|d| d.pending.as_ref().is_some_and(|p| Arc::ptr_eq(p, &pending)))
                else {
                    return;
                };
                d.pending = None;
                d.progress = None;
                if pending.writing {
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        match d.page {
                            Page::Init => "初始化仓库",
                            Page::Clone => "克隆仓库",
                            Page::Remotes => "修改远程配置",
                        },
                        activity::Outcome::from_result(&result),
                    );
                }
                match result {
                    Err(error) => {
                        d.problem = error.to_string();
                        // A failed apply requires a fresh preview.
                        d.plan = None;
                        trace(s.startup, "connect-failed");
                    }
                    Ok(Outcome::Open(path)) => {
                        let cloned = d.page == Page::Clone;
                        s.connect = None;
                        s.open(path);
                        s.notice = if cloned {
                            "克隆完成，已打开仓库"
                        } else {
                            "已创建并打开仓库"
                        }
                        .into();
                        trace(
                            s.startup,
                            if cloned {
                                "clone-complete"
                            } else {
                                "init-complete"
                            },
                        );
                        s.focus.focus(w, cx);
                    }
                    Ok(Outcome::Remotes(remotes)) => {
                        d.selected = (!remotes.is_empty()).then_some(0);
                        d.remotes = Arc::new(remotes);
                        trace(s.startup, "remote-listed");
                    }
                    Ok(Outcome::Preview(plan)) => {
                        d.plan = Some(Review::new(Arc::new(plan)));
                        trace(s.startup, "remote-preview");
                    }
                    Ok(Outcome::Applied(message)) => {
                        if let Some((id, _)) = &d.repo
                            && let Some(t) = s.tabs.iter_mut().find(|t| t.id == *id)
                        {
                            t.refresh(&s.jobs);
                        }
                        s.connect = None;
                        s.notice = message;
                        s.focus.focus(w, cx);
                        trace(s.startup, "remote-applied");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn submit_connect(&mut self, shown: Option<ReviewId>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.connect.as_mut() else {
            return;
        };
        if d.pending.is_some() || d.composing(cx) || self.actions.readonly {
            return;
        }
        if d.page == Page::Remotes {
            let Some((tab, repo)) = &d.repo else { return };
            if !self
                .tabs
                .get(self.active)
                .is_some_and(|active| active.id == *tab && active.repo.as_ref() == Some(repo))
            {
                d.problem = "活动仓库已变化，请关闭并重新打开远程管理".into();
                d.plan = None;
                cx.notify();
                return;
            }
            if let Some(review) = &d.plan {
                let Some(plan) = review.confirm(shown) else {
                    return;
                };
                let job = Job::Apply(repo.clone(), plan);
                self.start_connect_job(job, w, cx);
                return;
            }
        }
        if shown.is_some() {
            return;
        }
        match d.form_job(cx) {
            Ok(job) => self.start_connect_job(job, w, cx),
            Err(message) => {
                d.problem = message.into();
                trace(self.startup, "connect-invalid");
                cx.notify();
            }
        }
    }

    fn leave_connect(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.connect.as_mut() else {
            return;
        };
        if let Some(pending) = &d.pending {
            if pending.cloning {
                pending.token.cancel();
                cx.notify();
                return;
            }
            if pending.writing {
                return;
            }
            pending.token.cancel();
            d.pending = None;
        }
        if d.plan.take().is_some() && d.edit != Some(Edit::Remove) {
            if let Some(f) = d.fields().first() {
                f.focus_handle(cx).focus(w, cx);
            }
        } else if d.edit.take().is_some() {
            d.problem.clear();
            self.focus.focus(w, cx);
        } else {
            self.connect = None;
            self.focus.focus(w, cx);
        }
        cx.notify();
    }

    fn edit_remote(&mut self, mode: Edit, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.connect else { return };
        if self.actions.readonly
            || d.pending.is_some()
            || (mode != Edit::Add && d.active_remote().is_none())
        {
            return;
        }
        d.edit = Some(mode);
        d.plan = None;
        d.name.update(cx, |f, c| f.reset(w, c));
        d.url.update(cx, |f, c| f.reset(w, c));
        d.problem.clear();
        if let Some(first) = d.fields().first() {
            first.focus_handle(cx).focus(w, cx);
        }
        if mode == Edit::Remove {
            self.submit_connect(None, w, cx);
        }
        cx.notify();
    }

    pub(crate) fn connect_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = &self.connect else { return false };
        if d.composing(cx) {
            return true;
        }
        match ev.keystroke.key.as_str() {
            "escape" => self.leave_connect(w, cx),
            "tab" => {
                let fields = d.fields();
                if !fields.is_empty() {
                    let index = fields.iter().position(|f| f.focus_handle(cx).is_focused(w));
                    let next = if ev.keystroke.modifiers.shift {
                        index.map_or(fields.len() - 1, |i| (i + fields.len() - 1) % fields.len())
                    } else {
                        index.map_or(0, |i| (i + 1) % fields.len())
                    };
                    fields[next].focus_handle(cx).focus(w, cx);
                }
            }
            // Enter may request a non-mutating preview. A write always
            // requires an explicit click on the confirmation button.
            "enter" if d.edit.is_some() && d.plan.is_none() => self.submit_connect(None, w, cx),
            _ => {}
        }
        true
    }

    fn choose_connect_folder(&mut self, source: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.connect else { return };
        let input = if source {
            d.url.clone()
        } else {
            d.destination.clone()
        };
        let mut dialog = rfd::AsyncFileDialog::new();
        if !source && let Some(folder) = self.settings.library.active().clone_dir.as_ref() {
            dialog = dialog.set_directory(folder)
        }
        let picker = dialog
            .set_title(if source {
                "选择本地源仓库"
            } else {
                "选择目标空目录"
            })
            .pick_folder();
        cx.spawn_in(w, async move |this, cx| {
            if let Some(choice) = picker.await {
                let _ = this.update_in(cx, |s, w, cx| {
                    if s.connect.as_ref().is_some_and(|d| {
                        d.pending.is_none() && (d.url == input || d.destination == input)
                    }) {
                        input.update(cx, |field, c| {
                            field.set_value(choice.path().display().to_string(), w, c)
                        });
                        input.focus_handle(cx).focus(w, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn connect_view(&self, p: Colors, cx: &Context<Self>) -> AnyElement {
        let d = self.connect.as_ref().expect("active repository dialog");
        let (title, symbol) = match d.page {
            Page::Init => ("初始化本地仓库", Glyph::Repo),
            Page::Clone => ("克隆仓库", Glyph::Fetch),
            Page::Remotes => (d.edit.map_or("远程管理", Edit::title), Glyph::Remote),
        };
        let mut panel = col()
            .id("connect-panel")
            .w(px(602.))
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
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(glyph(symbol))
                    .child(title),
            );
        let secondary = |text: &str| {
            div()
                .text_size(px(12.))
                .text_color(rgb(p.dim))
                .child(text.to_owned())
        };
        if d.page == Page::Remotes
            && let Some((_, repo)) = &d.repo
        {
            panel = panel.child(secondary(&repo.root.display().to_string()));
        }
        let mut footer = row().gap_2().justify_end();
        let mut action = None;
        let mut back = Some("关闭");
        if let Some(pending) = &d.pending {
            let stage = if pending.token.is_cancelled() {
                "正在取消，请稍候"
            } else if let Some(progress) = d.progress {
                progress_name(progress.stage)
            } else if pending.writing {
                "正在写入，请稍候"
            } else {
                "正在核对本地配置"
            };
            let mut header = row().gap_2().child(glyph(Glyph::Clock)).child(stage);
            if let Some(percent) = d.progress.and_then(|p| p.percent) {
                header = header.child(div().flex_1()).child(format!("{percent}%"));
                panel = panel.child(header).child(
                    div().w_full().h(px(5.)).bg(rgb(p.line)).rounded_md().child(
                        div()
                            .w(relative(f32::from(percent) / 100.))
                            .h_full()
                            .bg(rgb(p.accent))
                            .rounded_md(),
                    ),
                );
            } else {
                panel = panel.child(header);
            }
            if pending.cloning {
                panel = panel.child(secondary(
                    "如需认证，请使用 Git 凭据助手。取消后请检查目标目录。",
                ));
                back = (!pending.token.is_cancelled()).then_some("取消克隆");
            } else if pending.writing {
                back = None;
            }
        } else if let Some(plan) = &d.plan {
            panel = panel.child(
                div()
                    .bg(rgb(p.bg))
                    .rounded_md()
                    .p_3()
                    .child(plan.summary().to_owned()),
            );
            let references = plan.tracking_refs().len();
            let branches = plan.tracking_branches().len();
            if references + branches > 0 {
                panel = panel.child(format!(
                    "涉及 {references} 个远程跟踪引用和 {branches} 项分支配置"
                ));
                let snapshot = plan.snapshot();
                panel = panel.child(
                    uniform_list(
                        "remote-impact",
                        references + branches,
                        move |range, _, _| {
                            range
                                .map(|i| {
                                    let (kind, value) = if i < references {
                                        ("跟踪引用", &snapshot.tracking_refs()[i])
                                    } else {
                                        ("本地分支", &snapshot.tracking_branches()[i - references])
                                    };
                                    row()
                                        .w_full()
                                        .h(px(24.))
                                        .gap_2()
                                        .child(badge(p, kind))
                                        .child(cut().flex_1().child(value.clone()))
                                })
                                .collect()
                        },
                    )
                    .h(px((references + branches).min(7) as f32 * 24.))
                    .w_full()
                    .flex_shrink_0(),
                );
            }
            if plan.affects_push_default() {
                panel = panel.child(secondary("此远程也是当前配置中的默认推送目标。"));
            }
            panel = panel.child(secondary(
                "仅更新当前仓库的本地配置和关联引用。确认时会重新检查影响范围。",
            ));
            action = Some(if d.edit == Some(Edit::Remove) {
                "确认移除"
            } else {
                "确认更新"
            });
            back = Some("返回");
        } else if d.page == Page::Remotes && d.edit.is_none() {
            if d.remotes.is_empty() {
                panel = panel.child(secondary(
                    "尚未配置远程。可添加一个已有仓库作为抓取或推送目标。",
                ));
            } else {
                let remotes = d.remotes.clone();
                let selected = d.selected;
                panel = panel.child(
                    uniform_list(
                        "connect-remotes",
                        remotes.len(),
                        cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|i| {
                                    let remote = &remotes[i];
                                    let address = remote
                                        .fetch_urls
                                        .first()
                                        .map_or("未设置地址", String::as_str);
                                    btn(("remote-row", i), p, selected == Some(i))
                                        .gap_2()
                                        .h(px(33.))
                                        .w_full()
                                        .child(glyph(Glyph::Remote))
                                        .child(remote.name.clone())
                                        .child(
                                            cut()
                                                .flex_1()
                                                .text_color(rgb(p.dim))
                                                .child(address.to_owned()),
                                        )
                                        .tooltip(tip(address.to_owned(), p))
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            if let Some(d) = &mut s.connect {
                                                d.selected = Some(i);
                                                cx.notify();
                                            }
                                        }))
                                })
                                .collect()
                        }),
                    )
                    .w_full()
                    .flex_shrink_0()
                    .h(px(d.remotes.len().min(5) as f32 * 33.)),
                );
            }
            if let Some(entry) = d.active_remote() {
                for (kind, urls) in [("抓取", &entry.fetch_urls), ("推送", &entry.push_urls)] {
                    let value = if urls.is_empty() {
                        "未设置".to_owned()
                    } else {
                        urls.join("\n")
                    };
                    panel = panel.child(
                        row()
                            .gap_2()
                            .child(badge(p, kind))
                            .child(div().flex_1().text_size(px(12.)).child(value)),
                    );
                }
            }
            if !self.actions.readonly {
                let mut edits = row().gap_1().flex_wrap();
                for (mode, id, sym) in [
                    (Edit::Add, "remote-add", Glyph::Add),
                    (Edit::Fetch, "remote-fetch-url", Glyph::Fetch),
                    (Edit::Push, "remote-push-url", Glyph::Push),
                    (Edit::Rename, "remote-rename", Glyph::Edit),
                    (Edit::Remove, "remote-remove", Glyph::Trash),
                ] {
                    if mode == Edit::Add || d.active_remote().is_some() {
                        edits = edits.child(
                            btn(id, p, false)
                                .child(glyph(sym))
                                .child(mode.title())
                                .when(mode == Edit::Remove, |v| v.text_color(rgb(p.red)))
                                .on_click(
                                    cx.listener(move |s, _, w, cx| s.edit_remote(mode, w, cx)),
                                ),
                        );
                    }
                }
                panel = panel.child(edits);
            } else {
                panel = panel.child(secondary("只读模式，远程配置不可修改。"));
            }
        } else {
            let label = |txt: &'static str| div().w(px(104.)).flex_shrink_0().child(txt);
            let field = |id: &'static str, input: &Entity<TextInput>| {
                crate::probe::instrument(div().id(id), &id.into())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .child(input_field(input, p))
            };
            let browse = |id: &'static str, source| {
                btn(id, p, false)
                    .child(glyph(Glyph::Folder))
                    .tooltip(tip(
                        if source {
                            "选择本地源仓库"
                        } else {
                            "选择目标空目录"
                        },
                        p,
                    ))
                    .on_click(
                        cx.listener(move |s, _, w, cx| s.choose_connect_folder(source, w, cx)),
                    )
            };
            if let Some(edit) = d.edit {
                back = Some("返回");
                action = Some("预览修改");
                if edit != Edit::Add
                    && let Some(current) = d.active_remote()
                {
                    panel = panel.child(
                        row()
                            .child(label("当前远程"))
                            .child(badge(p, current.name.clone())),
                    );
                }
                if matches!(edit, Edit::Add | Edit::Rename) {
                    panel = panel.child(
                        row()
                            .child(label(if edit == Edit::Add {
                                "名称"
                            } else {
                                "新名称"
                            }))
                            .child(field("connect-name", &d.name)),
                    );
                }
            } else {
                action = Some(if d.page == Page::Clone {
                    "克隆并打开"
                } else {
                    "创建并打开"
                });
            }
            if d.page == Page::Clone || matches!(d.edit, Some(Edit::Add | Edit::Fetch | Edit::Push))
            {
                panel = panel
                    .child(
                        row()
                            .gap_1()
                            .child(label(if d.page == Page::Clone {
                                "源仓库"
                            } else {
                                "远程地址"
                            }))
                            .child(field("connect-url", &d.url))
                            .child(browse("connect-pick-source", true)),
                    )
                    .child(secondary(
                        "请使用 Git 凭据助手登录，地址中不要包含密码、令牌或查询参数。",
                    ));
            }
            if d.page != Page::Remotes {
                panel = panel.child(
                    row()
                        .gap_1()
                        .child(label("目标目录"))
                        .child(field("connect-destination", &d.destination))
                        .when(
                            d.page == Page::Clone
                                && self.settings.library.active().clone_dir.is_some(),
                            |d| {
                                d.child(
                                    btn("connect-suggest", p, false)
                                        .child("建议路径")
                                        .tooltip(tip(
                                            "根据源地址在当前工作空间的默认目录下生成目标路径",
                                            p,
                                        ))
                                        .on_click(cx.listener(|s, _, w, cx| {
                                            if let (Some(form), Some(base)) = (
                                                &mut s.connect,
                                                &s.settings.library.active().clone_dir,
                                            ) && form.pending.is_none()
                                            {
                                                if let Some(path) =
                                                    crate::catalog::profile::clone_suggestion(
                                                        base,
                                                        &form.url.read(cx).content,
                                                        form.bare,
                                                    )
                                                {
                                                    form.destination.update(cx, |e, cx| {
                                                        e.set_value(
                                                            path.display().to_string(),
                                                            w,
                                                            cx,
                                                        )
                                                    });
                                                    form.problem.clear();
                                                    form.destination.focus_handle(cx).focus(w, cx);
                                                    trace(s.startup, "clone-suggested");
                                                } else {
                                                    form.problem =
                                                        "请先填写能确定仓库名称的源地址".into()
                                                }
                                                cx.notify()
                                            }
                                        })),
                                )
                            },
                        )
                        .child(browse("connect-pick-directory", false)),
                );
                if d.page == Page::Init {
                    panel = panel.child(
                        row()
                            .child(label("初始分支"))
                            .child(field("connect-name", &d.name)),
                    );
                } else if d.page == Page::Clone {
                    panel = panel
                        .child(
                            row()
                                .gap_1()
                                .child(label("远端分支"))
                                .child(field("clone-branch", &d.name))
                                .child(div().ml_2().child("浅克隆深度"))
                                .child(
                                    div()
                                        .flex()
                                        .w(px(110.))
                                        .child(field("clone-depth", &d.depth)),
                                ),
                        )
                        .child(
                            row()
                                .gap_1()
                                .child(label("抓取范围"))
                                .child(
                                    btn("clone-single", p, d.single_branch)
                                        .when(d.single_branch, |b| b.child(glyph(Glyph::Check)))
                                        .child("仅此分支")
                                        .tooltip(tip(
                                            "只获取指定分支。分支名留空时仅获取远端默认分支",
                                            p,
                                        ))
                                        .on_click(cx.listener(|s, _, _, cx| {
                                            if let Some(d) = &mut s.connect {
                                                d.single_branch = !d.single_branch;
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    btn("clone-no-tags", p, d.no_tags)
                                        .when(d.no_tags, |b| b.child(glyph(Glyph::Check)))
                                        .child("不抓标签")
                                        .tooltip(tip("跳过标签，后续默认抓取也会沿用此设置", p))
                                        .on_click(cx.listener(|s, _, _, cx| {
                                            if let Some(d) = &mut s.connect {
                                                d.no_tags = !d.no_tags;
                                                cx.notify();
                                            }
                                        })),
                                ),
                        )
                        .child(secondary(match (d.single_branch, d.no_tags) {
                            (false, false) => {
                                "获取所有分支和默认标签。填写深度可限制每个分支的历史。"
                            }
                            (true, false) => {
                                "只获取所选分支及其默认标签，分支名留空时使用远端默认分支。"
                            }
                            (false, true) => "获取所有分支。此次克隆和后续默认抓取都将跳过标签。",
                            (true, true) => "仅获取所选分支。此次克隆和后续默认抓取都将跳过标签。",
                        }));
                }
                panel=panel.child(row().gap_2().child(label("仓库类型"))
                    .children([(false,"普通仓库"),(true,"裸仓库")].into_iter().map(|(bare,title)|{
                        btn(title,p,d.bare==bare).child(title).on_click(cx.listener(move |s,_,_,cx|{
                            if let Some(d)=&mut s.connect {d.bare=bare;cx.notify();}
                        }))
                    })))
                    .child(secondary("仅允许已有的空目录或在现有父目录中新建一个目录，不能嵌套在其他 Git 仓库中。"));
                if d.page == Page::Clone {
                    panel = panel.child(secondary(if d.bare {
                        "裸仓库只保存 Git 数据，分支直接写入本地引用，不会检出工作区文件。"
                    } else {
                        "仅克隆所选仓库。子模块不递归拉取，Git LFS 保留指针文件。"
                    }));
                }
            }
        }
        if !d.problem.is_empty() {
            panel = panel.child(
                div()
                    .rounded_md()
                    .p_2()
                    .bg(rgb(p.del))
                    .text_color(rgb(p.red))
                    .child(d.problem.clone()),
            );
        }
        if let Some(title) = back {
            footer = footer.child(
                btn("connect-cancel", p, false)
                    .child(title)
                    .on_click(cx.listener(|s, _, w, cx| s.leave_connect(w, cx))),
            );
        }
        if let Some(title) = action {
            let shown = d.plan.as_ref().map(Review::id);
            let owner = d.destination.clone();
            let edit = d.edit;
            footer = footer.child(
                primary("connect-submit", p)
                    .id(ReviewId::button("connect-submit", shown))
                    .when(d.plan.is_some() && d.edit == Some(Edit::Remove), |b| {
                        b.bg(rgb(0xa72f40)).hover(|b| b.bg(rgb(0x92283b)))
                    })
                    .child(title)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.connect
                            .as_ref()
                            .is_some_and(|d| d.destination == owner && d.edit == edit)
                        {
                            s.submit_connect(shown, w, cx)
                        }
                    })),
            );
        }
        overlay(panel.child(footer))
    }
}

#[cfg(test)]
mod tests {
    use super::clone_depth;

    #[test]
    fn clone_depth_is_optional_and_accepts_only_positive_decimal_git_limits() {
        for blank in ["", "  "] {
            assert_eq!(clone_depth(blank), Ok(None));
        }
        assert_eq!(clone_depth(" 02 "), Ok(Some(2)));
        assert_eq!(clone_depth("2147483647"), Ok(Some(i32::MAX as u32)));
        for invalid in [
            "0",
            "000",
            "-1",
            "+2",
            "1 2",
            "1.0",
            "2e3",
            "１２",
            "2147483648",
            "--depth=2",
        ] {
            assert!(clone_depth(invalid).is_err(), "{invalid}");
        }
    }
}
