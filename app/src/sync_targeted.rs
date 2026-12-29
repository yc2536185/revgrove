//! Existing sync modal, with an explicit read-only remote inspection step
//! for a single target. A keyboard Enter cannot start either network step.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Tracking,
    Local,
    Branch,
    Commit,
    Tag,
}

pub(super) struct Form {
    mode: Mode,
    pub(super) remote: Option<String>,
    tracking: Option<String>,
    source: Entity<TextInput>,
    destination: Entity<TextInput>,
}

// Both remotes and branch names may contain slashes. Splitting at the
// first slash silently selects the wrong source when two prefixes overlap.
fn tracking_pair(name: &str, options: &SyncOptions) -> Option<(String, String)> {
    if !options.tracking.iter().any(|v| v == name) {
        return None;
    }
    let mut matches = options.remotes.iter().filter_map(|remote| {
        let branch = name.strip_prefix(remote)?.strip_prefix('/')?;
        (!branch.is_empty() && branch != "HEAD").then(|| (remote.clone(), branch.to_owned()))
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}
impl SyncDialog {
    pub(super) fn title(&self) -> &'static str {
        match self.directed.as_ref().map(|f| f.mode) {
            Some(Mode::Tracking) => "抓取到指定跟踪分支",
            Some(Mode::Local) => "抓取并快进未检出分支",
            Some(Mode::Branch) => "首次发布本地分支",
            Some(Mode::Commit) => "将历史提交发布为新分支",
            Some(Mode::Tag) => "发布单个本地标签",
            None => self.page.heading().0,
        }
    }
}

impl Form {
    fn new(
        mode: Mode,
        source: String,
        destination: String,
        remote: Option<String>,
        cx: &mut App,
    ) -> Self {
        Self {
            mode,
            remote,
            tracking: None,
            source: TextInput::prefilled("短名称，不含 refs/ 前缀", &source, 1, cx),
            destination: TextInput::prefilled("分支短名称", &destination, 1, cx),
        }
    }

    pub(super) fn bind_tracking(
        &mut self,
        options: &SyncOptions,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> bool {
        let Some(name) = self.tracking.take() else {
            return true;
        };
        if let Some((remote, branch)) = tracking_pair(&name, options) {
            self.remote = Some(remote);
            self.source.update(cx, |e, cx| e.set_value(branch, w, cx));
            true
        } else {
            self.source.update(cx, |e, cx| e.reset(w, cx));
            self.remote = Some(String::new());
            false
        }
    }
    pub(super) fn composing(&self, cx: &App) -> bool {
        self.source.read(cx).is_composing() || self.destination.read(cx).is_composing()
    }

    pub(super) fn cycle(&self, w: &mut Window, cx: &mut Context<Shell>) {
        let use_target = self.mode == Mode::Commit
            || (matches!(self.mode, Mode::Branch | Mode::Local)
                && self.source.focus_handle(cx).is_focused(w));
        let field = if use_target {
            &self.destination
        } else {
            &self.source
        };
        field.focus_handle(cx).focus(w, cx);
    }

    pub(super) fn action(
        &self,
        remote: Option<&str>,
        cx: &App,
    ) -> Result<TargetedAction, &'static str> {
        let remote = remote.ok_or("请选择远程")?.to_owned();
        let source = self.source.read(cx).content.to_string();
        let destination = self.destination.read(cx).content.to_string();
        if source.is_empty() {
            return Err("请指定要抓取或发布的来源");
        }
        if matches!(self.mode, Mode::Branch | Mode::Local | Mode::Commit) && destination.is_empty()
        {
            return Err("请指定目标分支");
        }
        Ok(match self.mode {
            Mode::Tag => TargetedAction::PublishTag {
                remote,
                tag: source,
            },
            Mode::Branch => TargetedAction::PublishBranch {
                remote,
                branch: source,
                destination,
            },
            Mode::Commit => TargetedAction::PublishCommit {
                remote,
                commit: source,
                destination,
            },
            Mode::Tracking | Mode::Local => TargetedAction::Fetch {
                remote,
                branch: source,
                local: (self.mode == Mode::Local).then_some(destination),
            },
        })
    }

    pub(super) fn view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let field = |id: &'static str, label: &'static str, entry: &Entity<TextInput>| {
            row()
                .w_full()
                .gap_2()
                .child(div().w(px(128.)).child(label))
                .child(
                    crate::probe::instrument(div().id(id), &id.into())
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .child(input_field(entry, p)),
                )
        };
        let mut fields = col().gap_2();
        if self.mode == Mode::Commit {
            fields = fields.child(
                cut()
                    .font_family("Consolas")
                    .child(self.source.read(cx).content.clone()),
            );
        } else {
            let label = match self.mode {
                Mode::Branch => "本地分支",
                Mode::Tag => "本地标签",
                _ => "远端分支",
            };
            fields = fields.child(field("sync-source", label, &self.source));
        }
        if matches!(self.mode, Mode::Commit | Mode::Branch | Mode::Local) {
            let label = if self.mode == Mode::Local {
                "未检出的本地分支"
            } else {
                "新远端分支"
            };
            fields = fields.child(field("sync-destination", label, &self.destination));
        }
        let help = match self.mode {
            Mode::Tracking => "只更新这个远程的对应跟踪分支。已有跟踪记录只允许快进。",
            Mode::Local => "只快进未检出的已有本地分支，保留原提交。不改跟踪分支和工作区。",
            Mode::Tag => "只创建同名的远端标签。保留原始标签对象，同名分支不受影响。",
            _ => "只允许创建新的远端分支。即使现有目标可以快进也会停止，不修改本地上游。",
        };
        fields
            .child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(help))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(p.accent))
                    .child("“核对远端”会连接所选远程读取引用，确认后才抓取或发布。"),
            )
    }
}

