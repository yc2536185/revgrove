//! Local object navigation and explicit hosted-link copying. Never pass
//! a raw remote or generated URL to the shell, activity log or layout IDs.
use super::*;
use revgrove_git::{CancelToken, HostedLinks};
use std::{ops::Range, rc::Rc};

#[derive(Default)]
pub(super) struct MessagePointer {
    hovered: bool,
    pressed: Option<usize>,
}

impl MessagePointer {
    fn release(&mut self, at: Option<usize>) -> Option<usize> {
        self.pressed.take().filter(|&i| Some(i) == at)
    }
}

fn pointer(s: &mut Shell, owner: worker::Key) -> Option<&mut MessagePointer> {
    s.tabs
        .get_mut(s.active)
        .filter(|t| t.key(Scope::Metadata) == owner)
        .map(|t| &mut t.metadata.pointer)
}

// Candidate highlighting is local string processing only. Do not interpret
// Git revision operators, option-like strings, path fragments or issue numbers.
fn local_ranges(message: &str, end: usize, oid_len: usize) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let bytes = message.as_bytes();
    let mut i = 0;
    while i < end && spans.len() < 64 {
        if !bytes[i].is_ascii_hexdigit() {
            i += 1;
            continue;
        }
        let begin = i;
        while i < end && bytes[i].is_ascii_hexdigit() {
            i += 1;
        }
        if !history::id_candidate(&message[begin..i], oid_len) {
            continue;
        }
        let before = message[..begin].chars().next_back();
        let mut rest = message[i..].chars();
        let after = rest.next();
        let sentence_end = after == Some('.') && rest.next().is_none_or(char::is_whitespace);
        if before.is_some_and(|c| !c.is_whitespace() && !"([<{（【，、。；：'\"".contains(c))
            || (!sentence_end
                && after.is_some_and(|c| {
                    !c.is_whitespace() && !")]>}）】，、。；：,;!?！？”'\"".contains(c)
                }))
        {
            continue;
        }
        spans.push(begin..i);
    }
    spans
}

