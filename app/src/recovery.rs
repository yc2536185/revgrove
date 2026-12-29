//! UI for worktree-only discard and verified recovery. The raw data is
//! kept outside the repository; the session stores only a relative point ID.
use super::*;
use crate::{
    glyph::{Glyph, glyph},
    plans::Intent,
    ui::*,
};
use revgrove_operations::{DiscardPlan, Operations};
use std::ops::Range;

#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub root: PathBuf,
    pub when: i64,
    pub count: usize,
    pub restored: bool,
}
pub fn location() -> Option<PathBuf> {
    crate::settings::settings_path()?
        .parent()
        .map(|dir| dir.join("recovery"))
}
impl Record {
    pub fn path(&self) -> Option<PathBuf> {
        if !self.id.starts_with("sg-recovery-")
            || !self
                .id
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || v == b'-')
        {
            return None;
        }
        Some(location()?.join(&self.id))
    }
}
#[derive(Clone)]
pub enum Discard {
    Files(Vec<Change>),
    Lines(Change, Arc<DiffDocument>, Range<usize>),
    Hunk(Change, Arc<DiffDocument>, usize),
}
impl Discard {
    pub fn prepare(self, ops: &Operations<'_>) -> revgrove_git::Result<DiscardPlan> {
        match self {
            Self::Files(files) => ops.discard_files_preview(&files),
            Self::Lines(file, doc, range) => ops.discard_lines_preview(&file, &doc, range),
            Self::Hunk(file, doc, index) => ops.discard_hunk_preview(&file, &doc, index),
        }
    }
}

