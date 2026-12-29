//! Manual, read-only investigation of historical commits. Only the bounded
//! decision journal is saved. Individual Git trials are private and disposable.
use super::*;
use crate::{
    glyph::{Glyph, glyph},
    ui::*,
};
use revgrove_diff::LineKind;
use revgrove_git::{
    CancelToken, Commit, HistoryQuery, HistoryScope,
    bisect::{Outcome, Session, Verdict},
};

#[path = "bisect_view.rs"]
mod view;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Saved {
    owner: PathBuf,
    good: String,
    bad: String,
    count: usize,
    when: i64,
    ended: bool,
    journal: String,
}

pub(crate) struct Dialog {
    tab: u64,
    repo: Repository,
    good: Entity<TextInput>,
    bad: Entity<TextInput>,
    choosing: Option<bool>,
    request: Request,
    session: Option<Session>,
    candidate: Option<Candidate>,
    file: Option<usize>,
    patch: Option<DiffDocument>,
    history: bool,
    loading: bool,
    error: String,
    archive_error: String,
    picker_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    patch_scroll: UniformListScrollHandle,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.request.token.cancel();
    }
}

struct Candidate {
    commit: Commit,
    files: Vec<Change>,
    truncated: bool,
}

enum Query {
    Start(String, String),
    Replay(String),
    Vote(Session, Verdict),
    Undo(Session),
    Inspect(String),
    Diff(String, Change),
}
enum Answer {
    Progress(Session),
    Inspect(Candidate),
    Diff(DiffDocument),
}

impl Query {
    fn name(&self) -> &'static str {
        match self {
            Self::Start(..) => "started",
            Self::Replay(_) => "replayed",
            Self::Vote(_, choice) => choice.name(),
            Self::Undo(_) => "undo",
            Self::Inspect(_) => "candidate",
            Self::Diff(..) => "diff",
        }
    }

    fn fetch(self, r: &Repository, c: &CancelToken) -> Result<Answer, String> {
        let error = |e: revgrove_git::Error| e.to_string();
        Ok(match self {
            Self::Start(good, bad) => {
                Answer::Progress(r.bisect_start(&good, &bad, c).map_err(error)?)
            }
            Self::Replay(record) => Answer::Progress(r.bisect_replay(&record, c).map_err(error)?),
            Self::Vote(session, choice) => {
                Answer::Progress(r.bisect_mark(&session, choice, c).map_err(error)?)
            }
            Self::Undo(session) => Answer::Progress(r.bisect_undo(&session, c).map_err(error)?),
            Self::Inspect(id) => {
                let mut commit = None;
                let query = HistoryQuery {
                    scope: HistoryScope::Tip(id.clone()),
                    ..Default::default()
                };
                r.history_page(&query, 0, 1, c, |entry| commit = Some(entry))
                    .map_err(error)?;
                let commit = commit
                    .filter(|commit| commit.id == id)
                    .ok_or("无法读取候选提交")?;
                let mut files = r.changes(&DiffTarget::Commit(id), c).map_err(error)?;
                let truncated = files.len() > 4096;
                files.truncate(4096);
                Answer::Inspect(Candidate {
                    commit,
                    files,
                    truncated,
                })
            }
            Self::Diff(id, file) => {
                let patch = r
                    .diff_change(&DiffTarget::Commit(id), &file, c)
                    .map_err(error)?;
                if patch.len() > 4 * 1024 * 1024
                    || patch.iter().filter(|&&b| b == b'\n').take(50_001).count() > 50_000
                {
                    return Err("差异已超过 4 MiB 或 50,000 行，请浏览文件或打开完整差异。".into());
                }
                Answer::Diff(DiffDocument::parse(patch))
            }
        })
    }
}

impl Dialog {
    fn start_id(&self) -> Option<&str> {
        match self.session.as_ref()?.outcome() {
            Outcome::Testing { candidate, .. } | Outcome::FirstBad(candidate) => Some(candidate),
            Outcome::Inconclusive(ids) => ids.first().map(String::as_str),
        }
    }

    fn inspect_id(&self) -> Option<&str> {
        self.candidate
            .as_ref()
            .map(|item| item.commit.id.as_str())
            .or_else(|| self.start_id())
    }

