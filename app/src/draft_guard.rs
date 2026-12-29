//! Protect in-memory edits across checkout changes and shutdown. This guard
//! never reads, writes or removes a separately saved local copy.
use super::*;
use crate::glyph::{Glyph, glyph};
use std::sync::atomic::{AtomicUsize, Ordering};
use ui::*;

#[derive(Default)]
pub(crate) struct Bank(Vec<Saved>);
struct Saved {
    owner: Option<Repository>,
    root: PathBuf,
    field: Entity<TextInput>,
}
impl Bank {
    pub(crate) fn keep(&mut self, t: &mut Tab) {
        if let Some(field) = t.commit_draft.take() {
            self.0.push(Saved {
                owner: t.bound_repo().cloned(),
                root: t.path.clone(),
                field,
            })
        }
    }
    fn find_for(&self, root: &Path, matches: impl Fn(&Repository) -> bool) -> Option<usize> {
        self.0.iter().position(|d| {
            d.root == root
                && d.owner
                    .as_ref()
                    .is_some_and(|r| r.root == root && matches(r))
        })
    }
    /// A restored background tab may only have its in-memory owner or its
    /// saved fingerprint. Reviewing a transfer must never claim its editor.
    pub(crate) fn peek_for(&self, tab: &Tab) -> Option<&Entity<TextInput>> {
        let binding = tab.binding()?;
        let i = self.find_for(&tab.path, |r| binding.matches(r))?;
        Some(&self.0[i].field)
    }
    pub(crate) fn take_for(&mut self, repo: &Repository) -> Option<Entity<TextInput>> {
        let i = self.find_for(&repo.root, |r| r.same_checkout(repo))?;
        Some(self.0.remove(i).field)
    }
    pub(crate) fn moved(&mut self, from: &Repository, to: &Repository) {
        for draft in &mut self.0 {
            if draft.root == from.root
                && draft
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.same_checkout(from))
            {
                draft.root = to.root.clone();
                draft.owner = Some(to.clone());
            }
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Row {
    root: PathBuf,
    text: SharedString,
    closed: bool,
    model: bool,
}

// A listener can still belong to the previous frame. A GPUI press can
// also span frames, so bind both the callback and its parent element ID.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReviewKey {
    id: usize,
    pub(crate) exiting: bool,
}

impl ReviewKey {
    pub(crate) fn new(exiting: bool) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            exiting,
        }
    }

    pub(crate) fn request_exit(&mut self, exiting: bool) {
        if exiting && !self.exiting {
            *self = Self::new(true);
        }
    }

    pub(crate) fn element(self) -> ElementId {
        ("draft-review", self.id).into()
    }
}

pub(crate) struct Review {
    items: Vec<Row>,
    index: usize,
    key: ReviewKey,
    updated: bool,
    scroll: ScrollHandle,
}

#[derive(Debug, PartialEq, Eq)]
enum Exit {
    Stale,
    Updated,
    Approved,
}

impl Review {
    fn new(items: Vec<Row>, index: usize, exiting: bool) -> Self {
        Self {
            items,
            index,
            key: ReviewKey::new(exiting),
            updated: false,
            scroll: Default::default(),
        }
    }

    fn consider_exit(slot: &mut Option<Self>, shown: ReviewKey, latest: Vec<Row>) -> Exit {
        let Some(review) = slot.as_ref().filter(|r| shown.exiting && r.key == shown) else {
            return Exit::Stale;
        };
        if review.items != latest {
            // Show a changed row first. A late result may differ even
            // beyond the excerpt, so tell the user why we paused.
            let changed = latest
                .iter()
                .enumerate()
                .position(|(i, row)| review.items.get(i) != Some(row))
                .unwrap_or_default();
            *slot = (!latest.is_empty()).then(|| Self {
                updated: true,
                ..Self::new(latest, changed, true)
            });
            return Exit::Updated;
        }
        *slot = None;
        Exit::Approved
    }
}