impl Shell {
    // The session can be missing after a crash, or be read-only if another
    // instance is writing to it. Keep recovery accessible in both cases.
    fn pick_recovery(&self, root: &Path, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active).map(|t| t.id) else {
            return;
        };
        let picker = rfd::AsyncFileDialog::new()
            .set_directory(root)
            .set_title("选择 sg-recovery- 开头的恢复点文件夹")
            .pick_folder();
        cx.spawn_in(w, async move |this, cx| {
            if let Some(dir) = picker.await {
                let _ = cx.update(|w, cx| {
                    let _ = this.update(cx, |s, cx| {
                        if s.recovery_open
                            && s.plan.is_none()
                            && s.tabs.get(s.active).is_some_and(|t| t.id == tab)
                        {
                            // Operations validates the archive, checkout IDs, HEAD,
                            // index and exact current file contents before applying.
                            s.start_plan(Intent::Recover(dir.path().to_owned()), w, cx)
                        }
                    });
                });
            }
        })
        .detach();
    }
    pub fn recovery_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.recovery_open || self.actions.readonly {
            return None;
        }
        let t = self.tabs.get(self.active)?;
        let mut body = col()
            .id("recovery-manager")
            .gap_3()
            .p_5()
            .rounded_lg()
            .shadow_lg()
            .w(px(630.))
            .max_h(relative(0.9))
            .overflow_y_scroll()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .child(
                row()
                    .gap_2()
                    .child(glyph(Glyph::Clock).text_color(rgb(p.accent)))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(17.))
                            .child("丢弃修改、移出未跟踪文件与本地恢复点"),
                    )
                    .child(div().flex_1())
                    .child(
                        btn("recovery-close", p, false)
                            .child(glyph(Glyph::Close))
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.recovery_open = false;
                                s.focus.focus(w, cx);
                                cx.notify()
                            })),
                    ),
            )
            .child(
                cut()
                    .text_size(px(12.))
                    .text_color(rgb(p.dim))
                    .child(t.path.display().to_string()),
            );
        let mut changes = t.change_list.selected_changes(&t.files);
        if changes.is_empty()
            && let Some(file) = t.file.and_then(|i| t.files.get(i))
        {
            changes.push(file.clone())
        }
        let target = t.show_local
            && !t.staged
            && !changes.is_empty()
            && changes
                .iter()
                .all(|c| !c.is_conflicted() && !c.is_untracked());
        let first = t.file.and_then(|i| t.files.get(i));
        if target && !t.preview_locked() {
            let files = Intent::Discard(Discard::Files(changes.clone()));
            let mut tools = row().flex_wrap().gap_2().child(
                btn("discard-files", p, true)
                    .text_color(rgb(p.red))
                    .child(format!("丢弃 {} 个文件的未暂存修改", changes.len()))
                    .on_click(cx.listener(move |s, _, w, cx| s.start_plan(files.clone(), w, cx))),
            );
            if changes.len() == 1
                && first == changes.first()
                && t.options == revgrove_git::DiffOptions::default()
                && let Some(doc) = &t.patch
            {
                let partial = t.partial_choices();
                if let Some((a, b)) = partial.lines {
                    let lines =
                        Intent::Discard(Discard::Lines(changes[0].clone(), doc.clone(), a..b + 1));
                    tools = tools.child(
                        btn("discard-selection", p, false)
                            .child("丢弃所选行")
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.start_plan(lines.clone(), w, cx)),
                            ),
                    );
                }
                if let Some(i) = partial.hunk {
                    let hunk = Intent::Discard(Discard::Hunk(changes[0].clone(), doc.clone(), i));
                    tools = tools.child(
                        btn("discard-hunk", p, false)
                            .child("丢弃整个差异块")
                            .on_click(
                                cx.listener(move |s, _, w, cx| s.start_plan(hunk.clone(), w, cx)),
                            ),
                    );
                }
            }
            body = body.child(tools);
        } else if t.show_local
            && !t.staged
            && !t.preview_locked()
            && let Some(selected) = t.change_list.selected_untracked(&t.files)
        {
            body = body.child(
                row().child(
                    btn("move-untracked", p, true)
                        .child(format!("预览移出 {} 个未跟踪文件", selected.len()))
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.start_plan(Intent::MoveUntracked(selected.clone()), w, cx)
                        })),
                ),
            );
        } else {
            body = body.child(div().text_color(rgb(p.dim)).child(
                "请在未暂存区选择已跟踪的修改，或逐项选择未跟踪文件。不能通过目录、全选或混合选择移出文件。",
            ));
        }
        if let Some(dir) = location() {
            let browse = dir.clone();
            body=body.child(col().p_3().bg(rgb(p.bg)).rounded_md().gap_2()
              .child("丢弃已跟踪修改时先备份原始内容。未跟踪文件会移到同卷恢复点，还原时不会覆盖同名文件。两种操作均保留暂存区。")
              .child(div().text_color(rgb(p.dim)).child("恢复点是未加密的本机文件，请妥善保管。程序不会自动删除。"))
              .child(row().gap_2().child(cut().flex_1().text_color(rgb(p.accent)).child(dir.display().to_string()))
              .child(btn("browse-recovery", p,false).child(glyph(Glyph::Restore)).child("手动打开恢复点…").on_click(cx.listener(move|s,_,w,cx|s.pick_recovery(&browse,w,cx))))
              .child(btn("open-recovery-folder",p,false).child("定位").child(glyph(Glyph::Folder)).on_click(cx.listener(move|s,_,_,cx|s.open_explorer_folder(dir.clone(), (), cx))))));
        }
        let records = self.settings.recovery.iter().filter(|r| r.root == t.path);
        let mut list = col()
            .gap_1()
            .id("recovery-list")
            .max_h(px(242.))
            .overflow_y_scroll();
        let mut any = false;
        for (idx, record) in records.enumerate() {
            let Some(path) = record.path() else { continue };
            any = true;
            let when = chrono::DateTime::from_timestamp(record.when, 0)
                .map(|v| {
                    v.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            let folder = path.clone();
            list = list.child(
                row()
                    .flex_shrink_0()
                    .gap_2()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .h(px(42.))
                    .child(div().text_color(rgb(p.dim)).child(when))
                    .when(revgrove_operations::is_untracked_point(&path), |d| {
                        d.child(badge(p, "未跟踪"))
                    })
                    .child(format!("{} 个文件", record.count))
                    .child(div().flex_1())
                    .child(
                        btn(("recovery-location", idx), p, false)
                            .child(glyph(Glyph::Folder))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.open_explorer_folder(folder.clone(), (), cx)
                            })),
                    )
                    .when(record.restored, |d| d.child(badge(p, "已恢复")))
                    .when(!record.restored, |d| {
                        d.child(btn(("recover", idx), p, true).child("预览恢复").on_click(
                            cx.listener(move |s, _, w, cx| {
                                s.start_plan(Intent::Recover(path.clone()), w, cx)
                            }),
                        ))
                    }),
            );
        }
        body = body
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("当前工作树的恢复点"),
            )
            .child(if any {
                list.into_any_element()
            } else {
                div()
                    .text_color(rgb(p.dim))
                    .child("暂无恢复点")
                    .into_any_element()
            });
        Some(overlay(body))
    }
}
#[cfg(test)]
mod tests {
    use super::Record;
    #[test]
    fn reject_out_of_profile_record_paths() {
        for id in [
            "C:\\outside",
            "..",
            "sg-recovery-..\\outside",
            "sg-recovery-/etc",
            "sg-recovery-..",
            "sg-recovery-:x",
        ] {
            let r = Record {
                id: id.into(),
                root: "repo".into(),
                when: 0,
                count: 1,
                restored: false,
            };
            assert!(r.path().is_none());
        }
    }
}
