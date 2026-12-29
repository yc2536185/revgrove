use super::*;
use revgrove_git::{
    CancelToken,
    journal::{Request as JournalRequest, Task},
};
use revgrove_operations::{BatchAction, FilePlan};
use std::sync::OnceLock;

pub(crate) type FileRead = Arc<OnceLock<Result<revgrove_operations::FileView, String>>>;

pub(super) struct FileReview {
    pub change: Change,
    pub staged: bool,
    cancel: CancelToken,
    approval: Option<Box<FilePlan>>,
}

impl Drop for FileReview {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl FileReview {
    pub fn begin(tab: &Tab, id: u64, cx: &mut Context<Shell>) -> Result<Self, String> {
        let invalid = || "无法核对当前文件预览，请关闭并刷新".to_owned();
        let repo = tab.repo.clone().ok_or_else(invalid)?;
        let change = tab
            .file
            .and_then(|i| tab.files.get(i))
            .cloned()
            .ok_or_else(invalid)?;
        if !tab.show_local || change.is_conflicted() {
            return Err(invalid());
        }
        let read = tab.file_view.clone().ok_or_else(invalid)?;
        let patch = tab.patch.clone();
        let options = tab.options;
        let key = tab.key(Scope::File);
        let cancel = CancelToken::new();
        let token = cancel.clone();
        cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let stamp = read
                        .get()
                        .ok_or_else(invalid)?
                        .as_ref()
                        .map_err(Clone::clone)?;
                    JournalRequest::new(key.0, Task::Preview).run(|| {
                        Operations::new(&repo, &worker)
                            .file_preview(stamp, patch.as_deref().map(|doc| (doc, options)))
                            .map(Box::new)
                            .map_err(|e| e.to_string())
                    })
                })
                .await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                if s.actions.page != Some(Op::File) || s.actions.check_id != id {
                    return;
                }
                let Some(review) = s.actions.file_review.as_mut() else {
                    return;
                };
                let current = s
                    .tabs
                    .get(s.active)
                    .filter(|t| t.key(Scope::File) == key && t.show_local && !t.preview_locked());
                match outcome {
                    Ok(plan) if current.is_some_and(|t| review.matches(t, &plan)) => {
                        review.approval = Some(plan);
                        trace(s.startup, "stage-file-ready");
                    }
                    result => {
                        s.actions.error = result.err().unwrap_or_else(invalid);
                        trace(s.startup, "stage-file-rejected");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        Ok(Self {
            change,
            staged: tab.staged,
            cancel,
            approval: None,
        })
    }
    pub fn ready(&self) -> bool {
        self.approval.is_some()
    }
    fn matches(&self, tab: &Tab, plan: &FilePlan) -> bool {
        let action = if self.staged {
            BatchAction::Unstage
        } else {
            BatchAction::Stage
        };
        self.staged == tab.staged
            && tab.show_local
            && plan.matches(action, &self.change)
            && tab.file.and_then(|i| tab.files.get(i)) == Some(&self.change)
    }
    pub fn take(&mut self, tab: &Tab) -> Option<Box<FilePlan>> {
        self.approval.take().filter(|plan| self.matches(tab, plan))
    }
}
