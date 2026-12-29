//! Checkout-bound settings editor. No generic Git configuration or shell
//! strings are accepted. Only the operation layer builds Git arguments.
mod view;

use super::*;
use crate::review::{Review, ReviewId};
use revgrove_git::CancelToken;
use revgrove_operations::{
    ConfigKey, IgnoreAction, IgnorePlan, IgnoreRules, Operations, RepositorySettings, SettingEdit,
    SettingsPlan, literal_ignore_rule,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Identity,
    Endings,
    Branches,
    Exclude,
}

enum Plan {
    Config(Box<SettingsPlan>),
    Ignore(Box<IgnorePlan>),
}

impl Plan {
    fn summary(&self) -> &str {
        match self {
            Self::Config(plan) => plan.summary(),
            Self::Ignore(plan) => plan.summary(),
        }
    }
}

enum Job {
    Read,
    Edit(Vec<SettingEdit>),
    Ignore(IgnoreAction),
    Apply(Arc<Plan>),
}

type LocalRules = Result<IgnoreRules, String>;

enum Response {
    Loaded(Box<(Repository, RepositorySettings, LocalRules)>),
    Confirm(Arc<Plan>),
    Settings(RepositorySettings, String),
    Rules(LocalRules, String),
}

impl Job {
    fn run(self, repo: Repository, token: &CancelToken) -> revgrove_git::Result<Response> {
        let ops = Operations::new(&repo, token);
        let read_rules = |ops: &Operations<'_>| ops.local_ignore_rules().map_err(|e| e.to_string());
        Ok(match self {
            Job::Read => {
                let current = repo.git().open(&repo.root, token).map_err(|mut e| {
                    e.message = "无法重新确认当前仓库，请刷新后重试".into();
                    e
                })?;
                if current.git_dir != repo.git_dir || current.common_dir != repo.common_dir {
                    return Err(revgrove_git::Error {
                        kind: revgrove_git::ErrorKind::InvalidInput,
                        message: "仓库身份已变化，无法继续".into(),
                        code: None,
                    });
                }
                let fresh = Operations::new(&current, token);
                let settings = fresh.repository_settings()?;
                let rules = read_rules(&fresh);
                Response::Loaded(Box::new((current, settings, rules)))
            }
            Job::Edit(edits) => Response::Confirm(Arc::new(Plan::Config(Box::new(
                ops.settings_preview(&edits)?,
            )))),
            Job::Ignore(action) => Response::Confirm(Arc::new(Plan::Ignore(Box::new(
                ops.ignore_preview(action)?,
            )))),
            Job::Apply(plan) => match plan.as_ref() {
                Plan::Config(config) => {
                    let message = ops.settings_execute(config)?;
                    let settings = ops.repository_settings().map_err(|mut e| {
                        e.message = "本地配置已保存，但重新读取失败，请关闭后刷新".into();
                        e
                    })?;
                    Response::Settings(settings, message)
                }
                Plan::Ignore(ignore) => {
                    let message = ops.ignore_execute(ignore)?;
                    Response::Rules(read_rules(&ops), message)
                }
            },
        })
    }
}

struct Run {
    token: CancelToken,
    writing: bool,
}

pub(crate) struct Dialog {
    tab: u64,
    repo: Repository,
    page: Page,
    settings: Option<RepositorySettings>,
    rules: Option<Arc<LocalRules>>,
    name: Entity<TextInput>,
    email: Entity<TextInput>,
    ignore: Entity<TextInput>,
    draft: BTreeMap<ConfigKey, Option<String>>,
    plan: Option<Review<Plan>>,
    run: Option<Arc<Run>>,
    error: String,
    notice: String,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if let Some(run) = &self.run
            && !run.writing
        {
            run.token.cancel();
        }
    }
}

impl Dialog {
    fn composing(&self, cx: &App) -> bool {
        [&self.name, &self.email, &self.ignore]
            .iter()
            .any(|value| value.read(cx).is_composing())
    }

