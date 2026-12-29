//! Context and whitespace changes replace the Git document. Only a source
//! location may cross that boundary. Never preserve patch rows or approvals.
use super::*;
use crate::image_diff::MAX_PATCH_ROWS;
use revgrove_git::DiffOptions;

const HIDDEN: &str = "当前选项下原位置不可见，可恢复默认差异重新查看";
const ORIGINAL: DiffOptions = DiffOptions {
    unified: 4,
    ignore_whitespace: false,
    ignore_cr_at_eol: true,
};

#[derive(Clone, Copy)]
pub(crate) enum ContextAction {
    Lines(usize),
    Less,
    More,
    Original,
    Full,
    Whitespace,
    Cr,
    Reset,
}

impl ContextAction {
    fn apply(self, mut options: DiffOptions, before_full: Option<usize>) -> DiffOptions {
        match self {
            Self::Lines(n) => options.unified = n,
            Self::Less | Self::More => {
                if options.unified < MAX_PATCH_ROWS {
                    options.unified = if matches!(self, Self::Less) {
                        options.unified.saturating_sub(1)
                    } else {
                        (options.unified + 1).min(MAX_PATCH_ROWS - 1)
                    };
                }
            }
            Self::Original => return ORIGINAL,
            Self::Full => {
                options.unified = if options.unified == MAX_PATCH_ROWS {
                    before_full.unwrap_or_else(|| DiffOptions::default().unified)
                } else {
                    MAX_PATCH_ROWS
                };
            }
            Self::Whitespace => options.ignore_whitespace = !options.ignore_whitespace,
            Self::Cr => options.ignore_cr_at_eol = !options.ignore_cr_at_eol,
            Self::Reset => return DiffOptions::default(),
        }
        options
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    side: Side,
    number: u32,
    hit_byte: Option<usize>,
}

impl Anchor {
    fn capture(doc: &DiffDocument, current: usize, hit: Option<&SearchMatch>) -> Option<Self> {
        let starts = doc.change_starts();
        let hit = hit.filter(|h| h.index == current);
        // A click or match in the middle of a long replacement should keep
        // that exact source row, including additions on the right pane.
        let index = if doc.kind(current)?.is_change() || hit.is_some() {
            current
        } else {
            let next = starts.partition_point(|&i| i <= current);
            // Leading context belongs to the next edit in this hunk, even
            // if an older edit exists in another hunk.
            let header = doc.hunks().partition_point(|h| h.header <= current);
            let first = header.checked_sub(1).map_or(0, |i| doc.hunks()[i].header);
            let at = next
                .checked_sub(1)
                .filter(|&i| starts[i] >= first)
                .unwrap_or(next);
            *starts.get(at)?
        };
        let line = doc.line_with(index, |_| "".into())?;
        let (side, number) = if let Some(n) = line.new_lineno {
            (Side::Right, n)
        } else {
            (Side::Left, line.old_lineno?)
        };
        Some(Self {
            side,
            number,
            hit_byte: hit.map(|h| h.range.start),
        })
    }

