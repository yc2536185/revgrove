//! A completed block draft and its optional full-file revision. Keep the
//! unedited draft so Escape / undo never reconstructs it from visual rows.
use super::*;
use revgrove_operations::sequence::EditableResult;

pub(super) struct Complete {
    initial: Arc<Text>,
    source: Result<EditableResult, String>,
    manual: Option<(Arc<str>, Arc<Text>)>,
}

impl Complete {
    pub(super) fn prepare(model: &ConflictBlocks, choices: &[BlockChoice]) -> Result<Self, String> {
        let raw = model.resolved_bytes(choices).map_err(|e| e.to_string())?;
        let source = if raw.len() <= MAX_EDIT_BYTES {
            model.editable_result(choices).map_err(|e| e.to_string())
        } else {
            Err("整份结果超过 64 KiB，请保留逐块结果或使用外部编辑器".into())
        };
        let content = String::from_utf8(raw).map_err(|_| "合并结果含无效 UTF-8".to_string())?;
        Ok(Self {
            initial: Arc::new(Text::new(content, 96)),
            source,
            manual: None,
        })
    }
    pub(super) fn preview(&self) -> Arc<Text> {
        self.manual
            .as_ref()
            .map_or_else(|| self.initial.clone(), |(_, preview)| preview.clone())
    }
    pub(super) fn edited(&self) -> Option<Arc<str>> {
        self.manual.as_ref().map(|(text, _)| text.clone())
    }
    pub(super) fn blocked(&self) -> Option<&str> {
        self.source.as_ref().err().map(String::as_str)
    }
    pub(super) fn format(&self) -> String {
        match &self.source {
            Ok(source) => format!(
                "{} · {}",
                if source.has_bom() {
                    "UTF-8 BOM"
                } else {
                    "UTF-8"
                },
                if source.line_ending() == "\r\n" {
                    "CRLF"
                } else {
                    "LF"
                }
            ),
            Err(_) => "仅支持原始片段".into(),
        }
    }
    pub(super) fn restore(&mut self) -> bool {
        self.manual.take().is_some()
    }
    fn keep(&mut self, text: &str) -> Result<(), String> {
        let source = self.source.as_ref().map_err(Clone::clone)?;
        let bytes = source.encode(text).map_err(|e| e.to_string())?;
        if bytes == self.initial.text.as_bytes() {
            self.manual = None;
        } else {
            let raw = String::from_utf8(bytes).map_err(|_| "合并结果含无效 UTF-8".to_owned())?;
            self.manual = Some((text.into(), Arc::new(Text::new(raw, 96))));
        }
        Ok(())
    }
}

impl Shell {
    pub(super) fn edit_complete(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(d) = self.active_blocks() else {
            return;
        };
        if d.editor.is_some() || d.waiting.is_some() || d.remaining() != 0 {
            return;
        }
        let Some(result) = &d.result else { return };
        let Ok(source) = &result.source else { return };
        let text = result
            .manual
            .as_ref()
            .map_or(source.text(), |(current, _)| current.as_ref());
        let editor = TextInput::prefilled("在此编辑整份合并结果", text, 8, cx);
        if editor.read(cx).content.as_ref() != text {
            d.problem = "编辑框无法无损加载当前内容，仍保留原始逐块结果。".into();
            cx.notify();
            return;
        }
        d.problem.clear();
        d.editor = Some(editor.clone());
        editor.focus_handle(cx).focus(w, cx);
        trace(self.startup, "conflict-result-edit");
        cx.notify();
    }

    pub(super) fn keep_complete(&mut self, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.readonly || self.actions.busy {
            return;
        }
        let Some(d) = self.active_blocks() else {
            return;
        };
        if d.editor.is_none() || d.waiting.is_some() {
            return;
        }
        let Some(result) = d.result.as_mut() else {
            return;
        };
        match result.keep(text) {
            Err(error) => {
                d.problem = error;
                trace(self.startup, "conflict-result-rejected");
            }
            Ok(()) => {
                d.problem.clear();
                d.editor = None;
                d.shift = 0.;
                d.text_scroll = UniformListScrollHandle::new();
                self.focus.focus(w, cx);
                trace(self.startup, "conflict-result-preview");
            }
        }
        cx.notify();
    }
}
