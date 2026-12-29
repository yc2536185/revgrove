//! Session feedback. Use static labels and result categories only, even for
//! clipboard output. Detailed errors still belong to their original dialog.
use crate::{
    Shell,
    glyph::{Glyph, glyph},
    ui::*,
    worker::trace,
};
use gpui::{prelude::*, *};
use revgrove_git::{
    ErrorKind,
    journal::{self, Entry, Status},
};
use std::{
    collections::VecDeque,
    time::{Duration, Instant, SystemTime},
};

#[path = "activity_view.rs"]
mod view;

const MAX_MESSAGES: usize = 80;
const SLOW: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    All,
    Messages,
    Issues,
    Slow,
}

const FILTERS: [(Filter, &str, &str); 4] = [
    (Filter::All, "activity-all", "全部"),
    (Filter::Messages, "activity-messages", "通知"),
    (Filter::Issues, "activity-issues", "异常"),
    (Filter::Slow, "activity-slow", "慢命令"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Cancelled,
    Incomplete,
}

impl Outcome {
    pub(crate) fn from_result<T>(outcome: &revgrove_git::Result<T>) -> Self {
        match outcome {
            Ok(_) => Self::Done,
            Err(e) if e.kind == ErrorKind::Cancelled => Self::Cancelled,
            Err(_) => Self::Incomplete,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Done => "已完成",
            Self::Cancelled => "已取消",
            Self::Incomplete => "未完成",
        }
    }
    fn color(self, p: Colors) -> u32 {
        match self {
            Self::Done => p.green,
            Self::Cancelled => p.dim,
            Self::Incomplete => p.red,
        }
    }
}

#[derive(Clone, Copy)]
struct Message {
    request: Option<journal::Request>,
    sequence: u64,
    title: &'static str,
    outcome: Outcome,
    time: SystemTime,
    at: Instant,
}

#[derive(Clone, Copy)]
enum Item {
    Action(Message),
    Command(Entry),
}

fn task_label(task: journal::Task) -> &'static str {
    use journal::Task::*;
    match task {
        Load => "载入",
        History => "提交历史",
        Status => "本地状态",
        Diff => "文件差异",
        Details => "变更列表",
        Metadata => "提交详情",
        Overview => "工作树摘要",
        Write => "本地变更",
        Transfer => "远程同步",
        Modules => "模块与 LFS",
        Settings => "仓库设置",
        Patch => "补丁",
        Revisions => "版本浏览",
        Reference => "引用管理",
        Replay => "批量重放",
        Preview => "操作预览",
        Clone => "仓库连接",
    }
}
impl Item {
    fn request(self) -> Option<journal::Request> {
        match self {
            Self::Action(m) => m.request,
            Self::Command(c) => c.request,
        }
    }
    fn belongs(self, tab: Option<u64>, group: Option<journal::Request>) -> bool {
        let request = self.request();
        tab.is_none_or(|n| request.is_some_and(|r| r.tab == Some(n)))
            && group.is_none_or(|g| request == Some(g))
    }
    fn bucket(self) -> String {
        self.request()
            .map(|r| format!("{}  #{}", task_label(r.task), r.id))
            .unwrap_or_else(|| "其他".into())
    }
    fn id(self) -> (bool, u64) {
        match self {
            Self::Action(m) => (true, m.sequence),
            Self::Command(c) => (false, c.id),
        }
    }
    fn running(self) -> bool {
        matches!(self, Self::Command(c) if c.status == Status::Running)
    }
    fn issue(self) -> bool {
        match self {
            Self::Action(m) => m.outcome == Outcome::Incomplete,
            Self::Command(c) => matches!(c.status, Status::Failed(..)),
        }
    }
    fn matches(self, filter: Filter) -> bool {
        match filter {
            Filter::All => true,
            Filter::Messages => matches!(self, Self::Action(_)),
            Filter::Issues => self.issue(),
            Filter::Slow => matches!(self, Self::Command(c) if c.elapsed() >= SLOW),
        }
    }
    fn instant(self) -> Instant {
        match self {
            Self::Action(m) => m.at,
            Self::Command(c) => c.start,
        }
    }
    fn clock(self) -> String {
        let time: chrono::DateTime<chrono::Local> = match self {
            Self::Action(m) => m.time,
            Self::Command(c) => c.time,
        }
        .into();
        time.format("%H:%M:%S%.3f").to_string()
    }
    fn name(self) -> String {
        match self {
            Self::Action(m) => m.title.to_owned(),
            Self::Command(c) => format!("git {}", c.verb),
        }
    }
    fn duration(self) -> String {
        match self {
            Self::Action(_) => String::new(),
            Self::Command(c) => format!("{:.1} ms", c.elapsed().as_secs_f64() * 1000.),
        }
    }
    fn state(self) -> &'static str {
        match self {
            Self::Action(m) => m.outcome.label(),
            Self::Command(c) => match c.status {
                Status::Running => "运行中",
                Status::Cancelled => "已取消",
                Status::Completed => "已返回",
                Status::Failed(..) => "异常",
            },
        }
    }
    fn color(self, p: Colors) -> u32 {
        match self {
            Self::Action(m) => m.outcome.color(p),
            Self::Command(c) => match c.status {
                Status::Running => p.accent,
                Status::Cancelled => p.dim,
                Status::Completed => p.text,
                Status::Failed(..) => p.red,
            },
        }
    }
    fn detail(self) -> String {
        match self {
            Self::Action(m) => match m.outcome {
                Outcome::Incomplete => "请在原操作窗口查看原因，刷新后核对实际状态。",
                Outcome::Cancelled => "操作已取消，远程传输请先核对对端状态。",
                Outcome::Done => "应用操作已完成。",
            }
            .to_owned(),
            Self::Command(c) => match c.status {
                Status::Running => "Git 正在执行。关闭操作记录不会中断任务。".to_owned(),
                Status::Cancelled => "请求已取消。刷新或快速切换也会取消旧查询。".to_owned(),
                Status::Completed => "Git 已返回预期结果。".to_owned(),
                Status::Failed(kind, code) => {
                    let note = match kind {
                        ErrorKind::GitNotFound => "未能启动 Git，请检查程序设置。",
                        ErrorKind::NotRepository => "目录中未找到 Git 仓库。",
                        ErrorKind::UnsafeRepository => "请检查仓库所有者和目录权限。",
                        ErrorKind::BareRepository => "此命令需要工作树。",
                        ErrorKind::InvalidInput => "参数无效，请检查输入。",
                        ErrorKind::InvalidRevision => "引用或对象不可用，请刷新仓库。",
                        ErrorKind::InvalidOutput => "无法解析 Git 结果。",
                        ErrorKind::OutputLimit => "结果超出大小限制。",
                        ErrorKind::Cancelled => "请求已取消。",
                        ErrorKind::Io => "读写发生错误，请核对权限和磁盘空间。",
                        ErrorKind::Git => "Git 未返回预期结果，请核对相关操作。",
                    };
                    if let Some(code) = code {
                        format!("退出码 {code}  ·  {note}")
                    } else {
                        note.to_owned()
                    }
                }
            },
        }
    }
}

