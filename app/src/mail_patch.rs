//! Commit mail export has its own review flow. It shares the patch dialog's
//! cancellation, modal routing, activity log and close-during-write guard.
use super::*;
use revgrove_git::{Commit, MAIL_COMMIT_LIMIT, MailPatchPlan};

pub(super) struct Draft {
    commits: Arc<[Arc<Commit>]>,
    pub(super) plan: Option<Arc<MailPatchPlan>>,
    pub(super) saved: Option<PathBuf>,
    scroll: UniformListScrollHandle,
}

fn filename(subject: &str, id: &str) -> String {
    let stem: String = subject
        .chars()
        .filter_map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_') {
                Some(c)
            } else if c.is_whitespace() {
                Some('-')
            } else {
                None
            }
        })
        .take(48)
        .collect();
    let stem = stem.trim_matches('-');
    let stem = if stem.is_empty() { "commit" } else { stem };
    format!("0001-{stem}-{}.patch", short(id))
}

impl Draft {
    pub(super) fn suggested_name(&self) -> String {
        if self.commits.len() == 1 {
            let commit = &self.commits[0];
            filename(&commit.subject, &commit.id)
        } else {
            format!("commits-{}.mbox", self.commits.len())
        }
    }

    pub(super) fn view(&self, d: &PatchDialog, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let count = self.commits.len();
        let review = self.plan.is_some();
        let busy = d.pending.is_some();
        let writing = d.pending.as_ref().is_some_and(|pending| pending.writing);
        let mut panel = col()
            .w(px(760.))
            .max_w(relative(0.94))
            .h(relative(0.78))
            .max_h(px(570.))
            .p_4()
            .gap_2()
            .rounded_lg()
            .shadow_lg()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::File))
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("导出邮件补丁"),
                    )
                    .child(badge(p, format!("{count} 个提交")))
                    .child(div().flex_1())
                    .child(cut().text_color(rgb(p.dim)).child("git format-patch")),
            );
        if let Some(path) = &self.saved {
            panel = panel
                .child(badge(p, "已保存"))
                .child(div().child(path.display().to_string()));
        } else if let Some(plan) = &self.plan {
            let n = plan.commits().iter().map(|c| c.files.len()).sum::<usize>();
            panel = panel
                .child(div().child(plan.destination().display().to_string()))
                .child(cut().text_color(rgb(p.dim)).child(format!(
                    "{n} 项文件变更 · {} 字节 · 已按父提交顺序排列",
                    plan.bytes().len()
                )));
        } else {
            panel=panel.child(cut().text_color(rgb(p.dim)).child("选择仓库外的新文件。仅导出已提交的内容，多个连续提交按先后顺序合并为一份邮件系列。"));
            if !busy {
                panel = panel.child(
                    row()
                        .gap_2()
                        .child(
                            crate::probe::instrument(div().id("mail-path"), &"mail-path".into())
                                .flex()
                                .min_w_0()
                                .flex_1()
                                .child(input_field(&d.path, p)),
                        )
                        .child(
                            btn("mail-browse", p, false)
                                .child(glyph(Glyph::Folder))
                                .child("选择路径")
                                .on_click(cx.listener(|s, _, w, cx| s.patch_pick(w, cx))),
                        ),
                );
            }
        }
        let plan = self.plan.clone();
        let commits = self.commits.clone();
        let mut length = 0;
        // A sparse offset for each message avoids allocating a view model
        // per path on every redraw. Only the visible file rows are shaped.
        let starts = (0..count)
            .map(|i| {
                let at = length;
                length += 1 + plan.as_ref().map_or(0, |p| p.commits()[i].files.len());
                at
            })
            .collect::<Vec<_>>();
        let rows = uniform_list("mail-list", length, move |range, _, _| {
            range
                .map(|row_index| {
                    let i = starts.partition_point(|&start| start <= row_index) - 1;
                    let part = row_index - starts[i];
                    if part == 0 {
                        let (id, author, subject) = if let Some(plan) = &plan {
                            let c = &plan.commits()[i];
                            (&c.id, format!("{} <{}>", c.author, c.email), &c.subject)
                        } else {
                            let c = &commits[i];
                            (&c.id, format!("{} <{}>", c.author, c.email), &c.subject)
                        };
                        let key: ElementId = ("mail-commit", i).into();
                        crate::probe::instrument(row().id(key.clone()), &key)
                            .h(px(30.))
                            .gap_2()
                            .px_2()
                            .bg(rgb(p.top))
                            .child(badge(p, format!("{:02}", i + 1)))
                            .child(
                                div()
                                    .font_family("Consolas")
                                    .text_color(rgb(p.accent))
                                    .child(short(id).to_owned()),
                            )
                            .child(cut().flex_1().child(subject.clone()))
                            .child(
                                cut()
                                    .max_w(relative(0.30))
                                    .text_color(rgb(p.dim))
                                    .child(author.clone()),
                            )
                            .tooltip(tip(format!("{id}\n{author}\n{subject}"), p))
                    } else {
                        let file = &plan
                            .as_ref()
                            .expect("file rows belong to a reviewed message")
                            .commits()[i]
                            .files[part - 1];
                        let color = match file.index {
                            'A' => p.green,
                            'D' => p.red,
                            _ => p.accent,
                        };
                        let name = file.path.display().to_string();
                        let key: ElementId = ("mail-file", row_index).into();
                        crate::probe::instrument(row().id(key.clone()), &key)
                            .h(px(30.))
                            .pl_8()
                            .pr_2()
                            .gap_2()
                            .bg(rgb(p.bg))
                            .child(div().text_color(rgb(color)).child(file.index.to_string()))
                            .child(cut().flex_1().child(name.clone()))
                            .tooltip(tip(name, p))
                    }
                })
                .collect()
        });
        panel = panel.child(scroll_list("mail-rail", rows, &self.scroll, p, cx));
        if !d.problem.is_empty() {
            panel = panel.child(
                div()
                    .text_color(rgb(p.red))
                    .rounded_md()
                    .bg(rgb(p.del))
                    .p_2()
                    .child(d.problem.clone()),
            );
        }
        let mut buttons = row().gap_2().flex_shrink_0();
        if busy {
            buttons = buttons.child(cut().flex_1().child(if writing {
                "正在核对目标并写入…"
            } else {
                "正在核对提交和文件清单…"
            }));
        } else {
            buttons = buttons.child(cut().flex_1().text_color(rgb(p.dim)).child(
                if self.saved.is_some() {
                    "文件已生成，未发送邮件。"
                } else if review {
                    "邮件含作者地址、提交说明和完整文件差异。确认前不会写入目标。"
                } else {
                    "支持 .patch 和 .mbox。不会覆盖同名文件。"
                },
            ));
        }
        if !writing {
            buttons = buttons.child(
                btn("mail-close", p, false)
                    .child(if self.saved.is_some() {
                        "关闭"
                    } else {
                        "取消"
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.close_patch(w, cx))),
            );
        }
        if !busy && self.saved.is_none() {
            if review {
                buttons = buttons.child(
                    btn("mail-back", p, false)
                        .child("返回修改")
                        .on_click(cx.listener(|s, _, w, cx| s.edit_mail(w, cx))),
                );
            }
            buttons = buttons.child(
                primary(
                    if review {
                        "mail-confirm"
                    } else {
                        "mail-preview"
                    },
                    p,
                )
                .child(if review {
                    "确认导出"
                } else {
                    "预览邮件补丁"
                })
                .on_click(d.submit_click(false, cx)),
            );
        }
        overlay(panel.child(buttons))
    }
}

