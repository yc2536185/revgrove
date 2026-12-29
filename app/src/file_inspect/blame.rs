//! Read-only line attribution navigation, independent of the main commit trail.
//! Cache coordinates and object identities, never entire historical documents.
use super::*;
use revgrove_git::{BlameLine, CancelToken, FileRevision};
use std::collections::VecDeque;

const LIMIT: usize = 64;
const FILTER_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
struct File {
    source: PreviewSource,
    path: PathBuf,
    oid: String,
}

impl File {
    fn from_page(page: &BlamePage) -> Self {
        Self {
            source: page.source.clone(),
            path: page.path.clone(),
            oid: page.oid.clone(),
        }
    }

    fn revision(&self) -> Option<FileRevision> {
        let PreviewSource::Tree(id) = &self.source else {
            return None;
        };
        Some(FileRevision {
            commit: id.clone(),
            path: self.path.clone(),
            deleted: false,
        })
    }

    fn check(&self, page: &BlamePage) -> Result<(), String> {
        if self.source == page.source && self.path == page.path && self.oid == page.oid {
            Ok(())
        } else {
            Err("文件来源或内容已经变化，请按 F5 后重新追溯".into())
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Origin {
    rev: FileRevision,
    line: usize,
}

impl Origin {
    fn from_line(row: &BlameLine) -> Option<Self> {
        if row.is_uncommitted() || row.original_line == 0 {
            return None;
        }
        Some(Self {
            rev: FileRevision {
                commit: row.id.clone(),
                path: row.path.clone(),
                deleted: false,
            },
            line: row.original_line,
        })
    }

    fn locate(&self, page: &BlamePage) -> Option<usize> {
        page.lines
            .iter()
            .find(|row| {
                row.id == self.rev.commit
                    && row.path == self.rev.path
                    && row.original_line == self.line
            })
            .map(|row| row.line)
    }
}

#[derive(Clone, Default)]
struct Filter {
    query: String,
    author: Option<String>,
    pinned: Option<String>,
}

#[derive(Clone)]
struct Place {
    file: File,
    line: Option<usize>,
    filter: Filter,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Origin,
    Previous,
    Back,
    Forward,
    Whitespace,
}

#[derive(Default)]
pub(super) struct Navigation {
    back: VecDeque<Place>,
    forward: VecDeque<Place>,
    ignore: bool,
    pending: Option<worker::Key>,
    message: String,
}

impl Navigation {
    fn remember(stack: &mut VecDeque<Place>, mut place: Place) {
        if stack.len() == LIMIT {
            stack.pop_front();
        }
        if place.filter.query.len() + place.filter.author.as_ref().map_or(0, String::len)
            > FILTER_BYTES
        {
            place.filter = Filter::default();
        }
        stack.push_back(place);
    }

    // Commit a move only after the destination was verified and loaded.
    fn accept(&mut self, plan: Plan) {
        match plan.action {
            Action::Back => {
                self.back.pop_back();
                Self::remember(&mut self.forward, plan.from);
            }
            Action::Forward => {
                self.forward.pop_back();
                Self::remember(&mut self.back, plan.from);
            }
            Action::Previous | Action::Origin => {
                self.forward.clear();
                Self::remember(&mut self.back, plan.from);
            }
            Action::Whitespace => self.ignore = plan.ignore,
        }
    }
}

enum Destination {
    Revision(Origin),
    Previous(Option<Origin>),
    Restore(Place),
}

struct Plan {
    action: Action,
    from: Place,
    to: Destination,
    ignore: bool,
}

struct Arrival {
    page: BlamePage,
    line: Option<usize>,
    filter: Filter,
    message: &'static str,
}

impl Plan {
    fn read(
        &self,
        repo: &Repository,
        file: &Change,
        target: &DiffTarget,
        cancel: &CancelToken,
    ) -> Result<Arrival, String> {
        let local = self.from.file.revision().is_none()
            || matches!(&self.to, Destination::Restore(p) if p.file.revision().is_none());
        let check = || {
            let fresh = repo
                .git()
                .open(&repo.root, cancel)
                .map_err(|e| e.to_string())?;
            if !repo.same_checkout(&fresh) {
                return Err("工作树已替换，请重新打开仓库".to_owned());
            }
            if local && fresh.head != repo.head {
                return Err("HEAD 已变化，请重新追溯".to_owned());
            }
            Ok(())
        };
        check()?;
        let committed = |rev: &FileRevision| {
            repo.blame_revision(rev, self.ignore, cancel)
                .map_err(|e| e.to_string())
        };
        let mut filter = Filter::default();
        let mut message = "";
        let (page, line) = match &self.to {
            Destination::Revision(origin) => {
                let page = committed(&origin.rev)?;
                (page, Some(origin.line))
            }
            Destination::Previous(anchor) => {
                let rev = if let Some(current) = self.from.file.revision() {
                    repo.previous_blame_revision(&current, cancel)
                        .map_err(|e| e.to_string())?
                        .ok_or("已到当前文件的最早可用版本")?
                } else {
                    // The source of --contents is the original HEAD spelling,
                    // including an index rename followed by worktree edits.
                    FileRevision {
                        commit: repo.head.clone().ok_or("没有可用的 HEAD 版本")?,
                        path: file.old_path.as_ref().unwrap_or(&file.path).clone(),
                        deleted: false,
                    }
                };
                let page = committed(&rev)?;
                let line = anchor.as_ref().and_then(|o| o.locate(&page));
                if anchor.is_some() && line.is_none() && !page.lines.is_empty() {
                    message = "上一版没有相同来源的行，已定位首行";
                }
                (page, line)
            }
            Destination::Restore(place) => {
                let page = if let Some(rev) = place.file.revision() {
                    committed(&rev)?
                } else {
                    repo.blame_change_with_whitespace(target, file, self.ignore, cancel)
                        .map_err(|e| e.to_string())?
                };
                place.file.check(&page)?;
                filter = place.filter.clone();
                (page, place.line)
            }
        };
        if line.is_some_and(|n| n == 0 || n > page.lines.len()) {
            return Err("该版本中没有记录的原始行，已保留原视图".into());
        }
        check()?;
        Ok(Arrival {
            page,
            line,
            filter,
            message,
        })
    }
}

impl Tab {
    fn blame_page(&self) -> Option<&BlamePage> {
        if self.inspecting != Some(true) {
            return None;
        }
        match self.inspected.0.as_deref()? {
            Data::Blame(page) => Some(page),
            _ => None,
        }
    }

    fn blame_line(&self) -> Option<&BlameLine> {
        let index = self.inspector.source(self.inspector.cursor?)?;
        self.blame_page()?.lines.get(index)
    }

    fn blame_origin(&self) -> Option<Origin> {
        let origin = Origin::from_line(self.blame_line()?)?;
        let page = self.blame_page()?;
        if matches!(&page.source, PreviewSource::Tree(id) if id == &origin.rev.commit)
            && page.path == origin.rev.path
        {
            return None;
        }
        Some(origin)
    }

    pub(super) fn blame_pending(&self) -> bool {
        self.inspector.blame.pending == Some(self.key(Scope::File))
    }

    fn blame_plan(&self, action: Action) -> Option<Plan> {
        let page = self.blame_page()?;
        if self.blame_pending() || self.inspector.pending.is_some() || self.loading || self.stale {
            return None;
        }
        let nav = &self.inspector.blame;
        let from = Place {
            file: File::from_page(page),
            line: self.blame_line().map(|row| row.line),
            filter: Filter {
                query: self.inspector.query.clone(),
                author: self.inspector.author_only.clone(),
                pinned: self.inspector.pinned.clone(),
            },
        };
        let to = match action {
            Action::Origin => Destination::Revision(self.blame_origin()?),
            Action::Previous => {
                Destination::Previous(self.blame_line().and_then(Origin::from_line))
            }
            Action::Back => Destination::Restore(nav.back.back()?.clone()),
            Action::Forward => Destination::Restore(nav.forward.back()?.clone()),
            Action::Whitespace => Destination::Restore(from.clone()),
        };
        Some(Plan {
            action,
            from,
            to,
            ignore: nav.ignore ^ (action == Action::Whitespace),
        })
    }

    pub(super) fn cancel_blame(&mut self) {
        if self.blame_pending() {
            self.requests[Scope::File as usize].next();
            self.inspector.blame.pending = None;
            self.inspector.blame.message = "已取消，保留原追溯".into();
        }
    }
}

impl Shell {
    pub(super) fn open_line_blame(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate_blame(Action::Origin, w, cx);
    }

    fn navigate_blame(&mut self, action: Action, w: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        if tab
            .inspector
            .input
            .as_ref()
            .is_some_and(|input| input.read(cx).is_composing())
        {
            return;
        }
        let (Some(plan), Some(repo), Some(file), Some(target), Some(rows)) = (
            tab.blame_plan(action),
            tab.repo.clone(),
            tab.file.and_then(|i| tab.files.get(i)).cloned(),
            tab.target.clone(),
            tab.inspected.0.as_ref().map(Arc::downgrade),
        ) else {
            return;
        };
        tab.requests[Scope::File as usize].next();
        let key = tab.key(Scope::File);
        let visit = tab.history_visit();
        let cancel = tab.requests[Scope::File as usize].token.clone();
        tab.inspector.blame.pending = Some(key);
        tab.inspector.blame.message.clear();
        tab.inspector.focus(cx).focus(w, cx);
        trace(self.startup, &format!("blame-nav-start {action:?}"));
        let task = cx.background_executor().spawn(async move {
            let result = plan.read(&repo, &file, &target, &cancel);
            (repo, file, target, plan, result)
        });
        cx.spawn(async move |this, cx| {
            let (repo, file, target, plan, result) = task.await;
            let _ = this.update(cx, |s, cx| {
                let active = !s.overview && s.tabs.get(s.active).is_some_and(|t| t.history_visit() == visit);
                let Some(t) = s.tabs.iter_mut().find(|t| t.key(Scope::File) == key && t.blame_pending()) else { return };
                t.inspector.blame.pending = None;
                // Expire the cancel control and all callbacks from the frame
                // which kept the old rows alive while waiting for this read.
                t.requests[Scope::File as usize].next();
                cx.notify();
                if !active || t.history_only || t.showing_commit_details()
                    || t.inspecting != Some(true)
                    || t.repo.as_ref().is_none_or(|r| !r.same_checkout(&repo))
                    || t.target.as_ref() != Some(&target)
                    || t.file.and_then(|i| t.files.get(i)) != Some(&file)
                    || t.inspected.0.as_ref().is_none_or(|data| !std::ptr::eq(rows.as_ptr(), data.as_ref()))
                {
                    trace(s.startup, "blame-nav-stale");
                    return;
                }
                let arrival = match result {
                    Ok(value) => value,
                    Err(error) => {
                        t.inspector.blame.message = error;
                        trace(s.startup, &format!("blame-nav-stopped {action:?}"));
                        return;
                    }
                };
                let count = arrival.page.lines.len();
                let selected = arrival.line.unwrap_or(usize::from(count > 0));
                t.inspector.blame.accept(plan);
                let nav = &mut t.inspector.blame;
                nav.message = arrival.message.into();
                trace(s.startup, &format!("blame-nav-ready action={action:?} rows={count} line={selected} ignore={} back={} forward={}",
                    nav.ignore, nav.back.len(), nav.forward.len()));
                let next = Rows(Some(Arc::new(Data::Blame(arrival.page))));
                s.jobs.retire(std::mem::replace(&mut t.inspected, next));
                t.inspector.input = None;
                t.inspector.query = arrival.filter.query;
                t.inspector.pinned = arrival.filter.pinned;
                t.inspector.author_only = arrival.filter.author;
                t.inspector.filtered = Some(Arc::from([]));
                t.offset = 0.;
                t.inspect_scroll = UniformListScrollHandle::new();
                if !t.inspector.query.is_empty() {
                    Self::bind_inspect_filter(t, cx);
                }
                t.filter_inspection_at(cx, selected.checked_sub(1));
            });
        }).detach();
        cx.notify();
    }

    pub(super) fn blame_controls(&self, p: Colors, cx: &Context<Shell>) -> Option<Div> {
        let t = &self.tabs[self.active];
        let page = t.blame_page()?;
        let owner = InspectionOwner::new(t);
        let nav = &t.inspector.blame;
        let mut tools = bar(p).h(px(32.)).gap_1().text_size(px(12.));
        if t.blame_pending() {
            return Some(
                tools.child(cut().flex_1().child("正在读取行来源…")).child(
                    btn("blame-cancel", p, false)
                        .child("取消   Esc")
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.active_history_visit(owner.visit).is_some_and(|t| {
                                t.key(Scope::File) == owner.request && t.blame_pending()
                            }) {
                                s.tabs[s.active].cancel_blame();
                                trace(s.startup, "blame-nav-cancel");
                                cx.notify();
                            }
                        })),
                ),
            );
        }
        let origin = t.blame_origin();
        for (action, id, label, hint, enabled) in [
            (
                Action::Back,
                "blame-back",
                "后退",
                "返回上次追溯的位置和筛选",
                !nav.back.is_empty(),
            ),
            (
                Action::Forward,
                "blame-forward",
                "前进",
                "前进到已访问的追溯版本",
                !nav.forward.is_empty(),
            ),
            (
                Action::Previous,
                "blame-previous",
                "上一版",
                "查看上一次文件变更。本地内容先回到 HEAD",
                true,
            ),
            (
                Action::Origin,
                "blame-at-line",
                "追到此行",
                "打开来源提交并定位原始行号，也可按住 Ctrl 单击行",
                origin.is_some(),
            ),
            (
                Action::Whitespace,
                "blame-whitespace",
                "忽略空白",
                "用 Git blame -w 重新计算当前文件的行来源",
                true,
            ),
        ] {
            let active = action == Action::Whitespace && nav.ignore;
            if !enabled || t.inspector.pending.is_some() || t.loading || t.stale {
                tools = tools.child(
                    div()
                        .px_1()
                        .text_color(rgb(p.dim))
                        .opacity(0.55)
                        .child(label),
                );
                continue;
            }
            let expected = origin.clone();
            tools = tools.child(
                btn(id, p, active)
                    .px_1()
                    .child(label)
                    .tooltip(tip(hint, p))
                    .on_click(owner.click(cx, move |s, _, w, cx| {
                        if action != Action::Origin || s.tabs[s.active].blame_origin() == expected {
                            s.navigate_blame(action, w, cx);
                        }
                    })),
            );
        }
        let source = match &page.source {
            PreviewSource::Tree(id) => id.as_str(),
            PreviewSource::WorkingTree => "工作区",
            PreviewSource::Index => "暂存区",
        };
        let path = page.path.display().to_string();
        let tag: ElementId = if nav.ignore {
            "blame-ignored"
        } else {
            "blame-exact"
        }
        .into();
        let mut caption = crate::probe::instrument(cut().id(tag.clone()).relative(), &tag)
            .flex_1()
            .text_color(rgb(p.dim))
            .tooltip(tip(format!("{path}\n{source}\n{}", page.oid), p));
        if let Some(line) = t.blame_line() {
            caption = crate::probe::instrument(caption, &("blame-current", line.line).into());
            if !line.is_uncommitted() {
                caption =
                    crate::probe::instrument(caption, &("blame-source", line.original_line).into());
            }
        }
        tools = tools.child(caption.child(path));
        if nav.message.is_empty() {
            Some(tools)
        } else {
            Some(
                col().flex_shrink_0().child(tools).child(
                    crate::probe::instrument(
                        cut().id("blame-message").relative(),
                        &"blame-message".into(),
                    )
                    .px_2()
                    .text_size(px(12.))
                    .text_color(rgb(p.accent))
                    .tooltip(tip(nav.message.clone(), p))
                    .child(nav.message.clone()),
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests;