    fn resolve(
        self,
        doc: &DiffDocument,
        view: &PreparedView,
    ) -> Option<(TextPoint, Option<SearchMatch>)> {
        let index = doc.source_index(self.side, self.number)?;
        let mut point = TextPoint { index, byte: 0 };
        let mut hit = None;
        if let (Some(byte), Some(results)) = (self.hit_byte, view.results.as_ref()) {
            // Recompute the ordinal from the new search index. A prior
            // ordinal can now refer to an unrelated line.
            let line = view.metrics.line(doc, index)?;
            hit = Some(
                results
                    .in_range(index, &line.text, byte..byte.checked_add(1)?)
                    .into_iter()
                    .find(|h| h.range.start == byte)?,
            );
            point.byte = byte;
        } else if !doc.kind(index)?.is_change() {
            // Suppressing whitespace can turn the old edit into ordinary
            // context. Never identify that row as the current change.
            return None;
        }
        view.rows.locate(doc, point)?;
        Some((point, hit))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Adjustment {
    // Consecutive clicks from the same painted controls may span several
    // requests. Only the latest response may consume their location.
    owner: worker::Key,
    request: worker::Key,
    anchor: Option<Anchor>,
    pending: bool,
}

impl Tab {
    fn adjustment(&self) -> Option<Adjustment> {
        self.diff
            .context
            .filter(|a| a.request == self.key(Scope::File))
    }

    fn context_owner(&self) -> worker::Key {
        self.adjustment()
            .map_or_else(|| self.key(Scope::File), |a| a.owner)
    }

    pub(crate) fn changing_context(&self) -> bool {
        self.adjustment().is_some_and(|a| a.pending)
    }

    fn context_anchor(&self) -> Option<Anchor> {
        if let Some(previous) = self.adjustment()
            && (previous.pending
                || self
                    .patch
                    .as_ref()
                    .is_some_and(|d| d.change_starts().is_empty()))
        {
            return previous.anchor;
        }
        let doc = self.patch.as_ref()?;
        Anchor::capture(
            doc,
            self.reading_position().unwrap_or(0),
            self.diff.hit.as_ref(),
        )
    }

    pub(super) fn reset_for_response(&mut self) {
        let context = self.adjustment();
        let blocked = context.is_some() && self.diff.selection_invalidated;
        self.diff.reset();
        self.diff.context = context;
        self.diff.selection_invalidated = blocked;
    }

    /// Returns a notice only if the original change disappeared. An empty
    /// document keeps the source coordinate for a subsequent reset.
    pub(super) fn restore_context(&mut self, start: Instant) -> Option<&'static str> {
        let mut adjustment = self.adjustment().filter(|a| a.pending)?;
        let doc = self.patch.as_ref()?;
        let ready = self.diff.ready.as_ref()?;
        adjustment.pending = false;
        self.diff.context = Some(adjustment);
        trace(
            start,
            &format!(
                "diff-options-ready lines={} cr={} space={} hunks={} partial={}",
                self.options.unified,
                self.options.ignore_cr_at_eol,
                self.options.ignore_whitespace,
                doc.hunks().len(),
                self.selection().is_some()
            ),
        );
        let anchor = adjustment.anchor?;
        let Some((point, hit)) = anchor.resolve(doc, ready) else {
            trace(start, "diff-context-hidden");
            return Some(HIDDEN);
        };
        self.diff.cursor = Some(point);
        if hit.is_some() {
            self.diff.selection_invalidated = false;
        }
        self.diff.hit = hit;
        trace(
            start,
            &format!(
                "diff-context-anchor {:?} number={}",
                anchor.side, anchor.number
            ),
        );
        None
    }

    fn reload_context(&mut self, options: DiffOptions, reload: impl FnOnce(&mut Tab)) {
        let owner = self.context_owner();
        let anchor = self.context_anchor();
        let blocked = self.diff.selection_invalidated
            || self.line.is_some()
            || self.diff.selection.is_some()
            || self.diff.hit.is_some();
        let full = options.unified == MAX_PATCH_ROWS;
        if full && !self.full_context() {
            self.diff.before_full = Some(self.options.unified);
        } else if !full {
            self.diff.before_full = None;
        }
        self.options = options;
        reload(self);
        self.diff.selection_invalidated = blocked;
        self.diff.context = Some(Adjustment {
            owner,
            request: self.key(Scope::File),
            anchor,
            pending: true,
        });
    }
}

impl Shell {
    pub(super) fn context_steps(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let button =
            |id: &'static str, label: &'static str, help: &'static str, action: ContextAction| {
                let enabled = action.apply(t.options, t.diff.before_full) != t.options;
                btn(id, p, false)
                    .w(px(24.))
                    .justify_center()
                    .aria_label(help)
                    .tooltip(tip(
                        if t.full_context() {
                            "退出全文后可逐行调整"
                        } else {
                            help
                        },
                        p,
                    ))
                    .child(label)
                    .when(enabled, |d| d.on_click(self.context_click(action, cx)))
                    .when(!enabled, |d| d.cursor_default().opacity(0.45))
            };
        // Keep the + and − targets fixed across repeated clicks, including
        // changes in digit count and the intervening loading frames.
        let value: ElementId = (
            if t.changing_context() {
                "diff-context-loading"
            } else {
                "diff-context-current"
            },
            t.options.unified,
        )
            .into();
        row()
            .flex_shrink_0()
            .gap_1()
            .child(div().text_color(rgb(p.dim)).child("上下文"))
            .child(button(
                "diff-context-less",
                "−",
                "减少一行上下文",
                ContextAction::Less,
            ))
            .child(crate::probe::instrument(
                div()
                    .id(value.clone())
                    .relative()
                    .w(px(46.))
                    .text_center()
                    .child(if t.full_context() {
                        "全文".to_owned()
                    } else {
                        t.options.unified.to_string()
                    }),
                &value,
            ))
            .child(button(
                "diff-context-more",
                "+",
                "增加一行上下文",
                ContextAction::More,
            ))
    }

