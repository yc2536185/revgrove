//! Archive is an inner page of the tree inspector. Its commit, folder and
//! selection stay put while the standard revision worker prepares the ZIP.
use super::*;
use revgrove_git::{ArchivePlan, ArchiveStats};

pub(super) struct Dialog {
    pub(super) field: Entity<TextInput>,
    folder: PathBuf,
    pub(super) plan: Option<Box<ArchivePlan>>,
    pub(super) saved: Option<ArchiveStats>,
}

impl Dialog {
    fn stats(&self) -> Option<ArchiveStats> {
        self.saved.or_else(|| self.plan.as_ref().map(|p| p.stats()))
    }

    pub(super) fn trace(&self) -> Option<serde_json::Value> {
        let stats = self.stats()?;
        Some(serde_json::json!({
            "files":stats.files,"directories":stats.directories,"symlinks":stats.symlinks,
            "bytes":stats.bytes,"scope_depth":self.folder.components().count(),
        }))
    }

    pub(super) fn view(&self, browser: &Browser, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let editing = self.stats().is_none() && !browser.saving;
        let only_folder = !self.folder.as_os_str().is_empty();
        let commit = browser.commit.as_deref().unwrap_or_default();
        let mut content = col()
            .id("archive-form")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_4()
            .gap_3()
            .child(
                row().gap_2().child(badge(p, "固定提交")).child(
                    cut()
                        .flex_1()
                        .font_family("Consolas")
                        .child(commit.to_owned()),
                ),
            );
        let mut scope = row().gap_2().child("范围");
        if editing && !browser.folder.as_os_str().is_empty() {
            for (local, id, label) in [
                (false, "archive-all", "整个提交"),
                (true, "archive-folder", "当前目录"),
            ] {
                scope = scope.child(
                    btn(id, p, local == only_folder).child(label).on_click(
                        browser
                            .panel()
                            .click(cx, move |s, _, _, cx| s.archive_scope(local, cx)),
                    ),
                );
            }
        } else {
            scope = scope.child(badge(
                p,
                if only_folder {
                    "当前目录"
                } else {
                    "整个提交"
                },
            ));
        }
        if only_folder {
            let name = self.folder.display().to_string();
            scope = scope.child(
                cut()
                    .flex_1()
                    .child(name.clone())
                    .id("archive-folder-name")
                    .tooltip(tip(name, p)),
            );
        }
        content =
            content
                .child(scope)
                .child(div().text_size(px(12.)).text_color(rgb(p.dim)).child(
                    "保留仓库相对路径。文件树的筛选条件、未提交修改和暂存内容均不影响归档。",
                ))
                .child("保存到仓库外的新 ZIP 文件");
        if editing {
            let id: ElementId = "archive-path".into();
            content = content.child(
                row()
                    .gap_2()
                    .child(
                        probe::instrument(div().id(id.clone()), &id)
                            .flex_1()
                            .min_w_0()
                            .child(input_field(&self.field, p)),
                    )
                    .child(
                        btn("archive-choose", p, false).child("选择位置…").on_click(
                            browser
                                .panel()
                                .click(cx, |s, _, w, cx| s.pick_archive(w, cx)),
                        ),
                    ),
            );
        } else {
            let path = self.field.read(cx).content.to_string();
            content = content.child(div().text_color(rgb(p.accent)).child(path));
        }
        if let Some(stats) = self.stats() {
            content = content.child(
                col()
                    .p_3()
                    .rounded_md()
                    .gap_1()
                    .bg(rgb(p.top))
                    .child(
                        row()
                            .gap_2()
                            .child(badge(
                                p,
                                if self.saved.is_some() {
                                    "导出完成"
                                } else {
                                    "ZIP 预览"
                                },
                            ))
                            .child(format!(
                                "{} 个文件    {} 个目录    {} 个符号链接",
                                stats.files, stats.directories, stats.symlinks
                            ))
                            .child(div().flex_1())
                            .child(view::size_label(stats.bytes)),
                    )
                    .child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(
                        "计数来自 ZIP 目录，按提交中记录的 export-ignore 和 export-subst 处理。",
                    )),
            );
        } else if browser.saving {
            content = content.child(div().text_color(rgb(p.accent)).child("正在准备归档…"));
        }
        content=content.child(
            col().gap_1().text_size(px(12.)).text_color(rgb(p.dim))
                .child("子模块只保留目录。LFS 保存指针，不下载文件。符号链接不展开，解压前请核实来源。")
                .child("ZIP 上限 1 GiB，最多 65,534 项。目标目录需支持硬链接，不覆盖已有文件。"));
        if !browser.error.is_empty() {
            content = content.child(div().text_color(rgb(p.red)).child(browser.error.clone()));
        }
        let mut footer = bar(p)
            .h(px(54.))
            .gap_2()
            .child(
                btn("archive-back", p, false)
                    .child(if browser.saving {
                        "取消"
                    } else {
                        "返回文件树"
                    })
                    .on_click(
                        browser
                            .panel()
                            .click(cx, |s, _, w, cx| s.leave_archive(w, cx)),
                    ),
            )
            .child(div().flex_1());
        if editing {
            footer = footer.child(
                primary("archive-preview", p).child("预览 ZIP").on_click(
                    browser
                        .panel()
                        .click(cx, |s, _, w, cx| s.preview_archive(w, cx)),
                ),
            );
        } else if self.plan.is_some() {
            footer = footer
                .child(
                    btn("archive-edit", p, false).child("修改").on_click(
                        browser
                            .painted()
                            .click(cx, |s, _, w, cx| s.edit_archive(w, cx)),
                    ),
                )
                .child(
                    primary("archive-confirm", p)
                        .id(("archive-confirm", browser.request.generation))
                        .child("确认导出")
                        .on_click(
                            browser
                                .painted()
                                .click(cx, |s, _, _, cx| s.publish_archive(cx)),
                        ),
                );
        }
        overlay(
            col()
                .id(("revision-archive-panel", self.field.entity_id()))
                .w(relative(0.91))
                .h(relative(0.83))
                .max_w(px(810.))
                .max_h(px(510.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .shadow_lg()
                .border_1()
                .border_color(rgb(p.line))
                .overflow_hidden()
                .child(
                    bar(p)
                        .h(px(48.))
                        .child("导出提交归档")
                        .child(div().flex_1())
                        .child(badge(p, "ZIP")),
                )
                .child(content)
                .child(footer),
        )
    }
}

impl Shell {
    pub(super) fn open_archive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self
            .revisions
            .as_mut()
            .filter(|b| b.page == Page::Tree && !b.loading && !b.saving && b.commit.is_some())
        else {
            return;
        };
        b.request.next();
        b.previewing = false;
        b.error.clear();
        b.notice.clear();
        let field = TextInput::create("输入 ZIP 文件的完整路径，或点击右侧按钮", cx);
        field.focus_handle(cx).focus(w, cx);
        b.archive = Some(Dialog {
            field,
            folder: b.folder.clone(),
            plan: None,
            saved: None,
        });
        b.observe("archive-open");
        cx.notify();
    }

