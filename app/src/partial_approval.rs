//! Review the exact modified rows before a line or hunk write. The renderer
//! shows the effect on the index; execution still rebuilds the patch from
//! the original Git bytes and revalidates the checkout.
use super::*;
use revgrove_diff::{DiffEncoding, LineKind, PatchBuilder, PatchDirection};
use std::sync::Weak;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Bounds {
    pub first: usize,
    pub last: usize,
    pub hunk: Option<usize>,
}

impl Bounds {
    pub fn from_tab(t: &Tab, op: Op) -> Option<Self> {
        if !t.show_local || t.preview_locked() || t.change_list.selected_count() > 1 {
            return None;
        }
        let choices = t.partial_choices();
        let (first, last, hunk) = if op == Hunk {
            let i = choices.hunk?;
            let group = t.patch.as_ref()?.hunks().get(i)?;
            (group.header, group.end - 1, Some(i))
        } else if op == Selection {
            let (a, b) = choices.lines?;
            (a, b, None)
        } else {
            return None;
        };
        Some(Self { first, last, hunk })
    }
}

pub(super) struct Review {
    original: Weak<DiffDocument>,
    encoding: DiffEncoding,
    staged: bool,
    bounds: Bounds,
    changes: Arc<[usize]>,
    additions: usize,
}

impl Review {
    pub fn request(t: &Tab, op: Op, cx: &mut Context<Shell>, id: u64) {
        let (Some(bounds), Some(doc)) = (Bounds::from_tab(t, op), t.patch.clone()) else {
            return;
        };
        let encoding = t.encoding;
        let staged = t.staged;
        let key = t.key(Scope::File);
        let task = cx
            .background_executor()
            .spawn(async move { Self::prepare(&doc, encoding, staged, bounds) });
        cx.spawn(async move|this,cx|{
            let result=task.await;
            let _=this.update(cx,|s,cx|{
                if s.actions.page!=Some(op)||s.actions.check_id!=id {return;}
                let current=s.tabs.get(s.active).filter(|t|t.key(Scope::File)==key);
                match result {
                    Ok(review) if current.is_some_and(|t|review.valid(t,op))=>{
                        trace(s.startup,&format!("partial-review scope={} first={} last={} add={} remove={} reverse={staged}",
                            if op==Hunk{"hunk"}else{"selection"},bounds.first,bounds.last,review.additions,review.changes.len()-review.additions));
                        s.actions.partial=Some(review);
                    }
                    Err(error)=>s.actions.error=error,
                    _=>s.actions.error="文件或选区已变化，请关闭后重新选择".into(),
                }
                cx.notify();
            });
        }).detach();
    }

    fn prepare(
        doc: &Arc<DiffDocument>,
        encoding: DiffEncoding,
        staged: bool,
        bounds: Bounds,
    ) -> Result<Self, String> {
        let indices = bounds.first..=bounds.last;
        let direction = if staged {
            PatchDirection::Reverse
        } else {
            PatchDirection::Forward
        };
        // This also validates unterminated-line boundaries. No Git command
        // or write occurs while building the preview.
        PatchBuilder::new(doc)
            .build(indices.clone(), direction)
            .map_err(|e| {
                if e == revgrove_diff::PatchError::NoNewlineBoundary {
                    "末行没有换行，请选择该处全部增删行或整个差异块".to_owned()
                } else {
                    "此选择不能生成安全的局部补丁，请重新选择".into()
                }
            })?;
        let mut additions = 0;
        let changes = indices
            .filter(|&i| {
                let Some(kind) = doc.kind(i).filter(|k| k.is_change()) else {
                    return false;
                };
                additions += usize::from((kind == LineKind::Addition) != staged);
                true
            })
            .collect::<Vec<_>>();
        Ok(Self {
            original: Arc::downgrade(doc),
            encoding,
            staged,
            bounds,
            changes: changes.into(),
            additions,
        })
    }
    pub fn valid(&self, t: &Tab, op: Op) -> bool {
        t.patch
            .as_ref()
            .is_some_and(|doc| self.original.ptr_eq(&Arc::downgrade(doc)))
            && t.staged == self.staged
            && t.encoding == self.encoding
            && Bounds::from_tab(t, op) == Some(self.bounds)
    }

