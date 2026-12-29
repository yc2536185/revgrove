//! The left endpoint is Git's actual tracked ref. The right endpoint is the
//! selected local branch, which need not be checked out in this worktree.
use super::super::branches::endpoint;
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpstreamAction {
    Compare,
    Include,
    Exclude,
}

impl Hub {
    fn mapped_upstream(&self, local: &Ref) -> Option<&str> {
        if self.page != Page::Branches || local.kind != RefKind::Local || self.picks.is_some() {
            return None;
        }
        self.links.directory.as_ref()?.upstream(&local.name)
    }

    pub(super) fn upstream_controls(
        &self,
        detail: Detail,
        local: &Ref,
        p: Colors,
        cx: &Context<Shell>,
    ) -> Option<Div> {
        let full = self.mapped_upstream(local)?;
        let Some(upstream) = endpoint(&self.references, local, full) else {
            return Some(line(p, "上游", format!("{full} · 本地无可用的上游分支")));
        };
        let mut actions = row().flex_wrap().gap_2();
        for (action, key, label, glyph, help) in [
            (
                UpstreamAction::Compare,
                "ref-compare-upstream",
                "比较上游 → 本地",
                Glyph::Split,
                "只比较本地提交，不抓取或切换分支。",
            ),
            (
                UpstreamAction::Include,
                "ref-include-upstream",
                "包含分支和上游",
                Glyph::Filter,
                "将两端一起加入包含范围，显示可从这些引用到达的提交。",
            ),
            (
                UpstreamAction::Exclude,
                "ref-exclude-upstream",
                "排除分支和上游",
                Glyph::Filter,
                "只排除这两个遍历起点，其他引用仍可到达的提交会保留。",
            ),
        ] {
            actions = actions.child(
                entry(key, label, glyph, p)
                    .tooltip(tip(
                        format!(
                            "{} → {}\n{} → {}\n{help}",
                            full, local.full_name, upstream.id, local.id
                        ),
                        p,
                    ))
                    .on_click(detail.click(cx, move |s, e, w, cx| {
                        if e.click_count() == 1 {
                            s.check_hub_upstream(detail.index, action, w, cx);
                        }
                    })),
            );
        }
        let mut controls = col()
            .gap_2()
            .child(line(p, "上游", format!("{full} · {}", short(&upstream.id))))
            .child(actions);
        if let Some(message) = self.upstream_notice {
            controls = controls.child(
                probe::instrument(
                    div().id("ref-upstream-notice"),
                    &"ref-upstream-notice".into(),
                )
                .text_color(rgb(p.accent))
                .child(message),
            );
        }
        Some(controls)
    }
}

impl Shell {
    fn check_hub_upstream(
        &mut self,
        index: usize,
        action: UpstreamAction,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(h), Some(tab)) = (self.hub.as_mut(), self.tabs.get(self.active)) else {
            return;
        };
        let Some(local) = h.references.get(index).cloned() else {
            return;
        };
        let Some(upstream) = h
            .mapped_upstream(&local)
            .and_then(|full| endpoint(&h.references, &local, full))
            .cloned()
        else {
            return;
        };
        // If the operation finds a stale mapping, the old row count must
        // not return with the warning. Validate again before reusing it.
        h.distances.reset();
        renew_request(&mut h.request, &mut self.next);
        h.loading = true;
        h.upstream_notice = Some("正在核对本地分支和上游…");
        let owner = Detail::new(h, tab, index);
        let repo = h.source.clone();
        let cancel = h.request.token.clone();
        let query = h.query.entity_id();
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let worker = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    history::ReferencePicker::check_upstream(&repo, &upstream, &local, &worker)?;
                    if action == UpstreamAction::Compare && upstream.id == local.id {
                        return Err("上游和本地分支指向同一条提交，没有快照差异。");
                    }
                    Ok((upstream, local))
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(h) = s.hub.as_mut().filter(|h| {
                    !cancel.is_cancelled()
                        && h.query.entity_id() == query
                        && h.request.generation == owner.listing.request
                }) else {
                    return;
                };
                h.loading = false;
                h.upstream_notice = None;
                cx.notify();
                if !owner.current(s, cx)
                    || s.actions.page.is_some()
                    || s.session_warning.is_some()
                    || s.draft_review.is_some()
                    || s.input_menu.is_some()
                {
                    trace(s.startup, "upstream-action-stale");
                    return;
                }
                match result {
                    Ok((upstream, local)) if action == UpstreamAction::Compare => {
                        s.show_upstream_comparison(upstream, local, w, cx);
                    }
                    Ok((upstream, local)) => {
                        s.close_hub(w, cx);
                        s.leave_overview();
                        s.filter_history_names(
                            [local.full_name, upstream.full_name],
                            action == UpstreamAction::Exclude,
                            w,
                            cx,
                        );
                        trace(s.startup, "upstream-filter");
                    }
                    Err(error) => {
                        if let Some(h) = &mut s.hub {
                            h.upstream_notice = Some(error);
                        }
                        trace(s.startup, "upstream-action-refused");
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Ref, RefKind, endpoint};

    #[test]
    fn exact_tracking_names_never_fall_back_to_tags_or_coincident_tips() {
        let reference = |kind, prefix: &str| Ref {
            name: "topic".into(),
            kind,
            full_name: format!("refs/{prefix}/topic"),
            id: "same".into(),
            current: false,
            upstream: Some("topic".into()),
        };
        let mut local = reference(RefKind::Local, "heads");
        local.full_name = "refs/heads/local".into();
        local.name = "local".into();
        let refs = [
            reference(RefKind::Local, "heads"),
            reference(RefKind::Remote, "remotes"),
            reference(RefKind::Tag, "tags"),
        ];
        for item in &refs[..2] {
            assert_eq!(endpoint(&refs, &local, &item.full_name), Some(item));
            assert!(endpoint(&refs, item, &item.full_name).is_none());
        }
        assert!(endpoint(&refs, &local, "topic").is_none());
        assert!(endpoint(&refs, &local, "refs/tags/topic").is_none());
        assert!(endpoint(&refs[1..], &local, "refs/heads/topic").is_none());
        assert!(endpoint(&refs, &refs[1], "refs/heads/topic").is_none());
    }
}