impl Shell {
    fn begin_targeted(
        &mut self,
        page: Page,
        mut form: Form,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.busy || self.actions.readonly {
            return;
        }
        let opening = self.sync.is_none();
        if opening {
            self.open_sync(page, w, cx);
        }
        if let Some(d) = self.sync.as_mut().filter(|d| {
            d.page == page
                && d.plan.is_none()
                && d.checked.is_none()
                && (opening || d.run.is_none())
        }) {
            // Switching modes after picking a remote must retain that name
            // across a rejection/reload, even when the upstream differs.
            if form.remote.is_none() {
                form.remote = d.remote().map(str::to_owned);
            }
            d.directed = Some(form);
            d.problem.clear();
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    pub(crate) fn publish_commit(&mut self, oid: String, w: &mut Window, cx: &mut Context<Self>) {
        let form = Form::new(Mode::Commit, oid, String::new(), None, cx);
        self.begin_targeted(Page::Push, form, w, cx);
    }
    pub(crate) fn publish_branch(&mut self, name: String, w: &mut Window, cx: &mut Context<Self>) {
        let form = Form::new(Mode::Branch, name, String::new(), None, cx);
        self.begin_targeted(Page::Push, form, w, cx);
    }
    pub(crate) fn publish_tag(&mut self, name: String, w: &mut Window, cx: &mut Context<Self>) {
        let form = Form::new(Mode::Tag, name, String::new(), None, cx);
        self.begin_targeted(Page::Push, form, w, cx);
    }
    pub(crate) fn fetch_tracking(&mut self, name: String, w: &mut Window, cx: &mut Context<Self>) {
        let mut form = Form::new(Mode::Tracking, String::new(), String::new(), None, cx);
        form.tracking = Some(name);
        self.begin_targeted(Page::Fetch, form, w, cx);
    }
    pub(crate) fn fetch_into(
        &mut self,
        remote: String,
        branch: String,
        local: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = if local.is_some() {
            Mode::Local
        } else {
            Mode::Tracking
        };
        let form = Form::new(mode, branch, local.unwrap_or_default(), Some(remote), cx);
        self.begin_targeted(Page::Fetch, form, w, cx);
    }

    pub(super) fn target_modes(&self, d: &SyncDialog, p: Colors, cx: &Context<Shell>) -> Div {
        let active = d.directed.as_ref().map(|f| f.mode);
        let ordinary = if d.page == Page::Fetch {
            "全部分支"
        } else {
            "当前分支"
        };
        let modes = row().gap_1().flex_wrap().child(
            btn("sync-ordinary", p, active.is_none())
                .child(ordinary)
                .on_click(cx.listener(|s, _, _, cx| {
                    if let Some(d) = &mut s.sync {
                        d.directed = None;
                        d.problem.clear();
                        cx.notify();
                    }
                })),
        );
        if d.page == Page::Fetch {
            let mut modes = modes;
            for (id, mode, label) in [
                ("sync-one", Mode::Tracking, "单个跟踪分支"),
                ("sync-into", Mode::Local, "快进其他本地分支"),
            ] {
                modes = modes.child(btn(id, p, active == Some(mode)).child(label).on_click(
                    cx.listener(move |s, _, w, cx| {
                        if let Some(remote) = s
                            .sync
                            .as_ref()
                            .and_then(SyncDialog::remote)
                            .map(str::to_owned)
                        {
                            s.fetch_into(
                                remote,
                                String::new(),
                                (mode == Mode::Local).then(String::new),
                                w,
                                cx,
                            );
                        }
                    }),
                ));
            }
            return modes;
        }
        let commit = self
            .tabs
            .get(self.active)
            .and_then(|t| t.selected.and_then(|i| t.history.commits.get(i)))
            .map(|c| c.id.clone());
        modes
            .child(
                btn("sync-publish-branch", p, active == Some(Mode::Branch))
                    .child("首次发布分支")
                    .on_click(cx.listener(|s, _, w, cx| s.publish_branch(String::new(), w, cx))),
            )
            .when_some(commit, |d, id| {
                d.child(
                    btn("sync-publish-commit", p, active == Some(Mode::Commit))
                        .child("所选提交")
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.publish_commit(id.clone(), w, cx)),
                        ),
                )
            })
            .child(
                btn("sync-publish-tag", p, active == Some(Mode::Tag))
                    .child("单个标签")
                    .on_click(cx.listener(|s, _, w, cx| s.publish_tag(String::new(), w, cx))),
            )
    }
}

#[cfg(test)]
mod tracking_tests {
    use super::{SyncOptions, tracking_pair};
    #[test]
    fn never_guess_where_a_remote_name_ends() {
        let mut options = SyncOptions {
            remotes: vec!["team/tools".into()],
            tracking: vec!["team/tools/a/fix".into(), "team/tools/HEAD".into()],
            upstream: None,
        };
        assert_eq!(
            tracking_pair("team/tools/a/fix", &options),
            Some(("team/tools".into(), "a/fix".into()))
        );
        assert!(tracking_pair("team/tools/gone", &options).is_none());
        assert!(tracking_pair("team/tools/HEAD", &options).is_none());
        options.remotes.push("team".into());
        assert!(tracking_pair("team/tools/a/fix", &options).is_none());
        options.remotes.remove(0);
        assert_eq!(
            tracking_pair("team/tools/a/fix", &options),
            Some(("team".into(), "tools/a/fix".into()))
        );
    }
}
