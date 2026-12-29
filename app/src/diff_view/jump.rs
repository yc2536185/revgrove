//! A jump has its own temporary scroll handle. The normal viewport, source
//! cursor, find projection and selection remain authoritative until Enter.
use super::*;
use std::sync::Weak;

const FLASH: Duration = Duration::from_millis(800);

// Called after the Ctrl+G chord and the active IME session were checked.
pub(super) fn initial_press(event: &KeyDownEvent) -> bool {
    !event.is_held && !event.prefer_character_input && event.keystroke.key_char.is_none()
}

#[derive(Clone)]
struct Owner {
    key: worker::Key,
    visited: u64,
    doc: Weak<DiffDocument>,
}

impl Owner {
    fn read(t: &Tab) -> Option<Self> {
        Some(Self {
            key: t.key(Scope::File),
            visited: t.visited,
            doc: Arc::downgrade(t.patch.as_ref()?),
        })
    }

    fn matches(&self, t: &Tab) -> bool {
        self.key == t.key(Scope::File)
            && self.visited == t.visited
            && t.patch
                .as_ref()
                .is_some_and(|doc| std::ptr::eq(self.doc.as_ptr(), doc.as_ref()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Target {
    index: usize,
    side: Side,
}

impl Target {
    fn parse(input: &str, doc: &DiffDocument) -> Option<Self> {
        let (index, side) = parse_location(input, doc)?;
        Some(Self { index, side })
    }

    fn paints(self, index: usize, side: Side) -> bool {
        self.index == index
            && (side == Side::Unified || self.side == Side::Unified || self.side == side)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Feedback {
    Empty,
    Invalid,
    Waiting,
    Visible,
    Header,
    Folded,
    Filtered,
}

impl Feedback {
    fn message(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::Invalid => "此行不在当前差异中",
            Self::Waiting => "正在排版…",
            Self::Visible => "Enter 定位 · Esc 返回",
            Self::Header => "补丁头已隐藏，Enter 显示",
            Self::Folded => "此行已折叠，Enter 展开",
            Self::Filtered => "此行在筛选外，Enter 显示",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Empty => "jump-empty",
            Self::Invalid => "jump-invalid",
            Self::Waiting => "jump-waiting",
            Self::Visible => "jump-preview",
            Self::Header => "jump-header",
            Self::Folded => "jump-folded",
            Self::Filtered => "jump-filtered",
        }
    }
}

pub(super) struct Session {
    owner: Owner,
    previous: Panel,
    last: Option<SharedString>,
    feedback: Feedback,
    excerpt: String,
    // Keep wheel and scrollbar input isolated even when the target is
    // missing, hidden, composing or waiting for a new projection.
    idle: UniformListScrollHandle,
    scroll: Option<UniformListScrollHandle>,
    view: Weak<PreparedView>,
}

fn copy_viewport(from: &UniformListScrollHandle, to: &UniformListScrollHandle) {
    let saved = from.0.borrow();
    let mut temporary = to.0.borrow_mut();
    temporary.base_handle.set_offset(saved.base_handle.offset());
    temporary.deferred_scroll_to_item = saved.deferred_scroll_to_item;
}

pub(super) struct Flash {
    owner: Owner,
    target: Target,
    ticket: HighlightTicket,
}

type HighlightTicket = std::rc::Rc<std::cell::Cell<bool>>;

fn start_highlight(ticket: &HighlightTicket, visible: Size<Pixels>) -> bool {
    visible.width > px(0.) && visible.height > px(0.) && !ticket.replace(true)
}

impl DiffState {
    pub(super) fn showing_find(&self) -> bool {
        self.panel == Panel::Find
            || (self.panel == Panel::Jump
                && self
                    .jump
                    .as_ref()
                    .is_some_and(|session| session.previous == Panel::Find))
    }

    pub(super) fn retire_jump(&mut self) {
        if self.jump.take().is_some() {
            self.jump_input = None;
            if self.panel == Panel::Jump {
                self.panel = Panel::Closed;
            }
        }
        self.flash = None;
    }

    pub(super) fn jump_hint(&self, p: Colors) -> Div {
        let Some(session) = self.jump.as_ref() else {
            return div();
        };
        let hint = session.feedback;
        if hint == Feedback::Empty {
            return div();
        }
        let message = hint.message();
        let text = if session.excerpt.is_empty() {
            message.to_owned()
        } else {
            format!("{message} · {}", session.excerpt)
        };
        let tag: ElementId = hint.id().into();
        div().child(
            crate::probe::instrument(cut().id(tag.clone()).relative(), &tag)
                .max_w(px(if session.excerpt.is_empty() {
                    156.
                } else {
                    236.
                }))
                .text_color(rgb(if hint == Feedback::Invalid {
                    p.red
                } else {
                    p.dim
                }))
                .tooltip(tip(text.clone(), p))
                .child(text),
        )
    }
}

impl Tab {
    fn valid_jump(&self) -> bool {
        self.diff.panel == Panel::Jump
            && self
                .diff
                .jump
                .as_ref()
                .is_some_and(|jump| jump.owner.matches(self))
    }

    pub(super) fn discard_obsolete_jump(&mut self) -> bool {
        if self.diff.jump.is_some() && !self.valid_jump() {
            self.diff.retire_jump();
            return true;
        }
        false
    }

    fn new_jump(&mut self) -> bool {
        // A source, map, slider or divider drag owns the current handle
        // until release. Never turn a pending drag into a writable row.
        if self.diff.reader_dragging() {
            return false;
        }
        let Some(owner) = Owner::read(self) else {
            return false;
        };
        let previous = self.diff.panel;
        let idle = UniformListScrollHandle::new();
        copy_viewport(&self.diff_scroll, &idle);
        self.diff.jump = Some(Box::new(Session {
            owner,
            previous,
            last: None,
            feedback: Feedback::Empty,
            excerpt: String::new(),
            idle,
            scroll: None,
            view: Weak::new(),
        }));
        self.diff.panel = Panel::Jump;
        self.diff.flash = None;
        true
    }

    pub(super) fn dismiss_jump(&mut self) {
        let previous = self
            .diff
            .jump
            .as_ref()
            .filter(|s| s.owner.matches(self))
            .map_or(Panel::Closed, |j| j.previous);
        self.diff.retire_jump();
        self.diff.panel = previous;
    }

    pub(super) fn preview_scroll(&self) -> Option<&UniformListScrollHandle> {
        let jump = self.diff.jump.as_ref()?;
        if !self.valid_jump()
            || self.diff.pending.is_some()
            || self.changing_context()
            || !self
                .diff
                .ready
                .as_ref()
                .is_some_and(|v| std::ptr::eq(jump.view.as_ptr(), v.as_ref()))
        {
            return None;
        }
        jump.scroll.as_ref()
    }

    pub(super) fn displayed_scroll(&self) -> &UniformListScrollHandle {
        if let Some(session) = self.diff.jump.as_ref().filter(|_| self.valid_jump()) {
            return self.preview_scroll().unwrap_or(&session.idle);
        }
        &self.diff_scroll
    }

    pub(super) fn jump_flash(&self, index: usize, side: Side) -> bool {
        self.diff.flash.as_ref().is_some_and(|f| {
            f.target.paints(index, side)
                && f.owner.matches(self)
                && (self.diff.panel != Panel::Jump || self.preview_scroll().is_some())
        })
    }

    // Return a target only for a new visible preview. An IME update revokes
    // the previous preview without interpreting an intermediate composition.
    fn preview_location(&mut self, value: SharedString, composing: bool) -> Option<Target> {
        if !self.valid_jump() {
            return None;
        }
        let waiting = self.diff.pending.is_some() || self.changing_context();
        let doc = self.patch.as_ref()?;
        let view = self.diff.ready.as_ref().filter(|_| !waiting);
        let session = self.diff.jump.as_mut()?;
        if !composing
            && session.last.as_ref() == Some(&value)
            && view.is_some_and(|v| std::ptr::eq(session.view.as_ptr(), v.as_ref()))
        {
            return None;
        }
        self.diff.flash = None;
        session.scroll = None;
        copy_viewport(&self.diff_scroll, &session.idle);
        session.excerpt.clear();
        session.view = view.map_or_else(Weak::new, Arc::downgrade);
        session.last = (!composing).then(|| value.clone());
        session.feedback = Feedback::Empty;
        if composing || value.trim().is_empty() {
            return None;
        }
        let Some(target) = Target::parse(&value, doc) else {
            session.feedback = Feedback::Invalid;
            return None;
        };
        let Some(view) = view else {
            session.feedback = Feedback::Waiting;
            return None;
        };
        let index = target.index;
        if let Some(visual) = view.rows.locate(doc, TextPoint { index, byte: 0 }) {
            let scroll = UniformListScrollHandle::new();
            scroll.scroll_to_item_strict(visual, ScrollStrategy::Center);
            session.scroll = Some(scroll);
            session.feedback = Feedback::Visible;
            return Some(target);
        }
        session.feedback = if view.folds.enclosing_header(index).is_some() {
            Feedback::Folded
        } else if doc.hunks().first().is_some_and(|h| index < h.header) {
            Feedback::Header
        } else {
            Feedback::Filtered
        };
        if doc
            .display_bytes(index)
            .is_some_and(|bytes| bytes.len() <= 4096)
            && let Some(line) = view.metrics.line(doc, index)
        {
            session.excerpt = line.text.chars().take(72).collect();
        }
        None
    }

    pub(super) fn update_jump(&mut self, cx: &mut Context<Shell>) {
        let Some(input) = self.diff.jump_input.as_ref() else {
            return;
        };
        let field = input.read(cx);
        let value = field.content.clone();
        let composing = field.is_composing();
        if let Some(target) = self.preview_location(value, composing) {
            self.flash_location(target);
        }
    }

    fn flash_location(&mut self, target: Target) {
        let Some(owner) = Owner::read(self) else {
            return;
        };
        self.diff.flash = Some(Flash {
            owner,
            target,
            ticket: Default::default(),
        });
    }

    /// A header or a folded row may still be hidden while the replacement
    /// layout is being built. Start the 800 ms interval only when a target
    /// cell is painted inside the viewport. Split context cells, wrapped
    /// continuations and subsequent frames must share one interval.
    pub(super) fn time_jump_highlight(
        &self,
        cell: Stateful<Div>,
        cx: &Context<Shell>,
    ) -> Stateful<Div> {
        let Some(flash) = self.diff.flash.as_ref().filter(|f| !f.ticket.get()) else {
            return cell;
        };
        let id = self.id;
        let ticket = flash.ticket.clone();
        let shell = cx.weak_entity();
        cell.relative().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    let visible = bounds.intersect(&window.content_mask().bounds);
                    if !start_highlight(&ticket, visible.size) {
                        return;
                    }
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(FLASH).await;
                        let _ = shell.update(cx, |s, cx| {
                            if let Some(tab) = s.tabs.iter_mut().find(|tab| tab.id == id)
                                && tab.finish_highlight(&ticket)
                            {
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    fn finish_highlight(&mut self, ticket: &HighlightTicket) -> bool {
        if self
            .diff
            .flash
            .as_ref()
            .is_some_and(|f| std::rc::Rc::ptr_eq(ticket, &f.ticket))
        {
            self.diff.flash = None;
            return true;
        }
        false
    }

    fn accept_location(&mut self, text: &str) -> Option<Target> {
        if !self.valid_jump() {
            return None;
        }
        let doc = self.patch.as_ref()?;
        let target = Target::parse(text, doc)?;
        if doc.hunks().first().is_some_and(|h| target.index < h.header) {
            self.diff.show_header = true;
        }
        // A find projection temporarily reveals all folded ranges. Resolve
        // against the saved folds, even if the current projection has none.
        if let Some(header) = self.diff.ready.as_ref().and_then(|v| {
            v.contexts
                .select(&self.diff.folded)
                .enclosing_header(target.index)
        }) {
            self.diff.folded.retain(|&h| h != header);
        }
        self.diff.retire_jump();
        self.reveal_location(target.index);
        Some(target)
    }
}

impl Shell {
    pub(super) fn begin_jump(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.scroll_drag.is_some() {
            return;
        }
        let tab = &mut self.tabs[self.active];
        if tab.diff.input().is_some_and(|i| i.read(cx).is_composing()) {
            return;
        }
        tab.discard_obsolete_jump();
        if tab.valid_jump() {
            self.close_diff_panel(w, cx);
            return;
        }
        if !tab.new_jump() {
            return;
        }
        let input = TextInput::create("新行 +42   旧行 -42   补丁 #42", cx);
        cx.observe(&input, |s, field, cx| {
            if !s.overview
                && let Some(t) = s.tabs.get_mut(s.active)
                && t.valid_jump()
                && t.diff.jump_input.as_ref() == Some(&field)
            {
                t.update_jump(cx);
                cx.notify();
            }
        })
        .detach();
        input.focus_handle(cx).focus(w, cx);
        tab.diff.jump_input = Some(input);
        trace(self.startup, "diff-jump-open");
        cx.notify();
    }

    pub(super) fn submit_jump(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(self.active).filter(|t| t.valid_jump()) else {
            return;
        };
        let Some(input) = t.diff.jump_input.as_ref() else {
            return;
        };
        let field = input.read(cx);
        if field.is_composing() {
            return;
        }
        let text = field.content.clone();
        if let Some(target) = t.accept_location(&text) {
            t.flash_location(target);
            trace(self.startup, "diff-jump-ok");
            self.focus.focus(w, cx);
        } else {
            t.update_jump(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
