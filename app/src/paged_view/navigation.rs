//! A painted button carries an intent, never a precomputed page or encoding.
//! Multiple inputs may arrive before either the worker or the next frame.
use super::*;
use std::sync::Weak;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Move {
    First,
    Previous,
    Next,
    Last,
    Cycle,
    Utf16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Target {
    page: u64,
    format: Format,
}

impl Target {
    fn step(mut self, action: Move, pages: u64, bom: Option<Format>, mixed: bool) -> Self {
        let last = pages.saturating_sub(1);
        match action {
            Move::First => self.page = 0,
            Move::Previous => self.page = self.page.saturating_sub(1),
            Move::Next => self.page = self.page.saturating_add(1).min(last),
            Move::Last => self.page = last,
            Move::Cycle => {
                self.format = match self.format {
                    Format::Hex => Format::Utf8,
                    Format::Utf8 => Format::Gb18030,
                    Format::Gb18030 | Format::Utf16Le | Format::Utf16Be => Format::Hex,
                }
            }
            // A previously visible UTF-16 button cannot force the opposite
            // endian when both sides are governed by their own BOM.
            Move::Utf16 if mixed && self.format.is_utf16() => (),
            Move::Utf16 => {
                self.format = match self.format {
                    Format::Utf16Le => Format::Utf16Be,
                    Format::Utf16Be => Format::Utf16Le,
                    _ => bom.unwrap_or(Format::Utf16Le),
                }
            }
        }
        self
    }
}

pub(super) struct Pending {
    pub(super) token: Arc<CancelToken>,
    target: Option<Target>,
}

impl State {
    pub(super) fn begin(&mut self, request: &Request) -> Arc<CancelToken> {
        let target = match *request {
            Request::Page(page, format) if page < self.loaded.source.pages() => {
                Some(Target { page, format })
            }
            _ => None,
        };
        self.begin_pending(target)
    }

    pub(super) fn begin_transfer(&mut self) -> Arc<CancelToken> {
        self.begin_pending(None)
    }

    fn begin_pending(&mut self, target: Option<Target>) -> Arc<CancelToken> {
        self.cancel();
        self.error.clear();
        let token = Arc::new(CancelToken::new());
        self.pending = Some(Pending {
            token: token.clone(),
            target,
        });
        token
    }

    pub(super) fn finish(&mut self, token: &Arc<CancelToken>) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(&p.token, token))
        {
            return false;
        }
        self.pending = None;
        true
    }

    fn navigate(&mut self, action: Move) -> Option<Request> {
        let sheet = &self.loaded.sheet;
        let current = self
            .pending
            .as_ref()
            .and_then(|p| p.target)
            .unwrap_or(Target {
                page: sheet.page,
                format: sheet.format,
            });
        let source = &self.loaded.source;
        let bom = source.sides[self.side].as_ref().and_then(|s| s.bom);
        let next = current.step(action, source.pages(), bom, source.mixed_utf16());
        if current == next {
            return None;
        }
        if current.format != next.format {
            // Cancel or a quick cycle back to the original format can
            // retain this sheet. Retire its copy target with the query.
            self.query.clear();
            self.invalidate_hit();
        }
        Some(Request::Page(next.page, next.format))
    }
}

impl Shell {
    pub(super) fn navigate_page(&mut self, action: Move, cx: &mut Context<Self>) {
        if let Some(request) = self
            .tabs
            .get_mut(self.active)
            .and_then(|t| t.paged.as_mut())
            .and_then(|v| v.navigate(action))
        {
            self.page_request(request, cx);
        }
    }
}

/// Do not keep image/blob resources alive in old frame handlers. A new
/// request for the same path also has a different source allocation.
#[derive(Clone)]
pub(super) struct Owner {
    key: worker::Key,
    source: Weak<Sources>,
    panel: Panel,
}

impl Owner {
    pub(super) fn new(tab: &Tab, state: &State) -> Self {
        Self {
            key: tab.key(Scope::File),
            source: Arc::downgrade(&state.loaded.source),
            panel: state.panel,
        }
    }

    pub(super) fn matches(&self, tab: &Tab) -> bool {
        tab.key(Scope::File) == self.key
            && tab.inspecting.is_none()
            && tab.paged.as_ref().is_some_and(|state| {
                state.panel == self.panel
                    && std::ptr::eq(self.source.as_ptr(), state.loaded.source.as_ref())
            })
    }

    pub(super) fn click(
        &self,
        cx: &Context<Shell>,
        action: impl Fn(&mut Shell, &ClickEvent, &mut Window, &mut Context<Shell>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let owner = self.clone();
        cx.listener(move |s, e, w, cx| {
            if !s.overview && s.tabs.get(s.active).is_some_and(|t| owner.matches(t)) {
                action(s, e, w, cx);
            }
        })
    }
}

pub(super) fn mode_id(format: Format) -> &'static str {
    match format {
        Format::Utf8 => "byte-mode-Utf8",
        Format::Gb18030 => "byte-mode-Gb18030",
        Format::Hex => "byte-mode-Hex",
        Format::Utf16Le => "byte-mode-Utf16Le",
        Format::Utf16Be => "byte-mode-Utf16Be",
    }
}

#[cfg(test)]
mod tests;