impl Shell {
    pub(crate) fn open_mail_patch(
        &mut self,
        commits: Vec<Arc<Commit>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open()
            || self.actions.readonly
            || !(1..=MAIL_COMMIT_LIMIT).contains(&commits.len())
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = tab.repo.clone() else { return };
        let path = TextInput::create("输入新文件的本地绝对路径，扩展名 .patch 或 .mbox", cx);
        let draft = Draft {
            commits: commits.into(),
            plan: None,
            saved: None,
            scroll: UniformListScrollHandle::new(),
        };
        self.patch_dialog = Some(PatchDialog {
            tab: tab.id,
            repo,
            page: Page::Export,
            scope: Scope::File,
            target: PatchTarget::Worktree,
            source: None,
            mail: Some(draft),
            pair: None,
            import: None,
            path: path.clone(),
            exported: None,
            can_copy: false,
            checked: None,
            pending: None,
            problem: String::new(),
            message: String::new(),
        });
        path.focus_handle(cx).focus(w, cx);
        trace(self.startup, "mail-open");
        cx.notify();
    }

    pub(super) fn submit_mail(&mut self, confirm: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_ref() else {
            return;
        };
        let Some(m) = &d.mail else { return };
        if self.actions.readonly
            || self.actions.busy
            || d.pending.is_some()
            || m.saved.is_some()
            || d.path.read(cx).is_composing()
            || confirm != m.plan.is_some()
            || self.tabs.get(self.active).is_none_or(|t| t.id != d.tab)
        {
            return;
        }
        let path = PathBuf::from(d.path.read(cx).content.as_ref());
        let task = if let Some(plan) = &m.plan {
            if path != plan.destination() {
                self.edit_mail(w, cx);
                return;
            }
            Task::MailPublish(plan.clone())
        } else {
            Task::MailPreview(m.commits.iter().map(|c| c.id.clone()).collect(), path)
        };
        self.patch_task(task, w, cx);
    }
    fn edit_mail(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.patch_dialog.as_mut() else {
            return;
        };
        let Some(m) = d.mail.as_mut() else { return };
        if d.pending.is_some() || m.saved.is_some() {
            return;
        }
        m.plan = None;
        m.scroll = UniformListScrollHandle::new();
        d.problem.clear();
        d.path.update(cx, |field, c| field.select_all(w, c));
        d.path.focus_handle(cx).focus(w, cx);
        trace(self.startup, "mail-back");
        cx.notify();
    }
    pub(super) fn mail_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(d) = self.patch_dialog.as_ref() else {
            return;
        };
        let Some(m) = &d.mail else { return };
        if event.is_held || event.prefer_character_input || event.keystroke.modifiers.alt {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if m.plan.is_some() => self.edit_mail(w, cx),
            "escape" => self.close_patch(w, cx),
            "enter" if m.plan.is_none() && m.saved.is_none() => self.patch_enter(w, cx),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::filename;
    #[test]
    fn suggested_names_preserve_chinese_without_path_or_shell_characters() {
        let id = "ab".repeat(20);
        let name = filename(r#"中文 /\:*?"<>|[]$.. 路径"#, &id);
        assert!(name.starts_with("0001-中文") && name.ends_with(".patch"));
        assert!(!name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '$']));
        assert!(filename("...", &id).contains("-commit-"));
    }
}