fn copy_text(items: &[Item]) -> String {
    use std::fmt::Write;
    let mut output = String::from("本地时间\t操作\t状态\t耗时\t说明\r\n");
    for &item in items {
        let _ = write!(
            output,
            "{}\t{}\t{}\t{}\t{}\r\n",
            item.clock(),
            item.name(),
            item.state(),
            item.duration(),
            item.detail()
        );
    }
    output
}

#[derive(Default)]
struct Panel {
    revision: u64,
    running: usize,
    commands: usize,
    filter: Option<Filter>,
    tab: Option<u64>,
    group: Option<journal::Request>,
    rows: Vec<Item>,
    selected: usize,
    scroll: UniformListScrollHandle,
    copied: Option<(Instant, usize)>,
}

impl Panel {
    fn filter(&self) -> Filter {
        self.filter.unwrap_or(Filter::All)
    }

    fn update(&mut self, messages: &VecDeque<Message>, log: &journal::Journal, reset: bool) {
        let old = self.rows.get(self.selected).map(|i| i.id());
        let (revision, commands) = log.snapshot();
        self.revision = revision;
        self.running = commands
            .iter()
            .filter(|c| c.status == Status::Running)
            .count();
        self.commands = commands.len();
        let filter = self.filter();
        let (tab, group) = (self.tab, self.group);
        self.rows.clear();
        self.rows.extend(
            messages
                .iter()
                .copied()
                .map(Item::Action)
                .chain(commands.into_iter().map(Item::Command))
                .filter(|r| r.belongs(tab, group) && r.matches(filter)),
        );
        self.rows
            .sort_unstable_by_key(|i| (!i.running(), std::cmp::Reverse(i.instant()), i.id()));
        self.selected = if reset || self.selected == 0 {
            0
        } else {
            self.rows
                .iter()
                .position(|i| Some(i.id()) == old)
                .unwrap_or(0)
        };
        if reset {
            self.scroll = UniformListScrollHandle::new();
            self.copied = None;
        }
    }
    fn span(&self) -> Option<Duration> {
        let mut rows = self.rows.iter().filter_map(|r| {
            if let Item::Command(c) = r {
                Some((c.start, c.start + c.elapsed()))
            } else {
                None
            }
        });
        let (mut earliest, mut latest) = rows.next()?;
        for (start, end) in rows {
            earliest = earliest.min(start);
            latest = latest.max(end);
        }
        Some(latest.saturating_duration_since(earliest))
    }
    fn select(&mut self, index: usize) {
        if !self.rows.is_empty() {
            self.selected = index.min(self.rows.len() - 1);
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
            self.copied = None;
        }
    }
}