pub(crate) fn excerpt(text: &str) -> String {
    let mut out = String::new();
    let mut n = 0;
    for c in text.chars().take(4096) {
        if c == '\n' {
            n = 0
        } else if n > 30 {
            out.push('\u{200b}');
            n = 0;
        }
        out.push(c);
        n += 1;
    }
    if text.chars().nth(4096).is_some() {
        out.push_str("\n…（此处仅显示前 4096 个字符）");
    }
    out
}
impl Shell {
    /// Relinking a catalog path must not take an editor out of the bank or
    /// hand its text to another checkout. A missing owner still blocks reuse.
    pub(crate) fn has_draft_at(
        &self,
        matches: impl Fn(&Path, Option<&Repository>) -> bool,
        cx: &App,
    ) -> bool {
        let edited = |field: &Entity<TextInput>| {
            let input = field.read(cx);
            input.is_composing() || !input.content.trim().is_empty()
        };
        self.tabs.iter().any(|t| {
            t.commit_draft.as_ref().is_some_and(edited) && matches(&t.path, t.bound_repo())
        }) || self
            .dashboard
            .drafts
            .0
            .iter()
            .any(|d| edited(&d.field) && matches(&d.root, d.owner.as_ref()))
            || self.tabs.get(self.active).is_some_and(|t| {
                self.actions.model_text(cx).is_some() && matches(&t.path, t.bound_repo())
            })
    }

