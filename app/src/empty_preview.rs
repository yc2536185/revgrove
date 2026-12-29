//! Keep a finished empty file list distinct from a pending or failed read.
//! Results are scoped to the same requests as changes and file contents.
use super::*;

#[derive(Default)]
pub(crate) struct DetailReads {
    empty: Option<(worker::Key, bool)>,
    failed: Option<worker::Key>,
}

impl DetailReads {
    pub(crate) fn files(&mut self, key: worker::Key, empty: bool, restricted: bool) {
        self.empty = empty.then_some((key, restricted));
    }
    pub(crate) fn failed(&mut self, key: worker::Key) {
        if matches!(key.1, Scope::File | Scope::Detail) {
            self.failed = Some(key);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Message {
    Loading,
    Failed,
    LocalStatus,
    NoWorking,
    NoStaged,
    ChooseCommit,
    EmptyHistory,
    OutsideFolder,
    Identical,
    EmptyCommit,
    ChooseFile,
}
impl Message {
    fn caption(self) -> (&'static str, &'static str, &'static str, Glyph) {
        use Message::*;
        match self {
            Loading => ("diff-loading", "正在读取差异…", "", Glyph::Clock),
            Failed => (
                "diff-read-failed",
                "未能读取差异",
                "请查看下方错误信息，检查工作树后重试。",
                Glyph::Warning,
            ),
            LocalStatus => (
                "diff-status-missing",
                "尚未获取工作区状态",
                "",
                Glyph::Clock,
            ),
            NoWorking => ("diff-clean", "工作区没有未暂存的修改", "", Glyph::Check),
            NoStaged => ("diff-index-empty", "暂存区为空", "", Glyph::Layers),
            ChooseCommit => (
                "diff-pick-commit",
                "请选择一条提交",
                "选择提交后可查看它的文件变化。",
                Glyph::History,
            ),
            EmptyHistory => (
                "diff-no-history",
                "当前范围没有提交",
                "可切换历史范围或清除搜索条件。",
                Glyph::History,
            ),
            OutsideFolder => (
                "diff-directory-empty",
                "当前目录中没有文件变化",
                "可在上方选择“显示全部”，查看本次提交的其他目录。",
                Glyph::Folder,
            ),
            Identical => (
                "diff-identical",
                "两个版本没有文件差异",
                "提交 ID 和历史仍可能不同。",
                Glyph::Check,
            ),
            EmptyCommit => (
                "diff-empty-commit",
                "此提交没有文件变化",
                "",
                Glyph::History,
            ),
            ChooseFile => ("diff-pick-file", "请选择变更文件", "", Glyph::File),
        }
    }
}
impl Tab {
    fn empty_message(&self) -> Message {
        use Message::*;
        if self.detail_reads.failed.is_some_and(|k| k == self.key(k.1)) {
            return Failed;
        }
        if self.file.is_some() {
            return Loading;
        }
        if self.show_local {
            if self.status.is_none() {
                return LocalStatus;
            }
            return if !self.files.is_empty() {
                ChooseFile
            } else if self.staged {
                NoStaged
            } else {
                NoWorking
            };
        }
        if self.repo.is_none() && !self.demo && !self.problem.is_empty() {
            return Failed;
        }
        if !self.files.is_empty() {
            return ChooseFile;
        }
        if let Some((key, filtered)) = self.detail_reads.empty
            && key == self.key(Scope::Detail)
        {
            if filtered {
                return OutsideFolder;
            }
            return if matches!(self.target, Some(DiffTarget::Range(..))) {
                Identical
            } else {
                EmptyCommit
            };
        }
        if self.loading || self.target.is_some() || self.demo {
            return Loading;
        }
        if self.visible.is_empty() {
            EmptyHistory
        } else {
            ChooseCommit
        }
    }
}

impl Shell {
    pub(super) fn preview_notice(&self, p: Colors, cx: &Context<Self>) -> impl IntoElement + use<> {
        let t = &self.tabs[self.active];
        let failure = t.empty_message();
        let (id, title, note, icon) = failure.caption();
        let key = t.key(Scope::Detail);
        let other = matches!(failure, Message::NoStaged | Message::NoWorking)
            && t.status.as_deref().is_some_and(|v| !v.is_empty());
        let marker: ElementId = id.into();
        probe::instrument(
            col()
                .id(marker.clone())
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .p_3()
                .gap_2()
                .items_center()
                .justify_center()
                .child(div().text_color(rgb(p.dim)).child(draw(icon, 23.)))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .when(!note.is_empty(), |d| {
                    d.child(div().text_color(rgb(p.dim)).text_size(px(12.)).child(note))
                })
                .when(other, |d| {
                    d.child(
                        btn("diff-other-side", p, false)
                            .child(if t.staged {
                                "查看工作区"
                            } else {
                                "查看暂存区"
                            })
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if let Some(t) = s.tabs.get_mut(s.active)
                                    && t.show_local
                                    && t.key(Scope::Detail) == key
                                {
                                    t.local(!t.staged, &s.jobs);
                                    s.focus.focus(w, cx);
                                    cx.notify();
                                }
                            })),
                    )
                })
                .when(
                    failure == Message::EmptyCommit && t.selected.is_some(),
                    |d| {
                        d.child(
                            btn("empty-commit-details", p, false)
                                .child("查看提交说明")
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    if let Some(t) = s.tabs.get_mut(s.active)
                                        && t.key(Scope::Detail) == key
                                    {
                                        t.show_details(true, &s.jobs);
                                        s.focus.focus(w, cx);
                                        cx.notify();
                                    }
                                })),
                        )
                    },
                )
                .when(failure == Message::Failed, |d| {
                    d.child(
                        btn("diff-reader-retry", p, false)
                            .child("刷新")
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if s.tabs
                                    .get(s.active)
                                    .is_some_and(|t| t.key(Scope::Detail) == key)
                                {
                                    s.invoke(Command::Refresh, w, cx);
                                }
                            })),
                    )
                }),
            &marker,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{DiffTarget, Message, Scope, Tab};
    #[test]
    fn no_changes_requires_a_matching_completed_query() {
        let mut tab = Tab {
            target: Some(DiffTarget::Range("a".into(), "b".into())),
            ..Default::default()
        };
        assert_eq!(tab.empty_message(), Message::Loading);
        let key = tab.key(Scope::Detail);
        tab.detail_reads.files(key, true, false);
        assert_eq!(tab.empty_message(), Message::Identical);
        tab.detail_reads.files(key, true, true);
        assert_eq!(tab.empty_message(), Message::OutsideFolder);
        tab.detail_reads.failed(key);
        assert_eq!(tab.empty_message(), Message::Failed);
        tab.requests[1].next();
        assert_eq!(tab.empty_message(), Message::Loading);
        tab.target = Some(DiffTarget::Commit("c".into()));
        tab.detail_reads.files(tab.key(Scope::Detail), true, false);
        assert_eq!(tab.empty_message(), Message::EmptyCommit);
    }
    #[test]
    fn missing_status_and_empty_sides_are_distinct() {
        let mut tab = Tab {
            show_local: true,
            ..Default::default()
        };
        assert_eq!(tab.empty_message(), Message::LocalStatus);
        tab.status = Some(Vec::new().into());
        assert_eq!(tab.empty_message(), Message::NoWorking);
        tab.staged = true;
        assert_eq!(tab.empty_message(), Message::NoStaged);
    }
}