    fn populate(&mut self, settings: RepositorySettings, w: &mut Window, cx: &mut Context<Shell>) {
        self.draft.clear();
        for (key, field) in [
            (ConfigKey::UserName, &self.name),
            (ConfigKey::UserEmail, &self.email),
        ] {
            let value = settings
                .get(key)
                .and_then(|row| row.local.clone())
                .unwrap_or_default();
            field.update(cx, |f, c| f.set_value(value, w, c));
        }
        self.settings = Some(settings);
    }

    fn edits(&self, cx: &App) -> Vec<SettingEdit> {
        let Some(loaded) = &self.settings else {
            return Vec::new();
        };
        let mut changes = self.draft.clone();
        for (key, input) in [
            (ConfigKey::UserName, &self.name),
            (ConfigKey::UserEmail, &self.email),
        ] {
            let Some(value) = loaded.get(key) else {
                continue;
            };
            let text = input.read(cx).content.trim().to_owned();
            // An unsupported or duplicate value is never silently cleared
            // just because the UI withheld it from the edit field.
            if value.duplicate
                || (text.is_empty() && value.local_hidden && !changes.contains_key(&key))
            {
                continue;
            }
            let next = (!text.is_empty()).then_some(text);
            if value.local_hidden || next != value.local {
                changes.insert(key, next);
            } else {
                changes.remove(&key);
            }
        }
        changes
            .into_iter()
            .map(|(key, value)| SettingEdit { key, value })
            .collect()
    }
}