    pub(crate) fn all_drafts(&self, cx: &App) -> Vec<Row> {
        let helper = self.actions.model_text(cx).and_then(|text| {
            self.tabs.get(self.active).map(|t| Row {
                root: t.path.clone(),
                text,
                closed: false,
                model: true,
            })
        });
        let ordinary = self
            .tabs
            .iter()
            .filter_map(|t| t.commit_draft.as_ref().map(|e| (&t.path, e, false)))
            .chain(
                self.dashboard
                    .drafts
                    .0
                    .iter()
                    .map(|d| (&d.root, &d.field, true)),
            )
            .filter_map(|(root, field, closed)| {
                let text = field.read(cx).content.clone();
                (!text.trim().is_empty()).then(|| Row {
                    root: root.clone(),
                    text,
                    closed,
                    model: false,
                })
            });
        helper.into_iter().chain(ordinary).collect()
    }
    pub(crate) fn show_drafts(
        &mut self,
        exiting: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(review) = self.draft_review.as_mut() {
            review.key.request_exit(exiting);
            cx.notify();
            return true;
        }
        let items = self.all_drafts(cx);
        if items.is_empty() {
            if !exiting {
                self.notice = "本次会话没有未提交的草稿".into();
                cx.notify()
            }
            return false;
        }
        let index = self
            .tabs
            .get(self.active)
            .and_then(|t| items.iter().position(|it| it.root == t.path && !it.closed))
            .unwrap_or_default();
        self.input_menu = None;
        self.nav.tab_menu = None;
        self.nav.palette = None;
        self.file_menu = None;
        self.menu = None;
        self.draft_review = Some(Review::new(items, index, exiting));
        trace(
            self.startup,
            if exiting {
                "closing-with-drafts"
            } else {
                "drafts-open"
            },
        );
        self.focus.focus(w, cx);
        cx.notify();
        true
    }
    fn step_draft(&mut self, shown: ReviewKey, next: bool, cx: &mut Context<Self>) {
        if let Some(d) = self
            .draft_review
            .as_mut()
            .filter(|d| d.key == shown && d.items.len() > 1)
        {
            let len = d.items.len();
            d.index = (d.index + if next { 1 } else { len - 1 }) % len;
            d.key = ReviewKey::new(shown.exiting);
            d.scroll = Default::default();
            cx.notify()
        }
    }
    fn dismiss_drafts(&mut self, shown: ReviewKey, w: &mut Window, cx: &mut Context<Self>) {
        if self.draft_review.as_ref().is_none_or(|d| d.key != shown) {
            return;
        }
        self.draft_review = None;
        if let Some(focus) = self
            .actions
            .commit_focus(cx)
            .or_else(|| self.actions.model_focus(cx))
        {
            focus.focus(w, cx)
        } else {
            self.focus.focus(w, cx)
        }
        cx.notify()
    }
    fn finish_with_drafts(&mut self, shown: ReviewKey, w: &mut Window, cx: &mut Context<Self>) {
        let latest = self.all_drafts(cx);
        match Review::consider_exit(&mut self.draft_review, shown, latest) {
            Exit::Stale => return,
            Exit::Updated => {
                trace(self.startup, "closing-drafts-changed");
                self.focus.focus(w, cx);
                cx.notify();
                return;
            }
            Exit::Approved => {}
        }
        if self.window_can_finish(w, cx) {
            trace(self.startup, "discard-session-drafts");
            w.remove_window()
        }
    }
    pub(crate) fn draft_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(shown) = self.draft_review.as_ref().map(|d| d.key) else {
            return false;
        };
        match ev.keystroke.key.as_str() {
            "escape" if !ev.is_held => self.dismiss_drafts(shown, w, cx),
            "left" => self.step_draft(shown, false, cx),
            "right" => self.step_draft(shown, true, cx),
            _ => {}
        }
        true
    }
    pub(crate) fn draft_view(&self, p: Colors, cx: &Context<Self>) -> Option<AnyElement> {
        let d = self.draft_review.as_ref()?;
        let shown = d.key;
        let item = d.items.get(d.index)?;
        let text = item.text.clone();
        let heading = row()
            .h(px(55.))
            .px_4()
            .bg(rgb(p.panel))
            .gap_2()
            .flex_shrink_0()
            .child(glyph(Glyph::Edit).text_color(rgb(p.accent)))
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if d.updated {
                        "草稿已变化，请重新检查后再决定是否退出"
                    } else if shown.exiting {
                        "关闭窗口前检查未提交的草稿"
                    } else {
                        "本次会话的提交草稿"
                    }),
            )
            .child(div().flex_1())
            .when(d.items.len() > 1, |r| {
                r.child(
                    btn("draft-previous", p, false)
                        .child(glyph(Glyph::Back))
                        .on_click(cx.listener(move |s, _, _, cx| s.step_draft(shown, false, cx))),
                )
            })
            .child(badge(p, format!("{} / {}", d.index + 1, d.items.len())))
            .when(d.items.len() > 1, |r| {
                r.child(
                    btn("draft-next", p, false)
                        .child(glyph(Glyph::Forward))
                        .on_click(cx.listener(move |s, _, _, cx| s.step_draft(shown, true, cx))),
                )
            });
        let path = item.root.display().to_string();
        let source = row()
            .gap_2()
            .px_4()
            .py_2()
            .flex_shrink_0()
            .child(badge(
                p,
                if item.model {
                    "本机模型 · 未采用"
                } else if item.closed {
                    "已关闭的标签"
                } else {
                    "当前窗口"
                },
            ))
            .child(
                cut()
                    .id("draft-source")
                    .flex_1()
                    .tooltip(tip(path.clone(), p))
                    .child(path),
            )
            .child(
                btn("draft-copy", p, false)
                    .child(glyph(Glyph::Copy))
                    .child("复制全文")
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if s.draft_review.as_ref().is_some_and(|d| d.key == shown) {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()))
                        }
                    })),
            );
        let panel = col()
            .id(shown.element())
            .w(px(686.))
            .max_w(relative(0.92))
            .h(relative(0.68))
            .max_h(px(510.))
            .border_1()
            .border_color(rgb(p.line))
            .rounded_lg()
            .shadow_lg()
            .overflow_hidden()
            .bg(rgb(p.bg))
            .child(heading)
            .child(source)
            .child(
                col()
                    .flex_1()
                    .mx_4()
                    .p_3()
                    .bg(rgb(p.panel))
                    .rounded_md()
                    .id("draft-text")
                    .track_scroll(&d.scroll)
                    .overflow_y_scroll()
                    .child(div().child(excerpt(&item.text))),
            )
            .child(
                div()
                    .px_4()
                    .py_2()
                    .text_color(rgb(p.dim))
                    .text_size(p.font(12.))
                    .child(
                        "退出将丢弃本次会话中的编辑。手动保存的本机副本不受影响。不会提交或修改工作树。",
                    ),
            )
            .child(
                row()
                    .h(px(51.))
                    .flex_shrink_0()
                    .px_4()
                    .gap_2()
                    .justify_end()
                    .when(shown.exiting, |b| {
                        b.child(
                            btn("draft-quit", p, false)
                                .text_color(rgb(p.red))
                                .child("放弃全部草稿并退出")
                                .on_click(cx.listener(move |s, _, w, cx| s.finish_with_drafts(shown, w, cx))),
                        )
                    })
                    .child(
                        primary("draft-return", p)
                            .child("返回   Esc")
                            .on_click(cx.listener(move |s, _, w, cx| s.dismiss_drafts(shown, w, cx))),
                    ),
            );
        Some(overlay(panel))
    }
}