#[derive(Default)]
pub(crate) struct Activity {
    panel: Option<Panel>,
    sequence: u64,
    messages: VecDeque<Message>,
    banner: Option<Message>,
}

impl Activity {
    pub(crate) fn is_open(&self) -> bool {
        self.panel.is_some()
    }

    pub(crate) fn record(&mut self, title: &'static str, outcome: Outcome) {
        self.record_request(None, title, outcome)
    }
    pub(crate) fn record_request(
        &mut self,
        request: Option<journal::Request>,
        title: &'static str,
        outcome: Outcome,
    ) {
        self.sequence += 1;
        let message = Message {
            request,
            sequence: self.sequence,
            title,
            outcome,
            time: SystemTime::now(),
            at: Instant::now(),
        };
        if self.messages.len() == MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.messages.push_back(message);
        self.banner = Some(message);
        if let Some(panel) = &mut self.panel {
            panel.update(&self.messages, journal::session(), false);
        }
    }

    pub(crate) fn tick(&mut self) -> bool {
        let mut redraw = false;
        if self
            .banner
            .is_some_and(|m| m.at.elapsed() > Duration::from_secs(7))
        {
            self.banner = None;
            redraw = true;
        }
        if let Some(p) = &mut self.panel {
            let log = journal::session();
            if p.running != 0 || p.revision != log.revision() {
                p.update(&self.messages, log, false);
                redraw = true;
            }
            if p.copied
                .is_some_and(|(at, _)| at.elapsed() > Duration::from_secs(3))
            {
                p.copied = None;
                redraw = true;
            }
        }
        redraw
    }
}

