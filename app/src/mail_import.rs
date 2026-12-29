//! A separate review for commit mail. Enter can start the private rehearsal
//! but cannot approve a write. Every retry clears the previous challenge.
use super::*;
use revgrove_operations::interactive::MailPlan;

pub(super) struct Draft {
    pub(super) review: Option<Arc<Review>>,
    approval: Entity<TextInput>,
    scroll: UniformListScrollHandle,
}

pub(super) struct Review {
    plan: Arc<MailPlan>,
    lines: Vec<(Kind, String)>,
}

#[derive(Clone, Copy)]
enum Kind {
    Commit,
    Author,
    Message,
    File,
}

impl Review {
    pub(super) fn new(plan: MailPlan) -> Self {
        let mut lines = Vec::new();
        // Build a bounded virtual document off the UI thread. Every byte of
        // the message remains in the frozen commit, irrespective of wrapping.
        let mut add = |kind, text: &str| {
            for line in text.split_terminator('\n') {
                let mut start = 0;
                let mut width = 0;
                for (i, c) in line.char_indices() {
                    let n = if c == '\t' {
                        4
                    } else if c.is_ascii() {
                        1
                    } else {
                        2
                    };
                    if width + n > 66 {
                        lines.push((kind, line[start..i].replace('\t', "    ")));
                        start = i;
                        width = 0;
                    }
                    width += n;
                }
                lines.push((kind, line[start..].replace('\t', "    ")));
            }
        };
        for (i, commit) in plan.commits().iter().enumerate() {
            add(
                Kind::Commit,
                &format!("{} / {}   {}", i + 1, plan.commits().len(), commit.id),
            );
            add(
                Kind::Author,
                &format!(
                    "作者  {} <{}>   {}",
                    commit.author, commit.email, commit.author_date
                ),
            );
            add(Kind::Message, &commit.message);
            for path in &commit.files {
                add(Kind::File, &format!("文件  {}", path.display()));
            }
        }
        Self {
            plan: Arc::new(plan),
            lines,
        }
    }
}

impl Draft {
    pub(super) fn clear(&mut self, w: &mut Window, cx: &mut Context<Shell>) {
        self.review = None;
        self.scroll = UniformListScrollHandle::new();
        self.approval.update(cx, |input, c| input.reset(w, c));
    }
    pub(super) fn install(
        &mut self,
        review: Arc<Review>,
        start: Instant,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        self.clear(w, cx);
        trace(
            start,
            &format!(
                "am-ready commits={} files={} tip={}",
                review.plan.commits().len(),
                review.plan.affected().len(),
                &review.plan.target()[..10]
            ),
        );
        self.review = Some(review);
        self.approval.focus_handle(cx).focus(w, cx);
    }
    fn approved(&self, cx: &App) -> bool {
        let input = self.approval.read(cx);
        !input.is_composing()
            && self
                .review
                .as_ref()
                .is_some_and(|r| r.plan.confirmation() == input.content.as_ref())
    }

