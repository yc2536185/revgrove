//! A read-only projection of the in-memory choices. Only the renderer knows
//! which byte ranges came from pending blocks. Never scan display text for
//! marker-like lines or pass this draft to a write plan.
use super::*;

pub(super) struct Spot {
    block: usize,
    visual: Range<usize>,
    line: usize,
}

pub(super) struct Review {
    pub(super) text: Arc<Text>,
    cursor: usize,
}

impl Review {
    pub(super) fn prepare(
        model: &ConflictBlocks,
        choices: &[BlockChoice],
        at: usize,
    ) -> Result<Self, String> {
        let mut pending = Vec::new();
        let raw = model
            .draft_with_pending(choices, |index, span| pending.push((index, span)))
            .map_err(|e| e.to_string())?;
        Self::from_ranges(raw, pending, at)
    }

    fn from_ranges(
        raw: Vec<u8>,
        pending: Vec<(usize, Range<usize>)>,
        at: usize,
    ) -> Result<Self, String> {
        let content = String::from_utf8(raw).map_err(|_| "草稿含无效 UTF-8")?;
        let mut text = Text::new(content, 96);
        let mut end = 0;
        for (block, span) in pending {
            if span.is_empty() || span.start < end || span.end > text.text.len() {
                return Err("草稿中未处理块的范围无效".into());
            }
            let start = text.pieces.partition_point(|p| p.bytes.start < span.start);
            let stop = text.pieces.partition_point(|p| p.bytes.start < span.end);
            let Some(first) = text
                .pieces
                .get(start)
                .filter(|p| p.row > 0 && p.bytes.start == span.start)
            else {
                return Err("未能定位草稿中的原始冲突行".into());
            };
            text.pending.push(Spot {
                block,
                visual: start..stop,
                line: first.row,
            });
            end = span.end;
        }
        if text.pending.is_empty() {
            return Err("没有未处理的冲突块，请预览完整结果".into());
        }
        let cursor = text.pending.partition_point(|s| s.block < at) % text.pending.len();
        Ok(Self {
            text: Arc::new(text),
            cursor,
        })
    }

    fn current(&self) -> &Spot {
        &self.text.pending[self.cursor]
    }

    fn step(&mut self, previous: bool) {
        let count = self.text.pending.len();
        self.cursor = (self.cursor + if previous { count - 1 } else { 1 }) % count;
    }

    pub(super) fn reveal(&self, list: &UniformListScrollHandle, start: Instant) {
        let spot = self.current();
        list.scroll_to_item(spot.visual.start, ScrollStrategy::Center);
        trace(
            start,
            &format!(
                "conflict-draft block={} line={} pending={} bytes={}",
                spot.block + 1,
                spot.line,
                self.text.pending.len(),
                self.text.text.len()
            ),
        );
    }
}

impl Text {
    pub(super) fn unresolved(&self, visual: usize) -> bool {
        let at = self.pending.partition_point(|s| s.visual.end <= visual);
        self.pending
            .get(at)
            .is_some_and(|s| s.visual.contains(&visual))
    }
}

impl Shell {
    pub(super) fn step_unresolved_block(&mut self, previous: bool, cx: &mut Context<Self>) {
        let start = self.startup;
        let Some(d) = self.active_blocks() else {
            return;
        };
        let Some(review) = &mut d.partial else { return };
        review.step(previous);
        review.reveal(&d.text_scroll, start);
        cx.notify();
    }

    pub(super) fn open_draft_block(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.active_blocks() else {
            return;
        };
        let Some(review) = d.partial.take() else {
            return;
        };
        let at = review.current().block;
        d.move_to(at);
        self.focus.focus(w, cx);
        trace(
            self.startup,
            &format!("conflict-draft-open block={}", at + 1),
        );
        cx.notify();
    }
}

pub(super) fn controls(mut head: Div, review: &Review, p: Colors, cx: &Context<Shell>) -> Div {
    let spot = review.current();
    for (id, label, previous) in [
        ("draft-prev", "上一未处理", true),
        ("draft-next", "下一未处理", false),
    ] {
        head = head.child(
            btn(id, p, false)
                .child(label)
                .tooltip(tip(if previous { "Shift+F3" } else { "F3" }, p))
                .on_click(cx.listener(move |s, _, _, cx| s.step_unresolved_block(previous, cx))),
        );
    }
    head.child(
        primary("draft-open", p)
            .child(format!("处理第 {} 块", spot.block + 1))
            .tooltip(tip("返回该块并继续选择   Enter", p))
            .on_click(cx.listener(|s, _, w, cx| s.open_draft_block(w, cx))),
    )
    .child(cut().flex_1().child(format!(
        "未处理 {} / {} · 草稿第 {} 行",
        review.cursor + 1,
        review.text.pending.len(),
        spot.line
    )))
}

#[cfg(test)]
mod tests {
    use super::Review;

    #[test]
    fn exact_byte_spans_survive_soft_wrap_mixed_endings_and_marker_like_text() {
        let first = format!("{}\r\n========\n", "甲".repeat(144));
        let middle = "<<<<<<<<< a\r\n\r\n=========\n右\r\n>>>>>>>>> b\n";
        let tail = "<<<<<<<<< a\n左\n=========\n>>>>>>>>> b";
        let second = first.len() + middle.len() + "环境\n".len();
        let raw = format!("{first}{middle}环境\n{tail}");
        let mut preview = Review::from_ranges(
            raw.clone().into_bytes(),
            vec![
                (1, first.len()..first.len() + middle.len()),
                (4, second..raw.len()),
            ],
            2,
        )
        .unwrap();
        assert_eq!(preview.current().block, 4);
        assert_eq!(preview.current().line, 9);
        assert_eq!(preview.text.text, raw);
        preview.step(false);
        assert_eq!(preview.current().block, 1);
        assert_eq!(preview.current().line, 3);
        assert_eq!(preview.current().visual.start, 4);
        assert!(!preview.text.unresolved(3));
        assert!(preview.text.unresolved(4));
        assert!(!preview.text.unresolved(9));
        preview.step(true);
        assert_eq!(preview.current().block, 4);
        assert!(preview.text.unresolved(preview.text.pieces.len() - 1));
    }

    #[test]
    fn empty_out_of_order_or_misaligned_locations_never_enter_preview() {
        for ranges in [
            vec![],
            vec![(0, 0..0)],
            vec![(0, 1..4)],
            vec![(0, 0..20)],
            vec![(0, 0..4), (1, 0..4)],
        ] {
            assert!(Review::from_ranges(b"abc\n".to_vec(), ranges, 0).is_err());
        }
    }
}