    fn report(&self, event: &str) {
        use std::io::Write;
        let Some(path) = std::env::var_os("REVGROVE_BISECT_TRACE") else {
            return;
        };
        let (outcome, left) = match self.session.as_ref().map(Session::outcome) {
            None => ("setup", 0),
            Some(Outcome::Testing { remaining, .. }) => ("testing", *remaining),
            Some(Outcome::FirstBad(_)) => ("found", 1),
            Some(Outcome::Inconclusive(ids)) => ("ambiguous", ids.len()),
        };
        let data = serde_json::json!({
            "event":event,"outcome":outcome,"remaining":left,"id":self.inspect_id(),
            "decisions":self.session.as_ref().map_or(0,|s|s.decisions().len()),
            "files":self.candidate.as_ref().map_or(0,|c|c.files.len()),
            "lines":self.patch.as_ref().map_or(0,DiffDocument::len),
        });
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
        {
            let _ = writeln!(f, "{data}");
        }
    }
}

impl Shell {
    pub fn open_bisect(&mut self, id: String, w: &mut Window, cx: &mut Context<Self>) {
        if self.actions.busy || self.plan.is_some() || self.actions.page.is_some() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = tab.repo.clone() else { return };
        let Some(head) = repo.head.as_ref() else {
            return;
        };
        let good = if &id == head { "" } else { &id };
        self.menu = None;
        self.bisection = Some(Dialog {
            tab: tab.id,
            good: TextInput::prefilled("已知正常的完整提交 ID", good, 1, cx),
            bad: TextInput::prefilled("已知异常的完整提交 ID", head, 1, cx),
            repo,
            choosing: None,
            request: Request::default(),
            session: None,
            candidate: None,
            file: None,
            patch: None,
            history: false,
            loading: false,
            error: String::new(),
            archive_error: String::new(),
            picker_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            patch_scroll: UniformListScrollHandle::new(),
        });
        self.focus.focus(w, cx);
        if let Some(dialog) = &self.bisection {
            dialog.report("opened");
        }
        cx.notify();
    }

    fn remember_bisect(&mut self, ended: bool) {
        let Some(dialog) = &mut self.bisection else {
            return;
        };
        let Some(session) = &dialog.session else {
            return;
        };
        dialog.archive_error.clear();
        // A user can override REVGROVE_DATA_DIR. Do not store a journal in the
        // very checkout or administrative directory being investigated.
        let outside = self.transient
            || crate::settings::settings_path()
                .and_then(|path| path.parent()?.canonicalize().ok())
                .is_some_and(|base| {
                    [
                        &dialog.repo.root,
                        &dialog.repo.git_dir,
                        &dialog.repo.common_dir,
                    ]
                    .iter()
                    .all(|root| {
                        root.canonicalize()
                            .is_ok_and(|path| !base.starts_with(path))
                    })
                });
        if !outside || (!self.transient && self.settings.error.is_some()) {
            dialog.archive_error = "会话目录不可用或位于当前仓库内，未保存本次判定。".into();
            return;
        }
        let saved = Saved {
            owner: dialog.repo.git_dir.clone(),
            good: session.good().into(),
            bad: session.bad().into(),
            count: session.decisions().len(),
            when: chrono::Local::now().timestamp(),
            ended,
            journal: session.record(),
        };
        self.settings
            .bisections
            .retain(|s| s.owner != saved.owner || s.good != saved.good || s.bad != saved.bad);
        self.settings.bisections.insert(0, saved);
        self.settings.bisections.truncate(16);
        if let Err(e) = self.settings.save() {
            dialog.archive_error = format!("未能保存判定记录 · {e}");
        }
    }