    pub(super) fn leave_archive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = &mut self.revisions else { return };
        if b.cancel_pending_save() {
            cx.notify();
            return;
        }
        b.request.next();
        b.archive = None;
        b.error.clear();
        b.observe("archive-closed");
        self.focus.focus(w, cx);
        if b.file.is_none() {
            self.load_selected_revision(cx);
        }
        cx.notify();
    }

    fn archive_scope(&mut self, local: bool, cx: &mut Context<Self>) {
        let Some(b) = self.revisions.as_mut().filter(|b| !b.saving) else {
            return;
        };
        let Some(d) = b.archive.as_mut().filter(|d| d.stats().is_none()) else {
            return;
        };
        d.folder = if local {
            b.folder.clone()
        } else {
            PathBuf::new()
        };
        b.error.clear();
        cx.notify();
    }

    fn pick_archive(&self, w: &mut Window, cx: &Context<Self>) {
        let Some(b) = self.revisions.as_ref().filter(|b| !b.saving) else {
            return;
        };
        let Some(d) = b.archive.as_ref().filter(|d| d.stats().is_none()) else {
            return;
        };
        let shown = b.painted();
        let field = d.field.clone();
        let name = format!(
            "source-{}.zip",
            short(b.commit.as_deref().unwrap_or_default())
        );
        cx.spawn_in(w, async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("选择仓库外的新文件")
                .add_filter("ZIP", &["zip"])
                .set_file_name(name)
                .save_file()
                .await;
            if let Some(path) = picked {
                let _ = this.update_in(cx, |s, w, cx| {
                    if !shown.live(s) {
                        return;
                    }
                    let Some(b) = s.revisions.as_mut().filter(|b| !b.saving) else {
                        return;
                    };
                    if b.archive
                        .as_ref()
                        .is_some_and(|a| a.field == field && a.stats().is_none())
                    {
                        field.update(cx, |f, c| {
                            f.set_value(path.path().display().to_string(), w, c)
                        });
                        field.focus_handle(cx).focus(w, cx);
                        b.error.clear();
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn preview_archive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.revisions.as_ref().filter(|b| !b.saving) else {
            return;
        };
        let Some(d) = b.archive.as_ref().filter(|d| d.stats().is_none()) else {
            return;
        };
        let Some(commit) = b.commit.clone() else {
            return;
        };
        if d.field.read(cx).is_composing() {
            return;
        }
        let path = PathBuf::from(d.field.read(cx).content.as_ref());
        let query = Query::PreviewZip(commit, d.folder.clone(), path);
        self.focus.focus(w, cx);
        self.query_revision(query, cx);
    }

    fn edit_archive(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.revisions.as_mut().filter(|b| !b.saving) else {
            return;
        };
        let Some(d) = b.archive.as_mut() else { return };
        d.plan = None;
        d.field.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    fn publish_archive(&mut self, cx: &mut Context<Self>) {
        let Some(b) = self.revisions.as_mut().filter(|b| !b.saving) else {
            return;
        };
        let Some(plan) = b.archive.as_mut().and_then(|d| d.plan.take()) else {
            return;
        };
        self.query_revision(Query::SaveZip(plan), cx);
    }
}
