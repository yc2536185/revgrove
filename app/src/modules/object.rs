use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_git::LfsIntegrity;

impl Shell {
    pub(super) fn object_actions(
        &self,
        d: &Dialog,
        entry: &LfsEntry,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let selected = entry.clone();
        let mut buttons = row().gap_2().flex_wrap().child(
            btn("lfs-verify", p, true)
                .child(glyph(Glyph::Search))
                .child("核验本机内容")
                .tooltip(tip(
                    "读取选中对象和工作区文件，完整核对 SHA-256。不联系远端。",
                    p,
                ))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.modules_job(Job::Verify(selected.clone()), w, cx)
                })),
        );
        let mut display = col().gap_2();
        if let Some(result) = &d.integrity {
            display = display.child(
                col().p_2().bg(rgb(p.bg)).rounded_md().gap_1().children(
                    result
                        .summary()
                        .lines()
                        .map(|line| div().text_size(px(12.)).child(line.to_owned())),
                ),
            );
            if !self.actions.readonly && entry.matched {
                if result.cache == LfsIntegrity::Missing {
                    buttons = buttons.child(
                        btn("lfs-import", p, true)
                            .child(glyph(Glyph::Folder))
                            .child("从本机文件补入对象…")
                            .on_click(cx.listener(|s, _, w, cx| {
                                if let Some(d) = s.modules.as_mut()
                                    && d.pending.is_none()
                                    && !s.actions.readonly
                                {
                                    let input = TextInput::create("本机普通文件的完整路径", cx);
                                    input.focus_handle(cx).focus(w, cx);
                                    d.source = Some(input);
                                    d.error.clear();
                                    d.message.clear();
                                    cx.notify();
                                }
                            })),
                    );
                } else if result.cache == LfsIntegrity::Verified
                    && result.working == LfsIntegrity::Pointer
                {
                    let file = entry.clone();
                    buttons = buttons.child(
                        primary("lfs-materialize", p)
                            .child(glyph(Glyph::File))
                            .child("预览展开指针")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.modules_job(
                                    Job::Object(file.clone(), LfsObjectAction::Materialize),
                                    w,
                                    cx,
                                )
                            })),
                    );
                }
            }
        }
        display.child(buttons)
    }

    pub(super) fn object_source_view(
        &self,
        field: &Entity<TextInput>,
        p: Colors,
        cx: &Context<Self>,
    ) -> Div {
        let token = field.clone();
        col().gap_3()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("补入缺失的本机 LFS 对象"))
            .child("请选择与索引指针完全匹配的本机原始文件。预览会检查长度和 SHA-256，确认后仅新建缺失的共享缓存对象。")
            .child(row().gap_2()
                .child(probe::instrument(row().id("lfs-object-source"),&"lfs-object-source".into()).flex_1().min_w_0()
                    .child(input_field(field,p)))
                .child(btn("lfs-browse",p,true).child(glyph(Glyph::Folder)).child("浏览…")
                    .on_click(cx.listener(move |_,_,w,cx| {
                        let input=token.clone();
                        let picker=rfd::AsyncFileDialog::new().set_title("选择本机 LFS 原始文件").pick_file();
                        cx.spawn_in(w,async move |this,cx| {
                            if let Some(file)=picker.await{
                                let _=cx.update(|w,cx|{let _=this.update(cx,|s,cx|{
                                    if let Some(d)=&s.modules && d.source.as_ref()==Some(&input) && d.pending.is_none() && d.plan.is_none(){
                                        input.update(cx,|e,cx|e.set_value(file.path().to_string_lossy().into_owned(),w,cx));
                                        input.focus_handle(cx).focus(w,cx);
                                    }
                                });});
                            }
                        }).detach()
                    }))))
            .child(row().justify_end().child(primary("lfs-import-preview",p).child("核验并预览")
                .on_click(cx.listener(|s,_,w,cx|s.preview_object_source(w,cx)))))
    }
    pub(super) fn preview_object_source(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.modules else { return };
        let Some(input) = d.source.as_ref().filter(|f| !f.read(cx).is_composing()) else {
            return;
        };
        let Some(entry) = d.report.as_ref().and_then(|r| r.files.get(d.selected)) else {
            return;
        };
        let path = PathBuf::from(input.read(cx).content.trim().trim_matches('"'));
        self.modules_job(
            Job::Object(entry.clone(), LfsObjectAction::Import(path)),
            w,
            cx,
        );
    }
}
