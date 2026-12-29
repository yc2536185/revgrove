//! Resolve explicitly supplied folders and files off the UI thread. Dropping
//! on a catalog target never opens a tab. A preview must be confirmed.
use super::*;
use crate::checkout_guard::{CheckoutGuard, RegistrationHold};
use revgrove_git::{FileIdentity, Git, watch::normalize};
use std::{fs, path::Component};

#[cfg(test)]
#[path = "dashboard_register_tests.rs"]
mod tests;

const LIMIT: usize = 128;
const STALE: &str = "工作空间、目标分组或目录已变化。请取消后重新登记。";

/// A gesture must belong to the current, visibly presented selection.
/// A new preview, selection change or failed write gets a fresh marker.
#[derive(Clone, Default)]
pub(super) struct Approval {
    painted: std::rc::Rc<std::cell::Cell<bool>>,
    pub(super) retry: bool,
}

impl Approval {
    pub(super) fn accepts_enter(&self, review: bool, m: Modifiers) -> bool {
        if m.shift || m.alt || m.platform || m.function {
            return false;
        }
        if review {
            !m.control && self.painted.get()
        } else {
            m.control
        }
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.painted, &other.painted)
    }

    pub(super) fn observe(&self, button: Stateful<Div>) -> Stateful<Div> {
        let painted = self.painted.clone();
        let button = if self.retry {
            crate::probe::instrument(button, &"register-retry".into())
        } else {
            button
        };
        button.relative().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let b = bounds.intersect(&w.content_mask().bounds);
                    painted.set(b.size.width > px(4.) && b.size.height > px(4.));
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

#[derive(Clone)]
pub(super) struct Target {
    workspace: usize,
    name: String,
    generation: u64,
    group: String,
    row: Option<PathBuf>,
}

impl Target {
    pub(super) fn new(shell: &Shell, group: &str, row: Option<&Path>) -> Self {
        let book = &shell.settings.library;
        Self {
            workspace: book.current,
            name: book.active().name.clone(),
            generation: shell.dashboard.request.generation,
            group: group.into(),
            row: row.map(Path::to_owned),
        }
    }

    fn current(&self, book: &catalog::Catalog, generation: u64) -> bool {
        self.workspace == book.current
            && self.name == book.active().name
            && self.generation == generation
            && (self.group.is_empty() || book.active().groups.contains(&self.group))
            && self.row.as_ref().is_none_or(|path| {
                book.active()
                    .get(path)
                    .is_some_and(|item| item.group == self.group)
            })
    }
}

#[derive(Default)]
struct CatalogPaths {
    existing: HashSet<PathBuf>,
    boundaries: HashSet<PathBuf>,
}
impl CatalogPaths {
    fn read(settings: &crate::settings::Settings) -> Self {
        Self {
            existing: settings
                .library
                .active()
                .repos
                .iter()
                .map(|entry| normalize(&entry.path))
                .collect(),
            boundaries: settings.registration_boundaries(),
        }
    }
}

struct Candidate {
    root: PathBuf,
    guard: CheckoutGuard,
}

#[derive(Default)]
pub(super) struct Preview {
    rows: Vec<Candidate>,
    duplicates: usize,
    skipped: usize,
    first_error: Option<String>,
}

fn input_paths(text: &str) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if paths.len() == LIMIT {
            return Err(format!("每次最多登记 {LIMIT} 个位置，请分批处理。"));
        }
        let value = line
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(line);
        let path = PathBuf::from(value);
        if !path.is_absolute() || value.contains(['"', '\0']) {
            return Err(format!("第 {} 项需要本地绝对路径。", paths.len() + 1));
        }
        paths.push(path);
    }
    if paths.is_empty() {
        Err("请填写仓库、工作树、子目录或文件的绝对路径。".into())
    } else {
        Ok(paths)
    }
}

fn resolve(
    git: &Git,
    path: &Path,
    boundaries: &HashSet<PathBuf>,
    folders: &mut HashSet<FileIdentity>,
    token: &CancelToken,
) -> Result<Option<Candidate>, String> {
    if !path.is_absolute()
        || path.components().any(|part| match part {
            Component::Normal(name) => name.eq_ignore_ascii_case(".git"),
            Component::ParentDir => true,
            _ => false,
        })
    {
        return Err("请使用不含上级跳转的本地工作目录或文件。".into());
    }
    let parent = path.parent().unwrap_or(path);
    let _parents =
        FileIdentity::pin_local_directories(parent).map_err(|_| "上级目录不是可核对的本机目录")?;
    let info = fs::symlink_metadata(path).map_err(|_| "没有找到指定的目录或文件")?;
    if info.is_symlink() || !(info.is_dir() || info.is_file()) {
        return Err("不登记链接或特殊文件".into());
    }
    let folder = if info.is_file() { parent } else { path };
    let _folder = if info.is_dir() {
        Some(FileIdentity::pin_local_directories(folder).map_err(|_| "无法确认本机工作目录")?)
    } else {
        None
    };
    // Revalidate every file and its parent, but ask Git once for an
    // identical directory in this batch. A subdirectory is a distinct
    // probe because it may contain a nested checkout.
    let identity = FileIdentity::read(folder).map_err(|_| "无法核对目录身份")?;
    if folders.contains(&identity) {
        return Ok(None);
    }
    let (repo, _) = crate::open_location::discover(git, path.to_owned(), token)
        .map_err(|_| "无法识别本机 Git 仓库")?;
    let root = normalize(&repo.root);
    // If a nested, known checkout has gone offline, never offer its parent
    // repository as a replacement for the dropped files.
    for ancestor in folder.ancestors() {
        let key = normalize(ancestor);
        if key == root {
            break;
        }
        if boundaries.contains(&key) {
            return Err("原工作树失联，请先恢复原目录".into());
        }
    }
    let guard = CheckoutGuard::capture(&repo)?;
    folders.insert(identity);
    Ok(Some(Candidate {
        root: repo.root,
        guard,
    }))
}

