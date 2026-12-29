//! Explicit local navigation. Resolve only a clicked token and recheck its
//! source generation after the asynchronous object lookup.
use super::*;
use revgrove_git::ErrorKind;

pub(crate) fn id_candidate(s: &str, max: usize) -> bool {
    (7..=max.min(64)).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn resolve_local_commit(
    repo: &Repository,
    text: &str,
    cancel: &CancelToken,
) -> Result<String, &'static str> {
    if !id_candidate(text, 64) {
        return Err("请输入 7 至 64 位十六进制提交 ID。");
    }
    // Use the same object-level disambiguation as the global ID search.
    // Annotated tag objects must never silently peel to another ID.
    let current = repo
        .git()
        .open(&repo.root, cancel)
        .map_err(|_| "无法核对原仓库。")?;
    if !repo.same_checkout(&current) {
        return Err("工作树已变化，请重新打开。");
    }
    let query = HistoryQuery {
        search: Some(HistorySearch::Id(text.to_owned())),
        ..Default::default()
    };
    let mut found = None;
    current
        .history_page(&query, 0, 1, cancel, |commit| found = Some(commit.id))
        .map_err(|e| match e.kind {
            ErrorKind::InvalidRevision => "对象 ID 不唯一，请用完整提交 ID 定位。",
            _ => "无法核对本地提交，当前视图未改变。",
        })?;
    found.ok_or("本地没有这个提交，或该 ID 指向其他类型的对象。")
}

impl Tab {
    pub(crate) fn palette_id_key(&self, text: &str) -> Option<worker::Key> {
        let max = self.repo.as_ref()?.head.as_deref().map_or(64, str::len);
        let owner = self.key(Scope::History);
        (id_candidate(text, max) && self.still_showing(owner)).then_some(owner)
    }

    pub(super) fn still_showing(&self, owner: worker::Key) -> bool {
        self.key(owner.1) == owner
            && !self.loading
            && (!self.show_local || owner.1 == Scope::History)
            && !self.demo
            && !self.panel.filtering
            && self.panel.due.is_none()
            && self.panel.menu.is_none()
            && self.panel.picker.is_none()
            && self.panel.selection.is_none()
            && match owner.1 {
                Scope::History => !self.panel.trail.restoring(),
                Scope::Metadata => self.detail_open && self.details().is_some(),
                Scope::Detail => matches!(self.target, Some(DiffTarget::Range(..))),
                _ => false,
            }
    }
}

impl Shell {
    pub(crate) fn locate_local_id(
        &mut self,
        owner: worker::Key,
        text: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_open() || self.overview || self.search.read(cx).is_composing() {
            return;
        }
        let Some(t) = self
            .tabs
            .get_mut(self.active)
            .filter(|t| t.still_showing(owner))
        else {
            return;
        };
        let Some(repo) = t.repo.clone() else { return };
        // A slow lookup must not interrupt a new visit to the same tab or
        // replace a different selection that happened after pressing Enter.
        let selected = (t.visited, t.key(Scope::Detail));
        t.panel.locator.next();
        let cancel = t.panel.locator.token.clone();
        self.focus.focus(w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let worker = cancel.clone();
            let answer = cx
                .background_executor()
                .spawn(async move { resolve_local_commit(&repo, &text, &worker) })
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let _ = this.update_in(cx, |s, w, cx| {
                if cancel.is_cancelled()
                    || !s.can_open()
                    || s.overview
                    || s.tabs.get(s.active).is_none_or(|t| {
                        !t.still_showing(owner) || (t.visited, t.key(Scope::Detail)) != selected
                    })
                {
                    return;
                }
                match answer {
                    Ok(id) => {
                        s.jump(&id, w, cx);
                        crate::worker::trace(s.startup, "local-commit-located");
                    }
                    Err(message) => {
                        s.notice = message.into();
                        crate::worker::trace(s.startup, "local-commit-refused");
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
    use super::id_candidate;
    #[test]
    fn candidates_accept_only_hexadecimal_object_ids() {
        for bad in [
            "",
            "123456",
            "HEAD",
            "--all",
            "abcdef01^1",
            " abcdef0",
            "abcdef0:out",
            &"a".repeat(65),
        ] {
            assert!(!id_candidate(bad, 64));
        }
        assert!(id_candidate("AaBbCC7", 40));
        assert!(id_candidate(&"f".repeat(64), 64));
        assert!(!id_candidate(&"a".repeat(41), 40));
    }
}
