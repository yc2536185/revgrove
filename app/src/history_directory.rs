//! Directory history has two independent scopes: commits touching a path,
//! then (optionally) only changes in that directory on the chosen commit.
use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Directory {
    pub(super) tip: String,
    pub(super) path: PathBuf,
    pub(super) all: bool,
}

impl Directory {
    pub(super) fn matches(&self, query: &HistoryQuery) -> bool {
        matches!(&query.scope,HistoryScope::Tip(id) if id==&self.tip)
            && matches!(&query.search,Some(HistorySearch::Path(path)) if path==&self.path)
    }
}

fn in_folder(change: &revgrove_git::Change, dir: &Path) -> bool {
    change.path.starts_with(dir)
        || change
            .old_path
            .as_ref()
            .is_some_and(|path| path.starts_with(dir))
}

impl Tab {
    fn history_folder(&self) -> Option<&Directory> {
        let dir = self.panel.directory.as_ref()?;
        (!self.show_local
            && self.custom_compare.is_none()
            && dir.matches(&self.history.query)
            && matches!(self.target, Some(DiffTarget::Commit(_))))
        .then_some(dir)
    }

    pub(crate) fn scope_history_files(&mut self) {
        let Some(dir) = self.history_folder() else {
            return;
        };
        if !dir.all {
            let folder = dir.path.clone();
            if self.inspect_target.is_some() {
                // An explicit file-history jump takes precedence over filtering.
                if let Some(scope) = &mut self.panel.directory {
                    scope.all = true;
                }
            } else {
                self.files.retain(|change| in_folder(change, &folder));
            }
        }
        self.report_history("directory-files");
    }
}

impl Shell {
    pub(crate) fn directory_filter(
        &self,
        t: &Tab,
        p: Colors,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let dir = t.history_folder().filter(|_| !t.detail_open)?;
        let (id, title, help) = if dir.all {
            (
                "history-directory-only",
                "只看目录",
                "当前显示全部变更，点击限制为此目录",
            )
        } else {
            (
                "history-directory-all",
                "显示全部",
                "只显示此目录的变更，点击显示提交的全部文件",
            )
        };
        let path = dir.path.clone();
        let enabled = !t.loading && !t.panel.filtering;
        Some(
            btn(id, p, !dir.all)
                .px_1()
                .child(title)
                .tooltip(tip(format!("{help}\n{}", path.display()), p))
                .when(!enabled, |b| b.opacity(0.45))
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |s, _, w, cx| {
                        let Some(t) = s.tabs.get_mut(s.active) else {
                            return;
                        };
                        if t.loading || t.history_folder().is_none_or(|d| d.path != path) {
                            return;
                        }
                        if let Some(i) = t.selected
                            && let Some(scope) = t.panel.directory.as_mut()
                        {
                            scope.all = !scope.all;
                            t.choose(i, false, &s.jobs);
                            s.focus.focus(w, cx);
                            cx.notify();
                        }
                    }))
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Path, in_folder};
    #[test]
    fn folder_matches_components_on_both_sides_of_a_rename() {
        let touches = |old: &str, new: &str| {
            in_folder(
                &revgrove_git::Change {
                    path: new.into(),
                    old_path: Some(old.into()),
                    index: 'R',
                    worktree: ' ',
                },
                Path::new("目录/src"),
            )
        };
        assert!(touches("目录/src/file", "new"));
        assert!(touches("outside", "目录/src/sub/test"));
        assert!(!touches("目录/src-old/file", "目录/src2/test"));
    }
}