impl Preview {
    fn discover(
        git: &Git,
        paths: Vec<PathBuf>,
        known: CatalogPaths,
        token: &CancelToken,
    ) -> Result<Self, String> {
        if paths.is_empty() || paths.len() > LIMIT {
            return Err(format!("请一次提供 1 至 {LIMIT} 个位置。"));
        }
        let mut seen = HashSet::new();
        let mut folders = HashSet::new();
        let mut preview = Self::default();
        for path in paths {
            if token.is_cancelled() {
                return Err("已取消登记".into());
            }
            match resolve(git, &path, &known.boundaries, &mut folders, token) {
                Ok(None) => preview.duplicates += 1,
                Ok(Some(candidate)) => {
                    let key = normalize(&candidate.root);
                    if known.existing.contains(&key) || !seen.insert(key) {
                        preview.duplicates += 1;
                    } else {
                        preview.rows.push(candidate);
                    }
                }
                Err(e) => {
                    preview.skipped += 1;
                    if preview.first_error.is_none() {
                        preview.first_error = Some(format!("{} · {e}", path.display()));
                    }
                }
            }
        }
        Ok(preview)
    }

    fn note(&self) -> String {
        format!(
            "新增 {} · 已有或重复 {} · 跳过 {}",
            self.rows.len(),
            self.duplicates,
            self.skipped
        )
    }

    fn checked(
        &self,
        selected: &HashSet<PathBuf>,
        token: &CancelToken,
    ) -> Result<CheckedRoots, String> {
        let mut roots = Vec::new();
        let mut holds = Vec::new();
        for row in &self.rows {
            if token.is_cancelled() {
                return Err("已取消登记".into());
            }
            if selected.contains(&row.root) {
                holds.push(row.guard.hold_for_registration()?);
                roots.push(row.root.clone());
            }
        }
        if selected.is_empty() || roots.len() != selected.len() {
            return Err(STALE.into());
        }
        Ok(CheckedRoots { roots, holds })
    }
}

struct CheckedRoots {
    roots: Vec<PathBuf>,
    holds: Vec<RegistrationHold>,
}

enum Job {
    Discover(Vec<PathBuf>, CatalogPaths),
    Confirm(Arc<Preview>, HashSet<PathBuf>),
}
enum Outcome {
    Preview(Preview),
    Confirmed(CheckedRoots),
}
impl Job {
    fn run(self, token: &CancelToken) -> Result<Outcome, String> {
        match self {
            Self::Discover(paths, known) => {
                Preview::discover(crate::runtime::git(), paths, known, token).map(Outcome::Preview)
            }
            Self::Confirm(preview, selected) => {
                preview.checked(&selected, token).map(Outcome::Confirmed)
            }
        }
    }
}

impl Shell {
    pub(super) fn register_drop(
        &mut self,
        target: &Target,
        paths: &[PathBuf],
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.overview
            || !self.can_open()
            || !target.current(&self.settings.library, self.dashboard.request.generation)
        {
            self.notice = STALE.into();
        } else if paths.is_empty() || paths.len() > LIMIT {
            self.notice = format!("每次拖入 1 至 {LIMIT} 个位置。");
        } else if paths
            .iter()
            .any(|p| p.to_str().is_none_or(|s| s.contains(['\n', '\r', '\0'])))
        {
            self.notice = "部分路径无法显示，请分批登记。".into();
        } else {
            self.prompt(Form::Register(target.group.clone()), w, cx);
            let text = paths
                .iter()
                .filter_map(|p| p.to_str())
                .map(|s| format!("\"{s}\""))
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(p) = &self.dashboard.prompt {
                p.primary
                    .update(cx, |field, cx| field.set_value(text, w, cx));
            }
            self.registration_step(Some(paths.to_vec()), w, cx);
        }
        cx.notify();
    }

