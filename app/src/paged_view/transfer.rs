//! Re-read a bounded range in the background. The completion must still
//! belong to this visit, file request, sheet and selection before publishing.
use super::*;

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum Purpose {
    Check,
    Content,
    Offset,
}

pub(super) fn copy_key(event: &KeyDownEvent) -> bool {
    let k = &event.keystroke;
    let m = k.modifiers;
    m.control
        && !m.alt
        && !m.shift
        && !m.platform
        && !m.function
        && matches!(k.key.as_str(), "c" | "insert")
        && !event.is_held
        && !event.prefer_character_input
}

impl State {
    pub(super) fn transfer_buttons(
        &self,
        mut footer: Div,
        owner: &Owner,
        mark: Mark,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Div {
        for (action, id, label, hint) in [
            (
                Purpose::Check,
                "byte-check",
                "核对",
                "复核原始字节并预览，不改剪贴板",
            ),
            (
                Purpose::Content,
                "byte-copy",
                "复制内容",
                "复制完整选区或命中   Ctrl+C / Ctrl+Insert",
            ),
            (
                Purpose::Offset,
                "byte-offset",
                "复制偏移",
                "复制起始字节地址，可粘贴到 Ctrl+G",
            ),
        ] {
            if mark.address_only() && action == Purpose::Content {
                continue;
            }
            let displayed = mark.clone();
            let sheet = Arc::downgrade(&self.loaded.sheet);
            footer = footer.child(
                btn(id, p, false)
                    .px_1()
                    .child(label)
                    .tooltip(tip(format!("{hint}\n{}", mark.label()), p))
                    .on_click(owner.click(cx, move |s, _, w, cx| {
                        let Some(v) = &s.tabs[s.active].paged else {
                            return;
                        };
                        if std::ptr::eq(sheet.as_ptr(), v.loaded.sheet.as_ref())
                            && v.mark().as_ref() == Some(&displayed)
                        {
                            s.transfer_bytes(action, w, cx);
                        }
                    })),
            );
        }
        footer
    }
}

struct Snapshot {
    key: worker::Key,
    visited: u64,
    view: View,
    sheet: Arc<Sheet>,
    mark: Mark,
}

impl Snapshot {
    fn visible(&self, tab: &Tab) -> bool {
        tab.key(Scope::File) == self.key
            && tab.visited == self.visited
            && tab.inspecting.is_none()
            && !tab.history_popup_open()
            && !(tab.detail_open && !tab.show_local && !tab.demo && tab.selected.is_some())
            && tab.paged.as_ref().is_some_and(|v| {
                v.view == self.view
                    && Arc::ptr_eq(&self.sheet, &v.loaded.sheet)
                    && v.mark().as_ref() == Some(&self.mark)
            })
    }
}

impl Shell {
    pub(super) fn transfer_bytes(
        &mut self,
        purpose: Purpose,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overview || !self.can_open() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(view) = &tab.paged else { return };
        if view.pending.is_some()
            || view.input.as_ref().is_some_and(|i| {
                let field = i.read(cx);
                field.is_composing() || field.content != view.input_text
            })
        {
            return;
        }
        let Some(mark) = view.mark() else {
            self.notice = "请单击选行或搜索内容后再复制".into();
            cx.notify();
            return;
        };
        if purpose == Purpose::Content && mark.address_only() {
            self.notice = "当前位置仅标出一个字节，可复制偏移或单击选行".into();
            cx.notify();
            return;
        }
        let snapshot = Snapshot {
            key: tab.key(Scope::File),
            visited: tab.visited,
            view: view.view,
            sheet: view.loaded.sheet.clone(),
            mark: mark.clone(),
        };
        if !snapshot.visible(tab) {
            return;
        }
        let source = view.loaded.source.clone();
        let sheet = snapshot.sheet.clone();
        let token = self.tabs[self.active]
            .paged
            .as_mut()
            .unwrap()
            .begin_transfer();
        let cancel = token.clone();
        self.focus.focus(w, cx);
        let task = cx
            .background_executor()
            .spawn(async move { mark.read(&source, &sheet, purpose == Purpose::Offset, &cancel) });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                let allowed = !s.overview && s.can_open() && s.focus.is_focused(w)
                    && (purpose == Purpose::Check || w.is_window_active())
                    && s.tabs.get(s.active).is_some_and(|tab| snapshot.visible(tab));
                let Some(view) = s.tabs.iter_mut().find(|t| t.id == snapshot.key.0)
                    .and_then(|t| t.paged.as_mut()) else { return };
                if !view.finish(&token) { return; }
                cx.notify();
                if !allowed || view.input.as_ref().is_some_and(|i| {
                    let field = i.read(cx);
                    field.is_composing() || field.content != view.input_text
                }) { return; }
                match result {
                    Err(e) => {
                        view.error = e.to_string();
                        trace(s.startup, "byte-check-error");
                    }
                    Ok(text) if purpose == Purpose::Check => {
                        let mut sample: String = text.chars().take(64).collect();
                        if sample.len() < text.len() { sample.push('…'); }
                        view.checked = Some(format!("已核对 {} · {sample:?}", snapshot.mark.label()));
                        trace(s.startup, "byte-checked");
                        #[cfg(feature = "ui-diagnostics")]
                        if std::env::var_os("REVGROVE_DIAGNOSTICS_DIR").is_some() {
                            let check = text.bytes().fold(0u32, |sum, b| {
                                sum.wrapping_mul(131).wrapping_add(u32::from(b))
                            });
                            trace(s.startup, &format!(
                                "byte-checked side={} offset={} length={} utf8={} check={check}",
                                snapshot.mark.side, snapshot.mark.address(),
                                snapshot.mark.bytes.end - snapshot.mark.bytes.start, text.len()
                            ));
                        }
                    }
                    Ok(text) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        s.notice = if purpose == Purpose::Offset {
                            format!("已复制起始偏移 {}", snapshot.mark.address())
                        } else {
                            format!("已复制 {}", snapshot.mark.label())
                        };
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, BytePage, Format, Loaded, Scope, Sheet, Snapshot, Sources, State, Tab, View, copy_key,
    };
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    #[test]
    fn copy_shortcuts_exclude_altgr_shift_and_repeat_keys() {
        for name in ["c", "insert"] {
            let mut event = KeyDownEvent {
                keystroke: Keystroke {
                    key: name.into(),
                    key_char: None,
                    modifiers: Modifiers {
                        control: true,
                        ..Default::default()
                    },
                },
                is_held: false,
                prefer_character_input: false,
            };
            assert!(copy_key(&event));
            event.is_held = true;
            assert!(!copy_key(&event));
            event.is_held = false;
            event.keystroke.modifiers.shift = true;
            assert!(!copy_key(&event));
            event.keystroke.modifiers.shift = false;
            event.keystroke.modifiers.alt = true;
            assert!(!copy_key(&event));
        }
    }

    #[test]
    fn returning_to_a_tab_or_replacing_the_page_never_publishes_a_prior_copy() {
        let state = State::new(Loaded {
            source: Arc::new(Sources {
                sides: [None, None],
                max: 32,
                label: "",
                read_only: true,
                pointer: None,
            }),
            sheet: Arc::new(Sheet {
                page: 0,
                format: Format::Hex,
                sides: [None, BytePage::new(Format::Hex, 0, vec![2; 32], true, 8)],
                hit: None,
            }),
        });
        let mut tab = Tab {
            id: 17,
            visited: 2,
            paged: Some(state),
            ..Default::default()
        };
        let v = tab.paged.as_mut().unwrap();
        assert!(v.pick_row(1, 0, false));
        let token = v.begin_transfer();
        let snapshot = Snapshot {
            key: tab.key(Scope::File),
            visited: tab.visited,
            view: View::New,
            sheet: tab.paged.as_ref().unwrap().loaded.sheet.clone(),
            mark: tab.paged.as_ref().unwrap().mark().unwrap(),
        };
        assert!(snapshot.visible(&tab));
        tab.visited += 1;
        assert!(!snapshot.visible(&tab));
        tab.visited -= 1;
        let v = tab.paged.as_mut().unwrap();
        let second = v.begin_transfer();
        assert!(token.is_cancelled());
        assert!(!v.finish(&token));
        assert!(v.finish(&second));
        v.loaded.sheet = Arc::new((*v.loaded.sheet).clone());
        assert!(!snapshot.visible(&tab));
        tab.clear_patch();
        assert!(!snapshot.visible(&tab));
    }
}
