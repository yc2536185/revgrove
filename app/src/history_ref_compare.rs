//! A named reference is only a selection aid. Never resolve its name as a
//! revision expression. Keep the fully qualified identities and the object
//! IDs from the picker, then verify the names again before opening the diff.
use super::*;
use crate::history::locator::resolve_local_commit;

pub(super) struct Source {
    pub(super) item: Ref,
    pub(super) error: Option<&'static str>,
}

fn live(items: &[Ref], selected: &Ref) -> bool {
    items.iter().any(|r| {
        r.full_name == selected.full_name && r.id == selected.id && r.kind == selected.kind
    })
}

fn label(item: &Ref) -> String {
    let kind = match item.kind {
        RefKind::Local => "本地分支",
        RefKind::Remote => "远程跟踪分支",
        RefKind::Tag => "标签",
    };
    format!("{kind} {}", item.name)
}

fn check_commits(
    repo: &Repository,
    a: &Ref,
    b: &Ref,
    cancel: &CancelToken,
) -> Result<(), &'static str> {
    if a.full_name == b.full_name {
        return Err("请选择另一个引用。");
    }
    for item in [a, b] {
        if !matches!(item.id.len(), 40 | 64)
            || resolve_local_commit(repo, &item.id, cancel)? != item.id
        {
            return Err("引用没有指向可核对的本地提交。");
        }
    }
    Ok(())
}

fn check_pair(
    repo: &Repository,
    a: &Ref,
    b: &Ref,
    cancel: &CancelToken,
) -> Result<(), &'static str> {
    check_commits(repo, a, b, cancel)?;
    let fresh = repo
        .refs(cancel)
        .map_err(|_| "无法重新核对本地引用，请刷新后重试。")?;
    if !live(&fresh, a) || !live(&fresh, b) {
        return Err("选择期间引用已移动或消失。请返回并刷新后重新选择。");
    }
    if a.id == b.id {
        return Err("两个引用指向同一条提交，没有快照差异。");
    }
    Ok(())
}

impl Picker {
    /// Direct upstream actions use the same object and checkout checks as
    /// the picker. The final read must additionally verify the mapping.
    pub(crate) fn check_upstream(
        repo: &Repository,
        upstream: &Ref,
        local: &Ref,
        cancel: &CancelToken,
    ) -> Result<(), &'static str> {
        check_commits(repo, upstream, local, cancel)?;
        if !repo
            .matches_branch_upstream(local, upstream, cancel)
            .map_err(|_| "无法核对分支和上游，请按 F5 刷新。")?
        {
            return Err("分支、上游引用或跟踪关系已变化，请按 F5 刷新后重新选择。");
        }
        Ok(())
    }

    pub(crate) fn comparison_view(&self, p: Colors, cx: &Context<Shell>) -> AnyElement {
        let Some(source) = &self.compare else {
            return div().into_any_element();
        };
        let input: ElementId = "compare-ref-filter".into();
        let header = col()
            .flex_shrink_0()
            .child(
                bar(p)
                    .gap_2()
                    .h(px(42.))
                    .child(badge(p, "A"))
                    .child(cut().flex_1().child(label(&source.item)))
                    .child(
                        btn("compare-ref-close", p, false)
                            .child("返回")
                            .on_click(cx.listener(|s, _, w, cx| s.close_ref_comparison(w, cx))),
                    ),
            )
            .child(
                cut()
                    .px_2()
                    .py_1()
                    .font_family("Consolas")
                    .child(source.item.id.clone()),
            )
            .child(
                bar(p).gap_2().h(px(42.)).child(badge(p, "B")).child(
                    probe::instrument(div().id(input.clone()), &input)
                        .flex_1()
                        .min_w_0()
                        .child(input_field(&self.field, p)),
                ),
            );
        let footer = bar(p).child(
            cut()
                .flex_1()
                .when(source.error.is_some(), |d| d.text_color(rgb(p.red)))
                .child(
                    source
                        .error
                        .unwrap_or("选择 B 比较 A → B。仅比较本地快照，不切换分支或抓取远程。"),
                ),
        );
        overlay(
            col()
                .w(relative(0.86))
                .h(relative(0.76))
                .max_w(px(820.))
                .max_h(px(590.))
                .rounded_lg()
                .bg(rgb(p.bg))
                .border_1()
                .border_color(rgb(p.line))
                .shadow_lg()
                .overflow_hidden()
                .child(self.contents(header, footer, p, cx)),
        )
    }
}

