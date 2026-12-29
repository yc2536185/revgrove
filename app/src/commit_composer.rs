//! The current draft survives cancel. Apply and Git commit are two distinct
//! actions. History comes from the active tab. A manual local copy is
//! handled separately from assistant input, templates and history.
use super::*;
use crate::draft_guard::ReviewKey;
use crate::glyph::{Glyph, glyph};
use unicode_segmentation::UnicodeSegmentation;
#[path = "commit_composer_view.rs"]
mod view;

const TYPES: [&str; 12] = [
    "feat", "fix", "refactor", "perf", "docs", "test", "chore", "build", "ci", "style", "revert",
    "wip",
];
const TEMPLATE_LIMIT: usize = 128 * 1024;
const TEMPLATES: [(&str, &str); 3] = [
    ("修复问题", "fix: \n\n现象\n\n原因\n\n修复方法\n\n验证"),
    ("功能变更", "feat: \n\n动机\n\n主要变更\n\n兼容性\n\n验证"),
    (
        "版本发布",
        "chore(release): \n\n新功能\n\n问题修复\n\n升级说明",
    ),
];
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Conventional,
    History,
    Templates,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Message {
    kind: usize,
    scope: String,
    title: String,
    body: String,
    breaking: String,
    issue: String,
    important: bool,
}
impl Message {
    fn parse(raw: &str) -> Self {
        let (head, tail) = raw.split_once('\n').unwrap_or((raw, ""));
        let mut m = Self {
            title: head.to_owned(),
            body: tail.trim_matches('\n').into(),
            ..Default::default()
        };
        if let Some((prefix, title)) = head.split_once(": ") {
            let ty = prefix.strip_suffix('!').unwrap_or(prefix);
            let (ty, scope) = ty
                .strip_suffix(')')
                .and_then(|x| x.split_once('('))
                .unwrap_or((ty, ""));
            if let Some(i) = TYPES.iter().position(|t| *t == ty) {
                m.kind = i;
                m.scope = scope.into();
                m.important = prefix.ends_with('!');
                m.title = title.into()
            }
        }
        m
    }
    fn format(&self) -> Result<String, String> {
        let scope = self.scope.trim();
        let title = self.title.trim();
        if title.is_empty() {
            return Err("请填写提交摘要".into());
        }
        if scope.contains(['(', ')', '\n', '\r']) || scope.chars().any(char::is_control) {
            return Err("范围不能包含括号、换行或控制字符".into());
        }
        if title.contains(['\n', '\r', '\0']) {
            return Err("摘要只能有一行".into());
        }
        let mut out = TYPES[self.kind].to_string();
        if !scope.is_empty() {
            out.push('(');
            out.push_str(scope);
            out.push(')')
        }
        if self.important || !self.breaking.trim().is_empty() {
            out.push('!')
        }
        out.push_str(": ");
        out.push_str(title);
        for (prefix, v) in [
            ("", self.body.trim_matches('\n').trim_end()),
            ("BREAKING CHANGE: ", self.breaking.trim()),
            ("Closed ", self.issue.trim()),
        ] {
            if !v.is_empty() {
                out.push_str("\n\n");
                out.push_str(prefix);
                out.push_str(v)
            }
        }
        validate(&out)?;
        Ok(out)
    }
}
fn validate(text: &str) -> Result<(), String> {
    if text.len() > TEMPLATE_LIMIT {
        return Err("助手预览限 128 KiB，请直接编辑草稿".into());
    }
    if text.contains('\0') || text.trim().is_empty() {
        return Err("提交说明为空或含 NUL 字节".into());
    }
    Ok(())
}
fn load_template(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path).map_err(|_| "无法读取所选文件")?;
    if !meta.is_file() || meta.len() > TEMPLATE_LIMIT as u64 {
        return Err("请选择不超过 128 KiB 的普通文本文件".into());
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(TEMPLATE_LIMIT as u64 + 1).read_to_end(&mut buf))
        .map_err(|_| "无法读取模板内容")?;
    if buf.len() > TEMPLATE_LIMIT {
        return Err("模板超过 128 KiB".into());
    }
    let data = std::str::from_utf8(buf.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&buf))
        .map_err(|_| "请选择 UTF-8 编码的文本文件")?;
    validate(data)?;
    Ok(data.replace("\r\n", "\n").replace('\r', "\n"))
}
struct SavedMessage {
    label: String,
    text: String,
}
pub(super) struct Composer {
    mode: Mode,
    initial: Message,
    pending_close: Option<PendingClose>,
    fields: [Entity<TextInput>; 5],
    kind: usize,
    important: bool,
    choices: Vec<SavedMessage>,
    selected: usize,
    error: String,
    _watch: Vec<Subscription>,
    scroll: ScrollHandle,
}
struct PendingClose {
    key: ReviewKey,
    focus: usize,
    draft: Message,
}

