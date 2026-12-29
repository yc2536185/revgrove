//! Resolve only the item named by a live checkout view. The worker holds
//! the namespace stable until the Explorer request itself has completed.
use super::*;
use crate::checkout_guard::{CheckoutGuard, RegistrationHold};
use revgrove_git::FileIdentity;
use std::{fs, path::Component};

pub(super) const STALE: &str = "工作树或所选文件已变化，请刷新后重新定位。";
const UNAVAILABLE: &str = "文件不存在或无法安全定位，请检查工作区。";

#[cfg(test)]
#[path = "explorer_file_tests.rs"]
mod tests;

// One selected item is not enough to identify a file after filtering,
// refreshing the status or returning to a previously active tab.
pub(super) struct ChangeRow {
    file: worker::Key,
    status: worker::Key,
    visit: u64,
    index: usize,
    change: Change,
}

impl ChangeRow {
    pub(super) fn capture(t: &Tab) -> Option<Arc<Self>> {
        if t.change_list.selected_count() != 1 {
            return None;
        }
        let index = t.file?;
        Some(Arc::new(Self {
            file: t.key(Scope::File),
            status: t.key(Scope::Status),
            visit: t.visited,
            index,
            change: t.files.get(index)?.clone(),
        }))
    }

    fn current(&self, t: &Tab) -> bool {
        self.file == t.key(Scope::File)
            && self.visit == t.visited
            && (!t.show_local
                || (self.status == t.key(Scope::Status) && !t.status_pending && t.dirty.is_none()))
            && t.file == Some(self.index)
            && t.files.get(self.index) == Some(&self.change)
            && t.change_list.selected_count() == 1
            && t.change_list.selected_changes(&t.files) == std::slice::from_ref(&self.change)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Change,
    Conflict,
}

struct Protection {
    checkout: RegistrationHold,
    _handles: Vec<fs::File>,
}

struct Location {
    path: PathBuf,
    directory: bool,
    protection: Protection,
}

fn prepare(repo: &Repository, relative: &Path, source: Source) -> Result<Location, String> {
    // Check the original Git path before joining or touching any child.
    // In particular, a Windows trailing-space alias of ".." is unsafe.
    if repo.bare
        || relative.as_os_str().is_empty()
        || !relative.components().all(|part| {
            matches!(part, Component::Normal(name) if name.to_str().is_some_and(|name| {
                !name.eq_ignore_ascii_case(".git") && !name.ends_with(['.', ' '])
                    && !name.contains([':', '\0'])
            }))
        })
    {
        return Err("无法定位此工作树路径。".into());
    }
    let checkout = CheckoutGuard::capture(repo)?.hold_for_registration()?;
    let path = repo.root.join(relative);
    let mut handles = FileIdentity::pin_local_directories(path.parent().ok_or(UNAVAILABLE)?)
        .map_err(|_| UNAVAILABLE)?;
    let metadata = path.symlink_metadata().map_err(|_| UNAVAILABLE)?;
    if metadata.is_file() {
        let (file, _) = FileIdentity::lock_local_file(&path).map_err(|_| UNAVAILABLE)?;
        handles.push(file);
    } else if source == Source::Change && metadata.is_dir() {
        // A gitlink is a directory. Never substitute a parent folder for
        // a missing file, or open a directory in place of a conflict.
        handles = FileIdentity::pin_local_directories(&path).map_err(|_| UNAVAILABLE)?;
    } else {
        return Err(UNAVAILABLE.into());
    }
    Ok(Location {
        path,
        directory: metadata.is_dir(),
        protection: Protection {
            checkout,
            _handles: handles,
        },
    })
}

fn checkout(t: &Tab) -> Option<&Repository> {
    let repo = t.repo.as_ref()?;
    (!t.demo
        && !t.loading
        && !t.stale
        && !t.parked
        && t.offline.is_none()
        && !repo.bare
        && t.path == repo.root
        && repo.checkout_identities().is_some())
    .then_some(repo)
}

impl Shell {
    pub(super) fn reject_location(&mut self, message: &str, cx: &mut Context<Self>) {
        trace(self.startup, "explorer-item-rejected");
        self.notice = message.into();
        cx.notify();
    }

    pub(super) fn locate_change_file(
        &mut self,
        row: Option<Arc<ChangeRow>>,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = row else {
            return self.reject_location(STALE, cx);
        };
        self.locate_item(
            row.change.path.clone(),
            Source::Change,
            move |s, t, _, _| s.can_open() && row.current(t),
            cx,
        )
    }

    pub(crate) fn locate_conflict_file(
        &mut self,
        path: PathBuf,
        current: impl Fn(&Self, &Tab, &Path, &App) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        self.locate_item(path, Source::Conflict, current, cx)
    }

    fn locate_item(
        &mut self,
        path: PathBuf,
        source: Source,
        current: impl Fn(&Self, &Tab, &Path, &App) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        let live = move |s: &Shell, t: &Tab, name: &Path, cx: &App| {
            !s.overview
                && !s.actions.busy
                && s.actions.page.is_none()
                && s.plan.is_none()
                && s.input_menu.is_none()
                && s.session_warning.is_none()
                && current(s, t, name, cx)
        };
        let Some(t) = self
            .tabs
            .get(self.active)
            .filter(|t| live(self, t, &path, cx))
        else {
            return self.reject_location(STALE, cx);
        };
        let Some(repo) = checkout(t).cloned() else {
            return self.reject_location("当前工作树不可用，请刷新后重试。", cx);
        };
        let key = t.key(Scope::Load);
        let visit = t.visited;
        let worker_repo = repo.clone();
        let worker_path = path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { prepare(&worker_repo, &worker_path, source) })
                .await;
            let _ = this.update(cx, |s, cx| {
                let Some(t) = s.tabs.get(s.active).filter(|t| t.id == key.0) else {
                    trace(s.startup, "explorer-item-stale");
                    return;
                };
                if key != t.key(Scope::Load)
                    || visit != t.visited
                    || checkout(t) != Some(&repo)
                    || !live(s, t, &path, cx)
                {
                    return s.reject_location(STALE, cx);
                }
                let location = match result {
                    Ok(item) if item.protection.checkout.recheck().is_ok() => item,
                    Ok(_) => return s.reject_location(STALE, cx),
                    Err(message) => return s.reject_location(&message, cx),
                };
                if location.directory {
                    s.open_explorer_folder(location.path, location.protection, cx);
                } else {
                    s.select_explorer_file(location.path, location.protection, cx);
                }
            });
        })
        .detach();
    }
}