    pub(super) fn original_reading(&self, p: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let t = &self.tabs[self.active];
        btn("diff-original", p, t.options == ORIGINAL)
            .child("原版阅读 · 4 行 · 忽略 CR")
            .tooltip(tip("按 SourceGit 2026.26 初始设置阅读，保留其他空白改动。切换后需恢复默认差异才能操作选区补丁。", p))
            .on_click(self.context_click(ContextAction::Original, cx))
    }

    pub(crate) fn context_status(&self, p: Colors, cx: &Context<Self>) -> Div {
        let t = &self.tabs[self.active];
        let mut label = if t.full_context() {
            "全文 · 最多 50 万行 / 64 MiB".to_owned()
        } else {
            format!("{} 行上下文", t.options.unified)
        };
        if t.options.ignore_cr_at_eol {
            label.push_str(" · 忽略行尾 CR");
        }
        if t.options.ignore_whitespace {
            label.push_str(" · 忽略空白和空行");
        }
        bar(p).h(px(31.)).text_size(px(12.))
            .child(badge(p, "仅阅读 · 禁用局部写入"))
            .child(cut().flex_1().text_color(rgb(p.dim)).child(label))
            .child(btn("diff-reset", p, true)
                .child(if t.saved_reading(&self.settings).is_some() { "本次恢复 3 行" } else { "恢复默认" })
                .tooltip(tip("仅当前标签恢复 3 行上下文，显示空白和行尾 CR 差异，保留仓库默认值。重新选择完整改动行后，可按原有权限局部暂存、丢弃或导出选区补丁。", p))
                .on_click(self.context_click(ContextAction::Reset, cx)))
    }

    pub(crate) fn context_click(
        &self,
        action: ContextAction,
        cx: &Context<Self>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let owner = self.tabs[self.active].context_owner();
        cx.listener(move |s, _, _, cx| {
            if s.tabs
                .get(s.active)
                .is_some_and(|t| t.context_owner() == owner)
            {
                s.change_diff_context(action, cx);
            }
        })
    }

    pub(crate) fn toggle_full_context(&mut self, cx: &mut Context<Self>) {
        self.change_diff_context(ContextAction::Full, cx);
    }

    fn change_diff_context(&mut self, action: ContextAction, cx: &mut Context<Self>) {
        if !self.overview
            && self.can_open()
            && let Some(t) = self.tabs.get_mut(self.active)
            && t.inspecting.is_none()
            && !t.reading_revision_file()
            && t.repo.is_some()
            && t.target.is_some()
            && let Some(index) = t.file.filter(|&i| i < t.files.len())
        {
            let options = action.apply(t.options, t.diff.before_full);
            if t.options == options {
                return;
            }
            if self.notice == HIDDEN {
                self.notice.clear();
            }
            trace(
                self.startup,
                &format!("diff-context lines={}", options.unified),
            );
            t.reload_context(options, |tab| {
                if tab.comparing_file_revisions() {
                    tab.request_file_revisions(&self.jobs);
                } else {
                    tab.select_file(index, &self.jobs);
                }
            });
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests;
