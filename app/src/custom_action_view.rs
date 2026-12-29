use super::*;
use crate::custom_action::{Definition, LIMIT, Plan, Source, TOKENS, Target};

struct Draft {
    index: Option<usize>,
    name: Entity<TextInput>,
    program: Entity<TextInput>,
    args: Entity<TextInput>,
}
impl Draft {
    fn fields(&self) -> [&Entity<TextInput>; 3] {
        [&self.name, &self.program, &self.args]
    }
    fn composing(&self, cx: &App) -> bool {
        self.fields().iter().any(|f| f.read(cx).is_composing())
    }
    fn read(&self, cx: &App) -> Definition {
        Definition {
            name: self.name.read(cx).content.trim().to_string(),
            program: self
                .program
                .read(cx)
                .content
                .trim()
                .trim_matches('"')
                .into(),
            args: self
                .args
                .read(cx)
                .content
                .lines()
                .map(String::from)
                .collect(),
        }
    }
}
#[derive(Default)]
pub(super) struct Manager {
    target: Target,
    draft: Option<Draft>,
    preview: Option<Plan>,
    result: Option<(bool, String)>,
    remove: Option<usize>,
    pending: Option<CancelToken>,
    message: String,
    revision: usize,
}
impl Manager {
    pub(super) fn locked(&self) -> bool {
        self.pending.is_some()
            || self.draft.is_some()
            || self.preview.is_some()
            || self.result.is_some()
            || self.remove.is_some()
    }
    pub(super) fn slot(&self) -> usize {
        self.revision
    }
    fn reset(&mut self) {
        self.draft = None;
        self.preview = None;
        self.result = None;
        self.remove = None;
        self.message.clear();
        self.revision = self.revision.wrapping_add(1);
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        if let Some(t) = self.pending.take() {
            t.cancel()
        }
    }
}