    pub(super) fn view(&self, d: &PatchDialog, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let mut panel = col()
            .max_w(relative(0.94))
            .w(px(800.))
            .max_h(relative(0.9))
            .p_4()
            .gap_2()
            .rounded_lg()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::File))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(17.))
                            .child("导入邮件补丁"),
                    )
                    .child(badge(
                        p,
                        d.repo
                            .branch
                            .clone()
                            .unwrap_or_else(|| "未检出本地分支".into()),
                    )),
            )
            .child(
                cut()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(d.repo.root.display().to_string()),
            );
        let mut buttons = row().justify_end().gap_2().flex_shrink_0();
        let writing = d.pending.as_ref().is_some_and(|p| p.writing);
        if d.pending.is_some() {
            panel = panel.child(row().gap_2().child(glyph(Glyph::Clock)).child(if writing {
                "正在复核快照、创建恢复分支并导入…"
            } else {
                "正在隔离预演 git am 并逐封核对提交…"
            }));
        } else if !d.message.is_empty() {
            panel = panel.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(rgb(p.add))
                    .child(d.message.clone()),
            );
        } else if let Some(review) = self.review.clone() {
            let plan = &review.plan;
            panel = panel
                .h(relative(0.83))
                .child(
                    row()
                        .gap_2()
                        .child(badge(p, format!("已核对 {} 封", plan.commits().len())))
                        .child(format!(
                            "{} → {}  ·  {} 个文件  ·  {} B",
                            short(plan.original_head()),
                            short(plan.target()),
                            plan.affected().len(),
                            plan.byte_len()
                        )),
                )
                .child(
                    cut()
                        .child(plan.source().display().to_string())
                        .text_color(rgb(p.dim)),
                )
                .child(div().child(format!(
                    "提交者  {} <{}>",
                    plan.committer().name(),
                    plan.committer().email()
                )))
                .child(div().child(format!("原版本将保留在  {}", plan.recovery_branch())));
            let shown = review.clone();
            let list = uniform_list("am-results", shown.lines.len(), move |range, _, _| {
                range
                    .map(|index| {
                        let (kind, text) = &shown.lines[index];
                        let (bg, fg) = match kind {
                            Kind::Commit => (p.sel, p.accent),
                            Kind::Author => (p.top, p.text),
                            Kind::File => (p.bg, p.green),
                            Kind::Message => (p.bg, p.text),
                        };
                        let key: ElementId = ("am-line", index).into();
                        crate::probe::instrument(row().id(key.clone()), &key)
                            .h(px(24.))
                            .px_2()
                            .bg(rgb(bg))
                            .text_size(px(12.))
                            .text_color(rgb(fg))
                            .child(cut().flex_1().child(text.clone()))
                            .tooltip(tip(text.clone(), p))
                    })
                    .collect()
            });
            panel = panel
                .child(scroll_list("am-rail", list, &self.scroll, p, cx))
                .child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(
                    "作者来自邮件，未经签名认证。将更新当前分支、索引和工作文件，不会推送。",
                ))
                .child(
                    row()
                        .gap_2()
                        .child("请输入")
                        .child(badge(p, plan.confirmation().to_owned()))
                        .child(
                            crate::probe::instrument(
                                div().id("am-approval"),
                                &"am-approval".into(),
                            )
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .child(input_field(&self.approval, p)),
                        ),
                );
            buttons = buttons.child(
                btn("am-back", p, false)
                    .child("返回修改")
                    .on_click(cx.listener(|s, _, w, cx| s.back_from_import(w, cx))),
            );
            if self.approved(cx) {
                buttons = buttons.child(
                    primary("am-confirm", p)
                        .child("确认导入")
                        .on_click(d.submit_click(false, cx)),
                );
            } else {
                buttons = buttons.child(div().text_color(rgb(p.dim)).child("确认文本待核对"));
            }
        } else {
            panel=panel.child(div().child("选择标准 git format-patch 邮件。先在隔离工作树预演，不改动当前仓库。"))
                .child(row().gap_2()
                    .child(crate::probe::instrument(div().id("am-path"),&"am-path".into()).flex().flex_1().min_w_0().child(input_field(&d.path,p)))
                    .child(btn("am-browse",p,false).child(glyph(Glyph::Folder)).child("选择文件")
                        .on_click(cx.listener(|s,_,w,cx|s.patch_pick(w,cx)))))
                .child(div().text_color(rgb(p.dim)).text_size(px(12.)).child("仅支持干净本地分支及 UTF-8 文本邮件。最多 12 封、每封 2 MiB、总计 8 MiB。不处理附件和冲突。"));
            if !d.problem.is_empty() {
                panel = panel.child(
                    div()
                        .p_2()
                        .rounded_md()
                        .text_color(rgb(p.red))
                        .bg(rgb(p.del))
                        .child(d.problem.clone()),
                );
            }
            buttons = buttons
                .child(
                    btn("am-tools", p, false)
                        .child("返回补丁工具")
                        .on_click(cx.listener(|s, _, w, cx| s.back_from_import(w, cx))),
                )
                .child(
                    primary("am-preview", p)
                        .child("隔离预演")
                        .on_click(d.submit_click(false, cx)),
                );
        }
        if !writing {
            buttons = buttons.child(
                btn("am-close", p, false)
                    .child(if d.message.is_empty() {
                        "取消"
                    } else {
                        "关闭"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.close_patch(w, cx))),
            );
        }
        overlay(panel.child(buttons))
    }
}

impl Shell {
    pub(super) fn open_mail_import(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        if self.actions.readonly
            || self.actions.busy
            || d.repo.bare
            || d.pending.is_some()
            || d.mail.is_some()
            || d.pair.is_some()
            || d.import.is_some()
        {
            return;
        }
        let approval = TextInput::create("按提示填写确认文本", cx);
        cx.observe(&approval, |s, field, cx| {
            if s.patch_dialog
                .as_ref()
                .and_then(|d| d.import.as_ref())
                .is_some_and(|m| m.approval == field)
            {
                cx.notify();
            }
        })
        .detach();
        d.checked = None;
        d.exported = None;
        d.problem.clear();
        d.message.clear();
        d.path.update(cx, |f, c| f.reset(w, c));
        d.path.focus_handle(cx).focus(w, cx);
        d.import = Some(Draft {
            review: None,
            approval,
            scroll: UniformListScrollHandle::new(),
        });
        trace(self.startup, "am-open");
        cx.notify();
    }

    pub(super) fn submit_import(&mut self, confirm: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_ref() else {
            return;
        };
        let Some(state) = d.import.as_ref() else {
            return;
        };
        if self.actions.readonly
            || self.actions.busy
            || d.repo.bare
            || d.pending.is_some()
            || !d.message.is_empty()
            || d.path.read(cx).is_composing()
            || state.approval.read(cx).is_composing()
            || self.tabs.get(self.active).is_none_or(|t| t.id != d.tab)
        {
            return;
        }
        let path = PathBuf::from(d.path.read(cx).content.as_ref());
        let task = match (confirm, &state.review) {
            (false, None) => Task::MailCheck(path),
            (true, Some(review)) if state.approved(cx) && path == review.plan.source() => {
                Task::MailApply(
                    review.plan.clone(),
                    state.approval.read(cx).content.to_string(),
                )
            }
            _ => return,
        };
        self.patch_task(task, w, cx);
    }

    fn back_from_import(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        if d.pending.is_some() {
            return;
        }
        let Some(state) = d.import.as_mut() else {
            return;
        };
        d.problem.clear();
        if state.review.is_some() {
            state.clear(w, cx);
            d.path.update(cx, |f, c| f.select_all(w, c));
            d.path.focus_handle(cx).focus(w, cx);
            trace(self.startup, "am-back");
        } else {
            d.import = None;
            d.path.update(cx, |f, c| f.reset(w, c));
            self.focus.focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn import_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.patch_dialog.as_ref() else {
            return;
        };
        let Some(state) = &d.import else { return };
        if event.is_held
            || event.prefer_character_input
            || event.keystroke.modifiers.alt
            || state.approval.read(cx).is_composing()
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if d.pending.is_none() && state.review.is_some() => {
                self.back_from_import(w, cx)
            }
            "escape" => self.close_patch(w, cx),
            "enter" if state.review.is_none() => self.patch_enter(w, cx),
            _ => {}
        }
    }
}