impl Shell {
    pub(crate) fn open_repository_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.show_repository_settings(Page::Identity, None, w, cx);
    }

    pub(crate) fn open_local_ignore(
        &mut self,
        path: &Path,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.tabs.get(self.active).and_then(|t| t.repo.as_ref()) else {
            return;
        };
        let relative = if path.is_absolute() {
            let Ok(path) = path.strip_prefix(&repo.root) else {
                self.notice = "只能忽略当前仓库内的文件".into();
                cx.notify();
                return;
            };
            path
        } else {
            path
        };
        match literal_ignore_rule(relative) {
            Ok(rule) => self.show_repository_settings(Page::Exclude, Some(rule), w, cx),
            Err(e) => {
                self.notice = e.to_string();
                cx.notify();
            }
        }
    }

    fn show_repository_settings(
        &mut self,
        page: Page,
        prefill: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overview
            || self.actions.busy
            || self.repository_settings.is_some()
            || self.plan.is_some()
        {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(repo) = tab.repo.clone() else { return };
        self.menu = None;
        self.actions.page = None;
        self.repository_settings = Some(Dialog {
            tab: tab.id,
            repo,
            page,
            settings: None,
            rules: None,
            name: TextInput::create("本地姓名，留空继承", cx),
            email: TextInput::create("name@example.com", cx),
            ignore: TextInput::prefilled(
                "例如 /build/ 或 *.tmp",
                prefill.as_deref().unwrap_or_default(),
                1,
                cx,
            ),
            draft: BTreeMap::new(),
            plan: None,
            run: None,
            error: String::new(),
            notice: String::new(),
        });
        self.repository_settings_job(Job::Read, w, cx);
    }

    fn repository_settings_job(&mut self, job: Job, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.repository_settings else {
            return;
        };
        if self.actions.busy
            || d.run.is_some()
            || d.composing(cx)
            || (self.actions.readonly && !matches!(job, Job::Read))
        {
            return;
        }
        if !self.tabs.get(self.active).is_some_and(|tab| {
            tab.id == d.tab
                && tab
                    .repo
                    .as_ref()
                    .is_some_and(|r| r.git_dir == d.repo.git_dir)
        }) {
            d.error = "当前工作树已切换，请关闭后重试".into();
            d.plan = None;
            cx.notify();
            return;
        }
        let run = Arc::new(Run {
            token: CancelToken::new(),
            writing: matches!(job, Job::Apply(_)),
        });
        d.run = Some(run.clone());
        d.notice.clear();
        d.error.clear();
        self.actions.busy = run.writing;
        self.focus.focus(w, cx);
        let token = run.token.clone();
        let repo = d.repo.clone();
        let group =
            revgrove_git::journal::Request::new(d.tab, revgrove_git::journal::Task::Settings);
        let task = cx
            .background_executor()
            .spawn(async move { group.run(|| job.run(repo, &token)) });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(d) = s
                    .repository_settings
                    .as_mut()
                    .filter(|d| d.run.as_ref().is_some_and(|p| Arc::ptr_eq(p, &run)))
                else {
                    return;
                };
                d.run = None;
                if run.writing {
                    d.plan = None;
                    s.actions.busy = false;
                    s.activity.record_request(
                        Some(group),
                        match d.page {
                            Page::Exclude => "修改本地忽略",
                            _ => "更新仓库设置",
                        },
                        activity::Outcome::from_result(&result),
                    );
                    for tab in &mut s.tabs {
                        if tab.id == d.tab {
                            tab.refresh(&s.jobs);
                        } else if tab
                            .repo
                            .as_ref()
                            .is_some_and(|r| r.common_dir == d.repo.common_dir)
                        {
                            tab.stale = true;
                        }
                    }
                }
                match result {
                    Err(e) => {
                        d.error = e.to_string();
                        trace(s.startup, "repo-settings-rejected");
                    }
                    Ok(Response::Loaded(data)) => {
                        let (repo, settings, rules) = *data;
                        d.repo = repo;
                        d.rules = Some(Arc::new(rules));
                        d.populate(settings, w, cx);
                        trace(s.startup, "repo-settings-ready");
                    }
                    Ok(Response::Confirm(plan)) => {
                        d.plan = Some(Review::new(plan));
                        trace(s.startup, "repo-settings-preview-ready");
                    }
                    Ok(Response::Settings(settings, message)) => {
                        d.populate(settings, w, cx);
                        d.notice = message;
                        trace(s.startup, "repo-settings-applied");
                    }
                    Ok(Response::Rules(rules, message)) => {
                        d.rules = Some(Arc::new(rules));
                        d.ignore.update(cx, |f, c| f.reset(w, c));
                        d.notice = message;
                        trace(s.startup, "repo-ignore-applied");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn review_repository_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &self.repository_settings else {
            return;
        };
        let job = if d.page == Page::Exclude {
            Job::Ignore(IgnoreAction::Add(d.ignore.read(cx).content.to_string()))
        } else {
            Job::Edit(d.edits(cx))
        };
        self.repository_settings_job(job, w, cx);
    }

    fn leave_repository_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = &mut self.repository_settings else {
            return;
        };
        if d.run.as_ref().is_some_and(|r| r.writing) {
            return;
        }
        if d.plan.take().is_none() {
            self.repository_settings = None;
        }
        self.focus.focus(w, cx);
        cx.notify();
    }

    pub(crate) fn repository_settings_keys(
        &mut self,
        event: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = &self.repository_settings else {
            return false;
        };
        if d.composing(cx) {
            return true;
        }
        match event.keystroke.key.as_str() {
            "escape" => self.leave_repository_settings(w, cx),
            "enter" if d.plan.is_none() && d.run.is_none() && d.settings.is_some() => {
                self.review_repository_settings(w, cx)
            }
            "tab" if d.plan.is_none() && d.run.is_none() && !self.actions.readonly => {
                match d.page {
                    Page::Identity => {
                        let input = if d.name.focus_handle(cx).is_focused(w) {
                            &d.email
                        } else {
                            &d.name
                        };
                        input.focus_handle(cx).focus(w, cx);
                    }
                    Page::Exclude => d.ignore.focus_handle(cx).focus(w, cx),
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }
}