pub(super) fn local_message(
    t: &Tab,
    info: &CommitDetails,
    message: &str,
    end: usize,
    p: Colors,
    cx: &Context<Shell>,
) -> AnyElement {
    let ranges = local_ranges(message, end, info.oid.len());
    let shown = message[..end].to_owned();
    if ranges.is_empty() {
        return div().child(shown).into_any_element();
    }
    let style = HighlightStyle {
        color: Some(rgb(p.accent).into()),
        underline: Some(UnderlineStyle {
            color: Some(rgb(p.accent).into()),
            thickness: px(1.),
            wavy: false,
        }),
        ..Default::default()
    };
    let ids = ranges
        .iter()
        .map(|span| shown[span.clone()].to_owned())
        .collect::<Vec<_>>();
    let styled = StyledText::new(shown).with_highlights(ranges.iter().cloned().map(|r| (r, style)));
    let owner = t.key(Scope::Metadata);
    // InteractiveText registers mouse-up only after another frame, and
    // accepts secondary buttons. Div's primary click handles a quick press
    // and release in the same frame. Hit-test against each frame's actual
    // UTF-8 layout, so dragging / scrolling to another ID cannot follow it.
    let layout = styled.layout().clone();
    let hit = Rc::new(move |position| {
        let index = layout.index_for_position(position).ok()?;
        ranges.iter().position(|span| span.contains(&index))
    });
    let press = hit.clone();
    let hover = hit.clone();
    let marker: ElementId = "commit-message-links".into();
    probe::instrument(div().id(marker.clone()), &marker)
        .w_full()
        .child(styled)
        .when(t.metadata.pointer.hovered, |d| d.cursor_pointer())
        .on_hover(cx.listener(move |s, over: &bool, _, cx| {
            if !*over
                && let Some(state) = pointer(s, owner)
                && std::mem::take(&mut state.hovered)
            {
                cx.notify();
            }
        }))
        .on_mouse_move(cx.listener(move |s, ev: &MouseMoveEvent, _, cx| {
            if let Some(state) = pointer(s, owner) {
                let over = hover(ev.position).is_some();
                if over != state.hovered {
                    state.hovered = over;
                    cx.notify();
                }
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, ev: &MouseDownEvent, _, _| {
                if let Some(state) = pointer(s, owner) {
                    state.pressed = press(ev.position);
                }
            }),
        )
        .on_click(cx.listener(move |s, ev: &ClickEvent, w, cx| {
            let at = match ev {
                ClickEvent::Mouse(mouse)
                    if mouse.down.button == MouseButton::Left
                        && mouse.up.button == MouseButton::Left =>
                {
                    pointer(s, owner).and_then(|state| state.release(hit(mouse.up.position)))
                }
                ClickEvent::Touch(tap) if !tap.long_press => hit(tap.position),
                _ => None,
            };
            if let Some(id) = at.and_then(|i| ids.get(i)) {
                s.locate_local_id(owner, id.clone(), w, cx)
            }
        }))
        .into_any_element()
}

pub(super) struct Preview {
    cancel: CancelToken,
    projects: Option<Result<Vec<HostedLinks>, ()>>,
    selected: usize,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Shell {
    pub(super) fn preview_links(&mut self, oid: &str, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(repo) = t.repo.clone() else {
            return;
        };
        let Some(info) = t.details().filter(|info| info.oid == oid) else {
            return;
        };
        let message = info.message[..info
            .message
            .floor_char_boundary(info.message.len().min(32 * 1024))]
            .to_owned();
        let oid = oid.to_owned();
        let tab = t.id;
        let cancel = CancelToken::new();
        t.metadata.links = Some(Preview {
            cancel: cancel.clone(),
            projects: None,
            selected: 0,
        });
        cx.spawn(async move |this, cx| {
            let worker = cancel.clone();
            let id = oid.clone();
            let links = cx
                .background_executor()
                .spawn(async move { repo.hosted_links(&id, &message, &worker).map_err(|_| ()) })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if let Some(t) = s
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == tab && t.metadata.id == oid)
                    && let Some(p) = &mut t.metadata.links
                    && !cancel.is_cancelled()
                {
                    p.projects = Some(links);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn next_project(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = self
            .tabs
            .get_mut(self.active)
            .and_then(|t| t.metadata.links.as_mut())
        else {
            return;
        };
        if let Some(Ok(projects)) = &preview.projects
            && !projects.is_empty()
        {
            preview.selected = (preview.selected + 1) % projects.len();
            cx.notify();
        }
    }
}

fn link_row(
    id: impl Into<ElementId>,
    label: &str,
    url: &str,
    p: Colors,
    cx: &Context<Shell>,
) -> Div {
    row()
        .w_full()
        .h(px(34.))
        .flex_shrink_0()
        .gap_2()
        .child(cut().w(px(130.)).child(label.to_string()))
        .child(
            cut()
                .flex_1()
                .font_family("Consolas")
                .text_color(rgb(p.accent))
                .child(url.to_owned()),
        )
        .child(copy_button(id, url.to_owned(), "复制链接", p, cx).tooltip(tip(url.to_owned(), p)))
}

impl Preview {
    pub(super) fn view(&self, p: Colors, cx: &Context<Shell>) -> Div {
        let mut header = bar(p)
            .h(px(42.))
            .gap_2()
            .child(
                btn("hosted-back", p, false)
                    .child("返回详情")
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(t) = s.tabs.get_mut(s.active) {
                            t.metadata.links = None;
                            cx.notify();
                        }
                    })),
            )
            .child("托管链接")
            .child(badge(p, "本地预览"));
        let mut body = col().flex_1().min_w_0().min_h_0().bg(rgb(p.bg));
        let items = match &self.projects {
            None => {
                return body
                    .child(header)
                    .child(div().p_3().child("正在读取仓库内的远程配置…"));
            }
            Some(Err(())) => {
                return body.child(header).child(
                    div()
                        .p_3()
                        .text_color(rgb(p.red))
                        .child("无法读取本地配置，请关闭并重试。"),
                );
            }
            Some(Ok(items)) => items,
        };
        let Some(project) = items.get(self.selected) else {
            return body.child(header).child(div().p_3().child(
                "未找到支持的项目地址。仅接受明确的 github.com 和 gitlab.com 项目地址，跳过含凭据、查询参数或片段的地址。"));
        };
        header = header
            .child(cut().flex_1().child(project.project.clone()))
            .when(items.len() > 1, |h| {
                h.child(
                    btn("hosted-next", p, false)
                        .child(format!("切换项目 {}/{}", self.selected + 1, items.len()))
                        .on_click(cx.listener(|s, _, _, cx| s.next_project(cx))),
                )
            });
        body = body.child(header);
        let mut details =
            col()
                .id(("hosted-list", self.selected))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .gap_1()
                .child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(
                    "根据本地抓取地址生成。未检查远程分支或议题是否存在。复制按钮只复制地址。",
                ))
                .child(link_row("hosted-commit", "此提交", &project.commit, p, cx));
        if let Some(request) = &project.request {
            details = details.child(link_row(
                "hosted-request",
                "当前分支合并请求",
                request,
                p,
                cx,
            ));
        } else {
            details = details.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("没有可用于创建合并请求的当前分支。"),
            );
        }
        if project.issues.is_empty() {
            details = details.child(
                div()
                    .text_color(rgb(p.dim))
                    .child("提交说明中未识别到本项目的议题编号。"),
            );
        }
        for (index, (label, address)) in project.issues.iter().enumerate() {
            details = details.child(link_row(("hosted-issue", index), label, address, p, cx));
        }
        body.child(details)
    }
}

#[cfg(test)]
mod local_tests {
    use super::{MessagePointer, local_ranges};
    #[test]
    fn primary_click_must_end_on_the_same_token_where_it_started() {
        let mut pointer = MessagePointer::default();
        assert_eq!(pointer.release(Some(0)), None);
        pointer.pressed = Some(0);
        assert_eq!(pointer.release(Some(1)), None);
        assert_eq!(pointer.release(Some(0)), None);
        pointer.pressed = Some(1);
        assert_eq!(pointer.release(Some(1)), Some(1));
    }
    #[test]
    fn message_link_bounds_are_whole_utf8_tokens_and_never_truncated() {
        let message = "引用：abcdef1，(AABBccdd) #1234567 xyz1234567 /abcdef0123 --abcdef01 abcdef0^2 refs/abc12345";
        let parts = local_ranges(message, message.len(), 40)
            .into_iter()
            .map(|span| &message[span])
            .collect::<Vec<_>>();
        assert_eq!(parts, ["abcdef1", "AABBccdd"]);
        assert!(local_ranges("0123456789", 8, 40).is_empty());
        let many = "abcdeff ".repeat(90);
        assert_eq!(local_ranges(&many, many.len(), 40).len(), 64);
    }
}