impl Shell {
    pub(crate) fn open_activity(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open() {
            return;
        }
        let mut p = Panel::default();
        p.update(&self.activity.messages, journal::session(), true);
        trace(
            self.startup,
            &format!(
                "activity-open commands={} notices={}",
                p.commands,
                self.activity.messages.len()
            ),
        );
        self.activity.panel = Some(p);
        self.activity.banner = None;
        self.focus.focus(w, cx);
        cx.notify()
    }
    fn close_activity(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.activity.panel = None;
        trace(self.startup, "activity-close");
        self.focus.focus(w, cx);
        cx.notify()
    }
    fn filter_activity(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.activity.panel {
            panel.filter = Some(filter);
            panel.update(&self.activity.messages, journal::session(), true);
            trace(
                self.startup,
                &format!("activity-filter {filter:?} count={}", panel.rows.len()),
            );
            cx.notify()
        }
    }
    fn limit_activity(&mut self, current: bool, cx: &mut Context<Self>) {
        let tab = self
            .tabs
            .get(self.active)
            .filter(|_| !self.overview)
            .map(|t| t.id);
        let Some(panel) = &mut self.activity.panel else {
            return;
        };
        if current {
            if tab.is_none() {
                return;
            }
            panel.tab = if panel.tab.is_some() { None } else { tab };
            panel.group = None;
        } else if panel.group.is_some() {
            panel.group = None;
        } else if let Some(group) = panel.rows.get(panel.selected).and_then(|r| r.request()) {
            panel.group = Some(group);
            panel.filter = Some(Filter::All);
        } else {
            return;
        }
        panel.update(&self.activity.messages, journal::session(), true);
        trace(
            self.startup,
            &format!(
                "activity-limit tab={} request={} count={}",
                panel.tab.is_some(),
                panel.group.is_some(),
                panel.rows.len()
            ),
        );
        cx.notify()
    }
    fn clear_activity(&mut self, cx: &mut Context<Self>) {
        journal::session().clear_finished();
        self.activity.messages.clear();
        self.activity.banner = None;
        if let Some(p) = &mut self.activity.panel {
            p.group = None;
            p.update(&self.activity.messages, journal::session(), true);
            trace(
                self.startup,
                &format!("activity-clear running={}", p.running),
            );
            cx.notify()
        }
    }
    fn copy_activity(&mut self, all: bool, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.activity.panel {
            let items = if all {
                &panel.rows[..]
            } else {
                let Some(item) = panel.rows.get(panel.selected) else {
                    return;
                };
                std::slice::from_ref(item)
            };
            if !items.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_text(items)));
                panel.copied = Some((Instant::now(), items.len()));
                cx.notify()
            }
        }
    }

    pub(crate) fn activity_keys(
        &mut self,
        ev: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = &mut self.activity.panel else {
            return false;
        };
        let key = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if key == "escape" || (m.control && !m.alt && key == "j" && !ev.is_held) {
            self.close_activity(w, cx);
        } else if m.control && !m.alt && key == "c" {
            self.copy_activity(m.shift, cx);
        } else if !ev.is_held && !m.control && !m.alt && matches!(key, "t" | "g") {
            self.limit_activity(key == "t", cx);
        } else if matches!(key, "tab" | "left" | "right") {
            let back = key == "left" || (key == "tab" && m.shift);
            let index = FILTERS
                .iter()
                .position(|f| f.0 == panel.filter())
                .unwrap_or(0);
            let next = (index + if back { FILTERS.len() - 1 } else { 1 }) % FILTERS.len();
            self.filter_activity(FILTERS[next].0, cx);
        } else {
            let index = panel.selected;
            let next = match key {
                "up" => index.saturating_sub(1),
                "down" => index + 1,
                "pageup" => index.saturating_sub(8),
                "pagedown" => index + 8,
                "home" => 0,
                "end" => panel.rows.len().saturating_sub(1),
                _ => return true,
            };
            panel.select(next);
            cx.notify()
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Activity, Duration, Entry, ErrorKind, Filter, Instant, Item, MAX_MESSAGES, Outcome, Panel,
        Status, SystemTime, copy_text, journal,
    };

    fn command(id: u64, status: Status, duration: u64) -> Item {
        Item::Command(Entry {
            request: None,
            id,
            verb: "log",
            time: SystemTime::now(),
            start: Instant::now(),
            duration: Some(Duration::from_millis(duration)),
            status,
        })
    }

    #[test]
    fn slow_boundary_and_cancel_are_distinct_from_command_errors() {
        let slow = command(1, Status::Completed, 500);
        let cancelled = command(2, Status::Cancelled, 499);
        let failed = command(3, Status::Failed(ErrorKind::Git, Some(128)), 20);
        assert!(slow.matches(Filter::Slow));
        assert!(!cancelled.matches(Filter::Slow));
        assert!(!cancelled.issue());
        assert!(failed.issue());
        assert!(!failed.matches(Filter::Messages));
        let text = copy_text(&[failed, cancelled, slow]);
        assert!(text.contains("退出码 128"));
        assert!(text.contains("已取消"));
        assert!(text.contains("500.0 ms"));
        assert_eq!(text.lines().count(), 4);
        assert!(text.lines().all(|line| line.split('\t').count() == 5));
    }

    #[test]
    fn request_filters_do_not_link_reopened_tabs_or_unassigned_commands() {
        let mut activity = Activity::default();
        let task = journal::Request::new(42, journal::Task::Write);
        let other = journal::Request::new(42, journal::Task::Write);
        activity.record_request(Some(task), "本地操作", Outcome::Done);
        let row = Item::Action(*activity.messages.front().unwrap());
        assert!(row.belongs(Some(42), Some(task)));
        assert!(!row.belongs(Some(41), None));
        assert!(!row.belongs(Some(42), Some(other)));
        let item = command(1, Status::Completed, 10);
        assert!(!item.belongs(None, Some(task)));
        assert!(item.belongs(None, None));
        let mut p = Panel {
            rows: vec![row, item, item],
            ..Default::default()
        };
        assert_eq!(p.span(), Some(Duration::from_millis(10)));
        p.rows = vec![row];
        assert!(p.span().is_none());
        assert!(!copy_text(&p.rows).contains("#"));
    }
    #[test]
    fn notifications_have_independent_limits_and_expiring_banner() {
        let mut activity = Activity::default();
        for _ in 0..MAX_MESSAGES {
            activity.record("导出补丁", Outcome::Done);
        }
        activity.record("抓取远程分支", Outcome::Incomplete);
        assert_eq!(activity.messages.len(), MAX_MESSAGES);
        let mut p = Panel {
            filter: Some(Filter::Issues),
            ..Default::default()
        };
        let log = journal::Journal::default();
        p.update(&activity.messages, &log, true);
        assert_eq!(p.rows.len(), 1);
        assert_eq!(p.rows[0].name(), "抓取远程分支");
        assert!(p.rows[0].matches(Filter::Messages));
        assert!(!p.rows[0].matches(Filter::Slow));
        activity.banner.as_mut().unwrap().at -= Duration::from_secs(8);
        assert!(activity.tick());
        assert!(!activity.tick());
        assert!(activity.banner.is_none());
        assert_eq!(activity.messages.len(), MAX_MESSAGES);
    }
}
