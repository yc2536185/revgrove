use super::*;
use crate::ui::*;

pub(super) struct Editor {
    target: Option<Arc<Submodule>>,
    fields: Vec<Entity<TextInput>>,
}
impl Editor {
    fn composing(&self, cx: &App) -> bool {
        self.fields.iter().any(|f| f.read(cx).is_composing())
    }
    fn request(&self, cx: &App) -> Job {
        let value = |i: usize| self.fields[i].read(cx).content.trim().to_owned();
        let source = value(0);
        let branch = value(self.fields.len() - 1);
        let branch = (!branch.is_empty()).then_some(branch);
        if let Some(item) = &self.target {
            Job::Edit(item.clone(), (!source.is_empty()).then_some(source), branch)
        } else {
            Job::Add(source, value(1), branch)
        }
    }
    pub(super) fn view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let mut panel = col().gap_3().flex_shrink_0();
        let mut labels = vec![];
        if let Some(entry) = &self.target {
            panel = panel
                .child(
                    cut()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("编辑声明 · {}", entry.path.display())),
                )
                .child(div().text_color(rgb(p.dim)).child(format!(
                    "现有来源  {}。仅修改 .gitmodules，提交后可以另行同步 URL。",
                    entry.source
                )));
            labels.push("新来源（留空保留原地址）");
        } else {
            panel=panel.child(div().font_weight(FontWeight::SEMIBOLD).child("添加子模块"))
                .child(div().text_color(rgb(p.dim)).child("确认后只克隆这一项，并登记、暂存 .gitmodules 和 gitlink。不会递归获取或自动提交。"));
            labels.extend(["来源地址", "仓库内相对目录（留空按来源名称推导）"]);
        }
        labels.push(if self.target.is_some() {
            "跟踪分支（留空恢复默认，点号表示父仓同名分支）"
        } else {
            "克隆及跟踪的分支（留空使用远程默认分支）"
        });
        for (i, label) in labels.into_iter().enumerate() {
            let key = ("module-field", i);
            panel = panel.child(
                col()
                    .gap_1()
                    .child(div().text_color(rgb(p.dim)).child(label))
                    .child(
                        probe::instrument(row().id(key), &key.into())
                            .w_full()
                            .child(input_field(&self.fields[i], p)),
                    ),
            );
        }
        let mut controls = row().gap_2();
        if self.target.is_some() {
            for (id, text, value) in [
                ("module-default", "恢复默认", ""),
                ("module-same", "跟随父仓同名分支", "."),
            ] {
                let input = self.fields[1].clone();
                controls = controls.child(btn(id, p, false).child(text).on_click(cx.listener(
                    move |_, _, w, cx| {
                        if !input.read(cx).is_composing() {
                            input.update(cx, |f, cx| f.set_value(value, w, cx));
                            input.focus_handle(cx).focus(w, cx);
                            cx.notify()
                        }
                    },
                )));
            }
        }
        panel
            .child(
                div().text_color(rgb(p.dim)).text_size(px(12.)).child(
                    "请使用不含口令或令牌的地址。预览只读本地数据，遵守 Git 的传输协议限制。",
                ),
            )
            .child(
                controls.child(div().flex_1()).child(
                    primary("module-preview", p)
                        .child("预览操作")
                        .on_click(cx.listener(|s, _, w, cx| s.preview_module_form(w, cx))),
                ),
            )
    }
}

impl Shell {
    pub(super) fn edit_module(
        &mut self,
        target: Option<Arc<Submodule>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(dialog) = self
            .modules
            .as_mut()
            .filter(|d| d.page == Page::Submodules && d.pending.is_none() && d.plan.is_none())
        else {
            return;
        };
        let mut fields = vec![TextInput::create("HTTPS、SSH 或明确授权的本机绝对路径", cx)];
        if target.is_none() {
            fields.push(TextInput::create("例如 deps/library", cx));
        }
        let name = target
            .as_ref()
            .and_then(|item| item.branch.as_deref())
            .unwrap_or("");
        fields.push(TextInput::prefilled("默认分支", name, 1, cx));
        fields[0].focus_handle(cx).focus(w, cx);
        dialog.form = Some(Editor { target, fields });
        dialog.message.clear();
        dialog.error.clear();
        cx.notify();
    }
    fn preview_module_form(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.modules.as_ref().and_then(|d| d.form.as_ref()) else {
            return;
        };
        if !form.composing(cx) {
            self.modules_job(form.request(cx), w, cx);
        }
    }
    pub(super) fn module_form_key(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.modules.as_ref().and_then(|d| d.form.as_ref()) else {
            return;
        };
        if form.composing(cx) {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.leave_modules(w, cx),
            "enter" if !event.is_held => self.preview_module_form(w, cx),
            "tab" => {
                let n = form.fields.len();
                let current = form
                    .fields
                    .iter()
                    .position(|f| f.focus_handle(cx).is_focused(w))
                    .unwrap_or(n - 1);
                let step = if event.keystroke.modifiers.shift {
                    n - 1
                } else {
                    1
                };
                form.fields[(current + step) % n]
                    .focus_handle(cx)
                    .focus(w, cx);
            }
            _ => {}
        }
    }
}