#[derive(Clone, Copy)]
enum CloseChoice {
    Resume,
    Keep,
    Discard,
}

impl PendingClose {
    fn new(exiting: bool, focus: usize, draft: Message) -> Self {
        Self {
            key: ReviewKey::new(exiting),
            focus,
            draft,
        }
    }

    fn take(
        slot: &mut Option<Self>,
        shown: ReviewKey,
        choice: CloseChoice,
        live: Message,
    ) -> Option<Self> {
        let pending = slot.as_mut().filter(|p| p.key == shown)?;
        // Returning to the editor preserves all current fields. A late
        // edit must prevent discard/replace, but not trap Escape here.
        if !matches!(choice, CloseChoice::Resume) && pending.draft != live {
            pending.key = ReviewKey::new(shown.exiting);
            pending.draft = live;
            return None;
        }
        slot.take()
    }
}
impl Composer {
    fn snapshot(&self, cx: &App) -> Message {
        let [scope, title, body, breaking, issue] =
            std::array::from_fn(|i| self.fields[i].read(cx).content.to_string());
        Message {
            kind: self.kind,
            scope,
            title,
            body,
            breaking,
            issue,
            important: self.important,
        }
    }
    fn composing(&self, cx: &App) -> bool {
        self.fields.iter().any(|f| f.read(cx).is_composing())
    }
    fn preview(&self, cx: &App) -> Result<String, String> {
        if self.mode != Mode::Conventional {
            return self
                .choices
                .get(self.selected)
                .map(|v| v.text.clone())
                .ok_or_else(|| "当前标签尚无已加载的历史消息".into());
        }
        self.snapshot(cx).format()
    }
}
impl Shell {
    fn edit_commit(&mut self, mode: Mode, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.page != Some(Commit)
            || self.actions.busy
            || self.actions.copy_open()
            || self.actions.input.read(cx).is_composing()
        {
            return;
        }
        let initial = Message::parse(&self.actions.input.read(cx).content);
        let mut choices = vec![];
        match mode {
            Mode::Conventional => {}
            Mode::Templates => {
                choices.extend(TEMPLATES.into_iter().map(|(name, text)| SavedMessage {
                    label: name.into(),
                    text: text.into(),
                }))
            }
            Mode::History => {
                let Some(t) = self.tabs.get(self.active) else {
                    return;
                };
                for r in t.history.commits.iter().take(40) {
                    if r.subject.len() + r.body.len() > TEMPLATE_LIMIT - 2 {
                        continue;
                    }
                    let text = if r.body.trim().is_empty() {
                        r.subject.clone()
                    } else {
                        format!("{}\n\n{}", r.subject, r.body.trim_end_matches('\n'))
                    };
                    if validate(&text).is_ok() {
                        choices.push(SavedMessage {
                            label: format!("{}   {}", short(&r.id), r.subject),
                            text,
                        })
                    }
                }
            }
        }
        let fields = [
            TextInput::prefilled("范围，例如 ui 或 parser", &initial.scope, 1, cx),
            TextInput::prefilled("简短描述本次变更", &initial.title, 1, cx),
            TextInput::prefilled("正文（可选）", &initial.body, 3, cx),
            TextInput::prefilled("破坏性变更（可选）", "", 1, cx),
            TextInput::prefilled("关闭的议题，例如 #123", "", 1, cx),
        ];
        let watch = fields
            .iter()
            .map(|f| {
                cx.observe(f, |s, _, cx| {
                    if let Some(d) = s.actions.composer.as_mut() {
                        d.error.clear();
                        cx.notify()
                    }
                })
            })
            .collect();
        let focus = if mode == Mode::Conventional {
            fields[1].focus_handle(cx)
        } else {
            self.focus.clone()
        };
        self.actions.composer = Some(Composer {
            mode,
            fields,
            kind: initial.kind,
            important: initial.important,
            initial,
            pending_close: None,
            choices,
            selected: 0,
            error: String::new(),
            _watch: watch,
            scroll: Default::default(),
        });
        focus.focus(w, cx);
        cx.notify()
    }