#[cfg(test)]
mod tests {
    use super::{Exit, Review, Row};

    fn row(text: &str, model: bool) -> Row {
        Row {
            root: "fixture".into(),
            text: text.to_owned().into(),
            closed: false,
            model,
        }
    }

    #[test]
    fn late_model_reply_invalidates_both_the_old_callback_and_the_pressed_control() {
        let original = vec![row("pending", true), row("draft", false)];
        let mut review = Some(Review::new(original, 1, true));
        let shown = review.as_ref().unwrap().key;
        let latest = vec![row("pending\nreply", true), row("draft", false)];
        assert_eq!(
            Review::consider_exit(&mut review, shown, latest.clone()),
            Exit::Updated
        );
        let replacement = review.as_ref().unwrap();
        let fresh = replacement.key;
        assert!(replacement.updated && replacement.index == 0);
        assert_ne!(shown.element(), fresh.element());
        // A second callback from the same frame sees the updated live
        // text. Matching that text alone must not authorize its disposal.
        assert_eq!(
            Review::consider_exit(&mut review, shown, latest.clone()),
            Exit::Stale
        );
        assert!(
            review
                .as_ref()
                .is_some_and(|r| r.key == fresh && r.items == latest)
        );
        assert_eq!(
            Review::consider_exit(&mut review, fresh, latest.clone()),
            Exit::Approved
        );
        assert!(review.is_none());
        assert_eq!(
            Review::consider_exit(&mut review, fresh, latest),
            Exit::Stale
        );
    }

    #[test]
    fn identical_text_and_repeated_window_close_do_not_reuse_an_old_approval() {
        let items = vec![row("same", false)];
        let abandoned = Review::new(items.clone(), 0, true).key;
        let mut review = Some(Review::new(items.clone(), 0, false));
        let shelf = review.as_ref().unwrap().key;
        assert_eq!(
            Review::consider_exit(&mut review, shelf, items.clone()),
            Exit::Stale
        );
        let active = review.as_mut().unwrap();
        active.key.request_exit(true);
        let prompt = active.key;
        active.key.request_exit(true);
        active.key.request_exit(false);
        assert!(active.key == prompt && prompt.exiting);
        for old in [shelf, abandoned] {
            assert_ne!(prompt.element(), old.element());
            assert_eq!(
                Review::consider_exit(&mut review, old, items.clone()),
                Exit::Stale
            );
        }
        assert_eq!(
            Review::consider_exit(&mut review, prompt, items),
            Exit::Approved
        );
    }

    #[test]
    fn a_vanishing_draft_cannot_approve_the_next_close() {
        let mut review = Some(Review::new(vec![row("waiting", true)], 0, true));
        let shown = review.as_ref().unwrap().key;
        assert_eq!(
            Review::consider_exit(&mut review, shown, vec![]),
            Exit::Updated
        );
        assert!(review.is_none());
        let latest = vec![row("just arrived", false)];
        review = Some(Review::new(latest.clone(), 0, true));
        assert_eq!(
            Review::consider_exit(&mut review, shown, latest),
            Exit::Stale
        );
        assert!(review.is_some());
    }
}