    pub fn panel(&self, p: Colors, scroll: &UniformListScrollHandle, cx: &Context<Shell>) -> Div {
        let Some(doc) = self.original.upgrade() else {
            return div().child("差异已失效");
        };
        let encoding = self.encoding;
        let staged = self.staged;
        let changes = self.changes.clone();
        let count = changes.len();
        let list = uniform_list("partial-review", count, move |range, _, _| {
            range
                .filter_map(|row_no| {
                    let index = changes[row_no];
                    let line = doc.line_encoded(index, encoding)?;
                    let is_new = line.kind == LineKind::Addition;
                    let adding = is_new != staged;
                    let n = if is_new {
                        line.new_lineno
                    } else {
                        line.old_lineno
                    }
                    .unwrap_or_default();
                    let fragment = line.text.floor_char_boundary(line.text.len().min(512));
                    let mut text = line.text[..fragment].replace('\t', "→   ");
                    if fragment < line.text.len() {
                        text.push('…');
                    }
                    let id: ElementId = (
                        if adding {
                            "partial-add"
                        } else {
                            "partial-remove"
                        },
                        index,
                    )
                        .into();
                    Some(
                        crate::probe::instrument(row().id(id.clone()), &id)
                            .h(px(23.))
                            .w_full()
                            .gap_2()
                            .px_1()
                            .text_size(px(12.))
                            .font_family("Consolas")
                            .bg(rgb(if adding { p.add } else { p.del }))
                            .child(
                                div()
                                    .w(px(94.))
                                    .flex_shrink_0()
                                    .text_color(rgb(if adding { p.green } else { p.red }))
                                    .child(format!(
                                        "{} {} {n}",
                                        if adding { "+" } else { "−" },
                                        if is_new { "新" } else { "旧" }
                                    )),
                            )
                            .child(cut().flex_1().child(text.clone()))
                            .tooltip(tip(text, p)),
                    )
                })
                .collect()
        });
        let prefix = if self.bounds.hunk.is_some() {
            "整个差异块"
        } else {
            "所选增删行"
        };
        col()
            .flex_shrink_0()
            .gap_1()
            .child(format!(
                "{prefix} · 统一补丁第 {} – {} 行",
                self.bounds.first + 1,
                self.bounds.last + 1
            ))
            .child(
                row()
                    .gap_2()
                    .child(if staged {
                        "反向更新暂存区"
                    } else {
                        "更新暂存区"
                    })
                    .child(badge(
                        p,
                        format!("新增 {} · 删除 {}", self.additions, count - self.additions),
                    )),
            )
            .child(col().h(px(23. * count.min(6) as f32)).child(scroll_list(
                "partial-rail",
                list,
                scroll,
                p,
                cx,
            )))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(p.dim))
                    .child("旧、新为源行号。长行仅显示行首，写入保留整行原始字节。"),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Bounds, DiffDocument, DiffEncoding, Review};
    use crate::{Change, Tab, actions::Op};

    #[test]
    fn restoring_default_context_cannot_reuse_an_old_partial_review() {
        let bytes = b"diff --git a/f b/f\nindex abc..def 100644\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n one\n-a\n+b\n";
        let doc = Arc::new(DiffDocument::parse(bytes.to_vec()));
        let mut tab = Tab {
            show_local: true,
            files: vec![Change {
                path: "f".into(),
                old_path: None,
                index: ' ',
                worktree: 'M',
            }],
            file: Some(0),
            patch: Some(doc.clone()),
            line: Some(7),
            anchor: Some(7),
            ..Default::default()
        };
        let bounds = Bounds::from_tab(&tab, Op::Selection).unwrap();
        let review = Review::prepare(&doc, tab.encoding, false, bounds).unwrap();
        assert!(review.valid(&tab, Op::Selection));
        tab.options.unified = 4;
        assert!(!review.valid(&tab, Op::Selection));
        tab.options = Default::default();
        tab.patch = Some(Arc::new(DiffDocument::parse(bytes.to_vec())));
        assert!(Bounds::from_tab(&tab, Op::Selection) == Some(bounds));
        assert!(!review.valid(&tab, Op::Selection));
    }

    #[test]
    fn index_effect_counts_only_changes_and_reverses_when_unstaging() {
        let doc=Arc::new(DiffDocument::parse(b"diff --git a/f b/f\nindex abc..def 100644\n--- a/f\n+++ b/f\n@@ -1,2 +1,3 @@\n one\n-a\n+b\n+c\n".to_vec()));
        for (staged, add) in [(true, 1), (false, 2)] {
            let full = Review::prepare(
                &doc,
                DiffEncoding::Utf8,
                staged,
                Bounds {
                    first: 4,
                    last: 8,
                    hunk: Some(0),
                },
            )
            .unwrap();
            assert_eq!(&*full.changes, &[6, 7, 8]);
            assert_eq!(full.additions, add);
            let one = Review::prepare(
                &doc,
                DiffEncoding::Utf8,
                staged,
                Bounds {
                    first: 7,
                    last: 7,
                    hunk: None,
                },
            )
            .unwrap();
            assert_eq!(&*one.changes, &[7]);
            assert_eq!(one.additions, usize::from(!staged));
        }
    }
}