    pub(super) fn register_instead_of_scan(
        &mut self,
        ticket: u64,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.dashboard.prompt.as_ref().filter(|p| {
            p.request.generation == ticket
                && matches!(p.form, Form::Scan)
                && p.progress.is_none()
                && !p.finished
                && !p.primary.read(cx).is_composing()
                && !p.secondary.read(cx).is_composing()
        }) else {
            return;
        };
        let raw = p.secondary.read(cx).content.trim().to_owned();
        let group = if raw.is_empty() {
            raw
        } else {
            match catalog::groups::checked_name(&raw) {
                Ok(name) => name,
                Err(message) => {
                    if let Some(p) = self.dashboard.prompt.as_mut() {
                        p.error = message;
                        p.secondary.focus_handle(cx).focus(w, cx);
                        cx.notify();
                    }
                    return;
                }
            }
        };
        let input = p.primary.read(cx).content.clone();
        self.prompt(Form::Register(group), w, cx);
        if let Some(p) = self.dashboard.prompt.as_ref() {
            p.primary.update(cx, |field, cx| {
                field.set_value(input, w, cx);
                field.select_all(w, cx);
            });
        }
    }

    pub(super) fn registration_step(
        &mut self,
        dropped: Option<Vec<PathBuf>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.dashboard.prompt.as_mut() else {
            return;
        };
        let Form::Register(group) = &p.form else {
            return;
        };
        if p.progress.is_some() || p.primary.read(cx).is_composing() {
            return;
        }
        if !group.is_empty()
            && let Err(message) = catalog::groups::checked_name(group)
        {
            p.error = message;
            cx.notify();
            return;
        }
        let space = self.settings.library.active();
        let expected = (
            self.settings.library.current,
            space.name.clone(),
            self.dashboard.request.generation,
        );
        let job = if let Some(plan) = &p.registration {
            if !p.finished || p.selected.is_empty() || dropped.is_some() {
                return;
            }
            Job::Confirm(plan.clone(), p.selected.clone())
        } else {
            let paths = match dropped {
                Some(paths) => paths,
                None => match input_paths(p.primary.read(cx).content.as_ref()) {
                    Ok(paths) => paths,
                    Err(message) => {
                        p.error = message;
                        cx.notify();
                        return;
                    }
                },
            };
            let known = CatalogPaths::read(&self.settings);
            Job::Discover(paths, known)
        };
        p.error.clear();
        p.progress = Some((0, 0));
        p.approval = Approval::default();
        p.request.next();
        self.next += 1;
        let ticket = self.next;
        p.request.generation = ticket;
        let token = p.request.token.clone();
        self.focus.focus(w, cx);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    revgrove_git::journal::Request::new(0, revgrove_git::journal::Task::Overview)
                        .run(|| job.run(&token))
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(p) = s
                    .dashboard
                    .prompt
                    .as_mut()
                    .filter(|p| p.request.generation == ticket && p.progress.is_some())
                else {
                    return;
                };
                let Form::Register(group) = &p.form else {
                    return;
                };
                let book = &mut s.settings.library;
                p.progress = None;
                cx.notify();
                if expected.0 != book.current
                    || expected.1 != book.active().name
                    || expected.2 != s.dashboard.request.generation
                {
                    p.error = STALE.into();
                    return;
                }
                match result {
                    Err(message) => {
                        p.error = message;
                    }
                    Ok(Outcome::Preview(plan)) => {
                        p.note = plan.note();
                        if plan.rows.is_empty() {
                            p.error = format!(
                                "{}。{}",
                                p.note,
                                plan.first_error.as_deref().unwrap_or("无需重复登记。")
                            );
                            p.primary.focus_handle(cx).focus(w, cx);
                            return;
                        }
                        p.error = plan.first_error.clone().unwrap_or_default();
                        p.roots = plan.rows.iter().map(|entry| entry.root.clone()).collect();
                        p.selected = p.roots.iter().cloned().collect();
                        p.registration = Some(Arc::new(plan));
                        p.scroll = UniformListScrollHandle::new();
                        p.finished = true;
                        trace(s.startup, "register-preview-ready");
                    }
                    Ok(Outcome::Confirmed(CheckedRoots { roots, holds })) => {
                        if roots.len() != p.selected.len()
                            || roots.iter().any(|root| !p.selected.contains(root))
                        {
                            p.error = STALE.into();
                            return;
                        }
                        match s.settings.register_roots(
                            roots,
                            group,
                            s.transient || s.demo_only,
                            || holds.iter().try_for_each(RegistrationHold::recheck),
                        ) {
                            Ok(n) => {
                                s.dismiss_prompt(w, cx);
                                s.dashboard.picks.clear();
                                s.reload_dashboard();
                                s.notice = format!("已登记 {n} 个仓库或工作树，未打开标签");
                                trace(s.startup, "register-complete");
                            }
                            Err(message) => {
                                p.error = message;
                                p.approval = Approval {
                                    retry: true,
                                    ..Default::default()
                                };
                                trace(s.startup, "register-save-failed");
                            }
                        }
                    }
                }
            });
        })
        .detach();
    }
}