impl Shell {
    fn custom(&self) -> Option<&Manager> {
        self.preferences
            .as_ref()
            .filter(|d| d.page == Page::Custom)
            .map(|d| &d.custom)
    }
    fn custom_mut(&mut self) -> Option<&mut Manager> {
        self.preferences
            .as_mut()
            .filter(|d| d.page == Page::Custom)
            .map(|d| &mut d.custom)
    }
    pub(crate) fn open_custom(&mut self, target: Target, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || !self.can_open() {
            return;
        }
        self.preferences(Page::Custom, w, cx);
        if let Some(state) = self.custom_mut() {
            state.target = target;
        }
    }
    pub(super) fn custom_keys(
        &self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = self.custom().and_then(|v| v.draft.as_ref()) else {
            return false;
        };
        if d.composing(cx) {
            return true;
        }
        if ev.keystroke.key == "tab" {
            let fields = d.fields();
            let backwards = ev.keystroke.modifiers.shift;
            let i = fields
                .iter()
                .position(|f| f.focus_handle(cx).is_focused(w))
                .map(|i| (i + if backwards { 2 } else { 1 }) % 3)
                .unwrap_or(if backwards { 2 } else { 0 });
            fields[i].focus_handle(cx).focus(w, cx);
            return true;
        }
        false
    }
    pub(super) fn custom_back(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.custom_mut().filter(|v| v.locked()) else {
            return false;
        };
        if let Some(token) = &state.pending {
            token.cancel();
            state.message = "正在停止…".into()
        } else {
            state.reset();
            self.focus.focus(w, cx)
        }
        cx.notify();
        true
    }
    fn edit_tool(&mut self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let tools = &self.settings.choices.custom_actions;
        let def = match index {
            Some(i) => {
                let Some(v) = tools.get(i) else { return };
                v.clone()
            }
            None if tools.len() < LIMIT => Definition::default(),
            _ => return,
        };
        let Some(state) = self.custom_mut().filter(|s| !s.locked()) else {
            return;
        };
        state.reset();
        let draft = Draft {
            index,
            name: TextInput::prefilled("例如，查看本次提交", &def.name, 1, cx),
            program: TextInput::prefilled(
                "本机 .exe 的绝对路径",
                &def.program.to_string_lossy(),
                1,
                cx,
            ),
            args: TextInput::prefilled("每行一个参数，不要添加引号", &def.args.join("\n"), 4, cx),
        };
        draft.name.focus_handle(cx).focus(w, cx);
        state.draft = Some(draft);
        cx.notify();
    }
    fn tool_browse(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self
            .custom()
            .and_then(|s| s.draft.as_ref())
            .map(|d| d.program.clone())
        else {
            return;
        };
        let request = rfd::AsyncFileDialog::new()
            .set_title("选择受信任的本机程序")
            .add_filter("应用程序", &["exe"])
            .pick_file();
        cx.spawn_in(w, async move |this, cx| {
            if let Some(file) = request.await {
                let _ = cx.update(|w, cx| {
                    let _ = this.update(cx, |s, cx| {
                        if s.custom()
                            .and_then(|v| v.draft.as_ref())
                            .is_some_and(|d| d.program == field)
                        {
                            field.update(cx, |e, cx| {
                                e.set_value(file.path().display().to_string(), w, cx)
                            });
                        }
                    });
                });
            }
        })
        .detach();
    }
    fn save_tool(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(draft) = self
            .custom()
            .and_then(|s| s.draft.as_ref())
            .filter(|d| !d.composing(cx))
        else {
            return;
        };
        let candidate = draft.read(cx);
        let i = draft.index;
        let tools = &mut self.settings.choices.custom_actions;
        let check = candidate.check_path().and_then(|_| {
            if tools
                .iter()
                .enumerate()
                .any(|(idx, t)| Some(idx) != i && t.name.eq_ignore_ascii_case(&candidate.name))
            {
                Err("该名称已使用，请换一个名称".into())
            } else {
                Ok(())
            }
        });
        if let Err(e) = check {
            self.custom_mut().unwrap().message = e;
            trace(self.startup, "tool-rejected");
            cx.notify();
            return;
        }
        if let Some(existing) = i.and_then(|idx| tools.get_mut(idx)) {
            *existing = candidate;
        } else if i.is_none() && tools.len() < LIMIT {
            tools.push(candidate);
        } else {
            return;
        }
        self.custom_back(w, cx);
        self.save();
        trace(self.startup, "tool-saved");
    }
    fn delete_tool(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly
            || self.actions.busy
            || index >= self.settings.choices.custom_actions.len()
        {
            return;
        }
        let Some(m) = self.custom_mut() else { return };
        if m.remove == Some(index) {
            self.settings.choices.custom_actions.remove(index);
            self.custom_back(w, cx);
            self.save();
            trace(self.startup, "tool-removed");
        } else if !m.locked() {
            m.reset();
            m.remove = Some(index);
            cx.notify();
        }
    }
    fn review_tool(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.overview || self.actions.busy || self.actions.readonly {
            return;
        }
        let Some(tab) = self.tabs.get(self.active).filter(|t| !t.demo) else {
            return;
        };
        let Some(repo) = tab.repo.clone().filter(|r| !r.bare) else {
            return;
        };
        let Some(def) = self.settings.choices.custom_actions.get(i).cloned() else {
            return;
        };
        let id = tab.id;
        let Some(state) = self.custom_mut().filter(|s| !s.locked()) else {
            return;
        };
        let source = Source {
            repo,
            tab: id,
            target: state.target.clone(),
        };
        state.reset();
        let token = CancelToken::new();
        state.pending = Some(token.clone());
        state.message = "核对程序与工作树…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let res = cx
                .background_executor()
                .spawn(async move { Plan::review(runtime::git(), def, source, &worker) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(state) = s.custom_mut() else { return };
                state.pending = None;
                state.message.clear();
                if !token.is_cancelled() {
                    match res {
                        Ok(plan) => {
                            state.preview = Some(plan);
                            trace(s.startup, "tool-reviewed")
                        }
                        Err(e) => {
                            state.result = Some((false, e));
                            trace(s.startup, "tool-refused")
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn run_tool(&mut self, cx: &mut Context<Self>) {
        if self.overview || self.actions.busy || self.actions.readonly {
            return;
        }
        let Some(plan) = self.custom_mut().and_then(|s| s.preview.take()) else {
            return;
        };
        let tab = plan.source.tab;
        if self
            .tabs
            .get(self.active)
            .is_none_or(|t| t.id != tab || t.repo.as_ref() != Some(&plan.source.repo))
            || !self
                .settings
                .choices
                .custom_actions
                .contains(&plan.definition)
        {
            self.custom_mut().unwrap().result =
                Some((false, "工作树或动作已变化，请重新选择".into()));
            cx.notify();
            return;
        }
        let token = CancelToken::new();
        let state = self.custom_mut().unwrap();
        state.pending = Some(token.clone());
        state.message = format!("复核并运行「{}」…", plan.definition.name);
        self.actions.busy = true;
        trace(self.startup, "tool-start");
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_executor()
                .spawn(async move { plan.run(runtime::git(), &token) })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.actions.busy = false;
                if let Some(t) = s.tabs.iter_mut().find(|t| t.id == tab) {
                    t.refresh(&s.jobs)
                }
                trace(
                    s.startup,
                    if r.is_ok() {
                        "tool-finished"
                    } else {
                        "tool-failed"
                    },
                );
                if let Some(m) = s.custom_mut() {
                    m.pending = None;
                    m.message.clear();
                    m.revision = m.revision.wrapping_add(1);
                    m.result = Some(match r {
                        Ok(v) => (true, v),
                        Err(e) => (false, e),
                    });
                }
                cx.notify();
            });
        })
        .detach()
    }
}

#[path = "custom_controls.rs"]
mod controls;