    fn pick_template(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self
            .actions
            .composer
            .as_ref()
            .filter(|d| d.mode == Mode::Templates)
        else {
            return;
        };
        let owner = d.fields[0].clone();
        let file = rfd::AsyncFileDialog::new()
            .set_title("选择 UTF-8 提交模板")
            .pick_file();
        cx.spawn_in(w, async move |this, cx| {
            let Some(chosen) = file.await else { return };
            let path = chosen.path().to_path_buf();
            let res = cx
                .background_executor()
                .spawn(async move { load_template(&path) })
                .await;
            let _ = this.update_in(cx, |s, _, cx| {
                let Some(d) = s
                    .actions
                    .composer
                    .as_mut()
                    .filter(|d| d.fields[0] == owner && d.mode == Mode::Templates)
                else {
                    return;
                };
                match res {
                    Ok(text) => {
                        d.error.clear();
                        d.choices.truncate(TEMPLATES.len());
                        d.selected = d.choices.len();
                        d.choices.push(SavedMessage {
                            label: "已选文件".into(),
                            text,
                        });
                    }
                    Err(e) => d.error = e,
                }
                cx.notify()
            });
        })
        .detach()
    }

    // This prompt is independent of the main commit draft: users can have
    // unsaved body text before a syntactically valid title even exists.
    pub(crate) fn guard_composer(
        &mut self,
        exiting: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        #[cfg(windows)]
        if self.actions.copy_open() {
            return self.guard_commit_copy(w, cx);
        }
        let Some(editor) = self.actions.composer.as_mut() else {
            return false;
        };
        if let Some(pending) = &mut editor.pending_close {
            pending.key.request_exit(exiting);
            cx.notify();
            return true;
        }
        if editor.composing(cx) {
            return true;
        }
        if editor.mode != Mode::Conventional {
            return false;
        }
        let draft = editor.snapshot(cx);
        if draft == editor.initial {
            return false;
        }
        let focus = editor
            .fields
            .iter()
            .position(|f| f.focus_handle(cx).is_focused(w))
            .unwrap_or(1);
        editor.pending_close = Some(PendingClose::new(exiting, focus, draft));
        self.input_menu = None;
        self.focus.focus(w, cx);
        trace(self.startup, "composer-close-guard");
        cx.notify();
        true
    }
    fn finish_composer_prompt(
        &mut self,
        shown: ReviewKey,
        choice: CloseChoice,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.actions.composer.as_mut() else {
            return;
        };
        if editor.composing(cx) || self.actions.busy {
            return;
        }
        let live = editor.snapshot(cx);
        let Some(pending) = PendingClose::take(&mut editor.pending_close, shown, choice, live)
        else {
            cx.notify();
            return;
        };
        match choice {
            CloseChoice::Resume => {
                editor.fields[pending.focus].focus_handle(cx).focus(w, cx);
                cx.notify();
            }
            CloseChoice::Keep => self.close_composer(true, w, cx),
            CloseChoice::Discard => {
                self.actions.composer = None;
                self.actions.input.focus_handle(cx).focus(w, cx);
                trace(self.startup, "composer-discard");
                if pending.key.exiting && self.allow_close(w, cx) {
                    w.remove_window()
                } else {
                    cx.notify()
                }
            }
        }
    }
    fn close_composer(&mut self, apply: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !apply && self.guard_composer(false, w, cx) {
            return;
        }
        let Some(editor) = self.actions.composer.as_mut() else {
            return;
        };
        if editor.composing(cx) || self.actions.busy || editor.pending_close.is_some() {
            return;
        }
        if apply {
            match editor.preview(cx) {
                Ok(text) => {
                    self.actions
                        .input
                        .update(cx, |e, cx| e.replace_draft(&text, w, cx));
                    trace(self.startup, "commit-draft-updated");
                }
                Err(e) => {
                    editor.error = e;
                    cx.notify();
                    return;
                }
            }
        }
        self.actions.composer = None;
        self.actions.input.focus_handle(cx).focus(w, cx);
        cx.notify()
    }
    pub(crate) fn composer_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = &mut self.actions.composer else {
            return false;
        };
        if d.composing(cx) || ev.is_held {
            return true;
        }
        let k = &ev.keystroke;
        if let Some(shown) = d.pending_close.as_ref().map(|p| p.key) {
            if k.key == "escape" {
                self.finish_composer_prompt(shown, CloseChoice::Resume, w, cx)
            }
            return true;
        }
        match k.key.as_str() {
            "escape" => self.close_composer(false, w, cx),
            "enter" if k.modifiers.control => self.close_composer(true, w, cx),
            "tab" if d.mode == Mode::Conventional => {
                let len = d.fields.len();
                let old = d
                    .fields
                    .iter()
                    .position(|f| f.focus_handle(cx).is_focused(w));
                let i = if k.modifiers.shift {
                    (old.unwrap_or(0) + len - 1) % len
                } else {
                    old.map_or(0, |n| (n + 1) % len)
                };
                d.fields[i].focus_handle(cx).focus(w, cx)
            }
            "up" | "down" if d.mode != Mode::Conventional && !d.choices.is_empty() => {
                d.selected = if k.key == "up" {
                    d.selected.saturating_sub(1)
                } else {
                    (d.selected + 1).min(d.choices.len() - 1)
                };
                d.scroll.scroll_to_item(d.selected);
                d.error.clear();
                cx.notify()
            }
            _ => {}
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::{CloseChoice::*, Message, PendingClose, load_template};

    #[test]
    fn a_plain_discard_press_cannot_be_released_as_exit() {
        let draft = Message::parse("draft");
        let mut slot = Some(PendingClose::new(false, 2, draft.clone()));
        let pending = slot.as_mut().unwrap();
        let cancel = pending.key;
        pending.key.request_exit(true);
        let exit = pending.key;
        assert_ne!(cancel.element(), exit.element());
        assert!(PendingClose::take(&mut slot, cancel, Discard, draft.clone()).is_none());
        slot.as_mut().unwrap().key.request_exit(true);
        let active = PendingClose::take(&mut slot, exit, Discard, draft.clone()).unwrap();
        assert!(active.key.exiting && active.focus == 2);
        assert!(PendingClose::take(&mut slot, exit, Discard, draft).is_none());
    }

    #[test]
    fn reopening_and_changed_incomplete_fields_require_their_own_review() {
        let initial = Message::default();
        let old = PendingClose::new(false, 1, initial.clone()).key;
        let mut slot = Some(PendingClose::new(false, 1, initial.clone()));
        let shown = slot.as_ref().unwrap().key;
        assert!(PendingClose::take(&mut slot, old, Keep, initial).is_none());
        let late = Message {
            body: "partially typed".into(),
            ..Message::default()
        };
        assert!(PendingClose::take(&mut slot, shown, Keep, late.clone()).is_none());
        let refreshed = slot.as_ref().unwrap().key;
        assert_ne!(shown.element(), refreshed.element());
        assert!(PendingClose::take(&mut slot, shown, Discard, late.clone()).is_none());
        let approved = PendingClose::take(&mut slot, refreshed, Discard, late.clone()).unwrap();
        assert!(!approved.key.exiting && approved.draft == late);
    }

    #[test]
    fn escape_resumes_only_the_current_editor_even_after_a_late_edit() {
        let old = PendingClose::new(true, 2, Message::default()).key;
        let mut slot = Some(PendingClose::new(true, 3, Message::default()));
        let shown = slot.as_ref().unwrap().key;
        let late = Message::parse("latest");
        assert!(PendingClose::take(&mut slot, old, Resume, late.clone()).is_none());
        assert_eq!(
            PendingClose::take(&mut slot, shown, Resume, late)
                .unwrap()
                .focus,
            3
        );
        assert!(slot.is_none());
    }
    #[test]
    fn conventional_preview_preserves_existing_content_and_separates_footers() {
        let mut m = Message::parse("fix(ui): 拖放修复\n\n原因\n详情");
        assert_eq!(m.format().unwrap(), "fix(ui): 拖放修复\n\n原因\n详情");
        m.breaking = "调整兼容参数".into();
        m.issue = "#117".into();
        assert_eq!(
            m.format().unwrap(),
            "fix(ui)!: 拖放修复\n\n原因\n详情\n\nBREAKING CHANGE: 调整兼容参数\n\nClosed #117"
        );
        m.scope = "a)".into();
        assert!(m.format().is_err());
        assert!(Message::default().format().is_err());
    }
    #[test]
    fn manual_templates_require_exact_utf8_and_do_not_interpret_directives() {
        let path = std::env::temp_dir().join(format!("sg-message-template-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let file = path.join("模板.txt");
        std::fs::write(&file, b"\xef\xbb\xbf{branch}\r\n# raw").unwrap();
        assert_eq!(load_template(&file).unwrap(), "{branch}\n# raw");
        for value in [vec![0xff], vec![0], vec![b'A'; 131073]] {
            std::fs::write(&file, value).unwrap();
            assert!(load_template(&file).is_err());
        }
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(path).unwrap();
    }
}