    fn close_bisect(&mut self, ended: bool, w: &mut Window, cx: &mut Context<Self>) {
        if ended {
            self.remember_bisect(true);
        }
        if let Some(dialog) = self.bisection.take() {
            dialog.report(if ended { "ended" } else { "closed" });
            if !dialog.archive_error.is_empty() {
                self.notice = dialog.archive_error.clone();
            } else if ended {
                self.notice = "已结束二分定位，当前工作树保持不变".into();
            }
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    fn bisect_begin(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.bisection else {
            return;
        };
        if dialog.loading
            || dialog.good.read(cx).is_composing()
            || dialog.bad.read(cx).is_composing()
        {
            return;
        }
        let good = dialog.good.read(cx).content.trim().to_owned();
        let bad = dialog.bad.read(cx).content.trim().to_owned();
        self.focus.focus(w, cx);
        self.bisect_request(Query::Start(good, bad), cx);
    }

    fn bisect_file(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.bisection else {
            return;
        };
        if dialog.loading {
            return;
        }
        let Some(candidate) = &dialog.candidate else {
            return;
        };
        let Some(file) = candidate.files.get(index).cloned() else {
            return;
        };
        let id = candidate.commit.id.clone();
        dialog.file = Some(index);
        self.bisect_request(Query::Diff(id, file), cx);
    }

    fn bisect_mark(&mut self, choice: Verdict, cx: &mut Context<Self>) {
        let Some(dialog) = &self.bisection else {
            return;
        };
        let Some(session) = dialog
            .session
            .as_ref()
            .filter(|s| matches!(s.outcome(), Outcome::Testing { .. }))
        else {
            return;
        };
        if !dialog.loading {
            self.bisect_request(Query::Vote(session.clone(), choice), cx);
        }
    }

    fn bisect_request(&mut self, query: Query, cx: &mut Context<Self>) {
        let Some(d) = &mut self.bisection else { return };
        if d.loading {
            return;
        }
        d.request.next();
        d.loading = true;
        d.error.clear();
        d.choosing = None;
        d.history = false;
        if matches!(query, Query::Diff(..)) {
            d.patch = None;
            d.patch_scroll = UniformListScrollHandle::new();
        }
        let tab = d.tab;
        let repo = d.repo.clone();
        let token = d.request.token.clone();
        let key = d.request.generation;
        let event = query.name();
        cx.spawn(async move |this, cx| {
            let worker = token.clone();
            let result = cx
                .background_executor()
                .spawn(async move { query.fetch(&repo, &worker) })
                .await;
            if token.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |s, cx| {
                let Some(d) = &mut s.bisection else {
                    return;
                };
                if d.tab != tab
                    || d.request.generation != key
                    || s.tabs.get(s.active).is_none_or(|t| t.id != tab)
                {
                    return;
                }
                d.loading = false;
                match result {
                    Err(error) => {
                        d.error = error;
                        d.report("error");
                    }
                    Ok(Answer::Progress(session)) => {
                        d.session = Some(session);
                        d.candidate = None;
                        d.file = None;
                        d.patch = None;
                        d.report(event);
                        let id = d.start_id().map(str::to_owned);
                        s.remember_bisect(false);
                        if let Some(id) = id {
                            s.bisect_request(Query::Inspect(id), cx);
                        }
                    }
                    Ok(Answer::Inspect(candidate)) => {
                        let has_files = !candidate.files.is_empty();
                        d.file = None;
                        d.patch = None;
                        d.files_scroll = UniformListScrollHandle::new();
                        d.candidate = Some(candidate);
                        d.report(event);
                        if has_files {
                            s.bisect_file(0, cx);
                        }
                    }
                    Ok(Answer::Diff(doc)) => {
                        d.patch = Some(doc);
                        d.report(event);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn bisect_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = &mut self.bisection else {
            return false;
        };
        if dialog.good.read(cx).is_composing() || dialog.bad.read(cx).is_composing() {
            return true;
        }
        match event.keystroke.key.as_str() {
            "escape" if dialog.choosing.is_some() || dialog.history => {
                dialog.choosing = None;
                dialog.history = false;
                cx.notify();
            }
            "escape" => self.close_bisect(false, w, cx),
            "tab" if dialog.session.is_none() => {
                if dialog.good.focus_handle(cx).is_focused(w) {
                    dialog.bad.focus_handle(cx).focus(w, cx);
                } else {
                    dialog.good.focus_handle(cx).focus(w, cx);
                }
            }
            "enter" if !event.is_held && dialog.session.is_none() => self.bisect_begin(w, cx),
            "z" if event.keystroke.modifiers.control && !event.is_held && !dialog.loading => {
                if let Some(session) = dialog
                    .session
                    .as_ref()
                    .filter(|s| !s.decisions().is_empty())
                {
                    let action = Query::Undo(session.clone());
                    self.bisect_request(action, cx);
                }
            }
            _ => {}
        }
        true
    }
}