impl Shell {
    pub(crate) fn show_upstream_comparison(
        &mut self,
        upstream: Ref,
        local: Ref,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = format!("{} → {}", label(&upstream), label(&local));
        self.leave_overview();
        self.compare_oid(upstream.id, local.id, title, w, cx);
        self.tabs[self.active].report_history("upstream-compare");
    }

    pub(crate) fn open_ref_comparison(
        &mut self,
        source: Ref,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|t| !t.demo && t.repo.is_some())
        else {
            return;
        };
        let id = tab.id;
        let refs = tab.refs.clone();
        let Some(slot) = self.comparison_ref_slot() else {
            return;
        };
        let field = TextInput::create("搜索分支、标签或完整引用名", cx);
        let rows = refs
            .iter()
            .enumerate()
            .filter_map(|(i, r)| (r.full_name != source.full_name).then_some(i))
            .collect();
        *slot = Some(Picker {
            stats: false,
            compare: Some(Source {
                item: source,
                error: None,
            }),
            field: field.clone(),
            refs,
            chosen: Default::default(),
            exclude: false,
            matches: rows,
            list: UniformListScrollHandle::new(),
            filter: Default::default(),
            needle: String::new(),
            pending: false,
            cursor: 0,
        });
        self.observe_picker(field, id, w, cx);
        cx.notify();
    }

    pub(super) fn close_ref_comparison(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(slot) = self.comparison_ref_slot() {
            *slot = None;
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    pub(super) fn choose_ref_comparison(
        &mut self,
        index: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let id = tab.id;
        let Some(repo) = tab.repo.clone() else { return };
        let Some(picker) = self.comparison_ref_slot().and_then(Option::as_mut) else {
            return;
        };
        if picker.pending
            || picker.field.read(cx).is_composing()
            || picker.matches.get(picker.cursor) != Some(&index)
        {
            return;
        }
        let Some(source) = picker.compare.as_mut() else {
            return;
        };
        let Some(right) = picker.refs.get(index).cloned() else {
            return;
        };
        let left = source.item.clone();
        source.error = None;
        picker.filter.next();
        let cancel = picker.filter.token.clone();
        let owner = picker.field.clone();
        picker.pending = true;
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = cancel.clone();
            let target = repo.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    check_pair(&target, &left, &right, &worker).map(|()| (left, right))
                })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                let same = s.tabs.get(s.active).is_some_and(|t| {
                    t.id == id && t.repo.as_ref().is_some_and(|r| r.same_checkout(&repo))
                });
                if cancel.is_cancelled() {
                    return;
                }
                let Some(picker) = s
                    .comparison_ref_slot()
                    .and_then(Option::as_mut)
                    .filter(|p| p.field == owner)
                else {
                    return;
                };
                picker.pending = false;
                let answer = if same {
                    result
                } else {
                    Err("工作树已改变，请返回后重新选择。")
                };
                match answer {
                    Ok((a, b)) => {
                        let title = format!("{} → {}", label(&a), label(&b));
                        s.compare_oid(a.id, b.id, title, w, cx);
                        s.tabs[s.active].report_history("reference-compare");
                    }
                    Err(message) => {
                        if let Some(context) = &mut picker.compare {
                            context.error = Some(message)
                        }
                        picker.field.focus_handle(cx).focus(w, cx);
                        crate::worker::trace(s.startup, "reference-compare-refused");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Ref, RefKind, label, live};

    fn named(kind: RefKind, full_name: &str, id: &str) -> Ref {
        Ref {
            name: "topic".into(),
            full_name: full_name.into(),
            kind,
            id: id.into(),
            current: false,
            upstream: None,
        }
    }

    #[test]
    fn same_short_name_does_not_merge_a_tag_and_a_branch() {
        let branch = named(RefKind::Local, "refs/heads/topic", "a");
        let tag = named(RefKind::Tag, "refs/tags/topic", "b");
        let moved = named(RefKind::Local, "refs/heads/topic", "b");
        assert_ne!(label(&branch), label(&tag));
        assert!(live(&[branch.clone(), tag.clone()], &branch));
        assert!(!live(std::slice::from_ref(&tag), &moved));
        assert!(!live(&[tag, moved], &branch));
    }
}
