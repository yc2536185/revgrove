//! Relocation is a catalog edit, not a Git worktree move. Do not use
//! Workspace::replace: that operation may merge entries and move fixed tabs.
use super::target::Target;
use crate::{
    Tab,
    catalog::{Item, Workspace},
    checkout_guard::RegistrationHold,
    open_location::Binding,
    settings::{Checkouts, Settings},
};
use revgrove_git::watch::normalize;
use std::path::{Path, PathBuf};

pub(super) const STALE: &str = "目录项、工作空间、标签、草稿或检出身份已变化，请重新核对。";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Range {
    #[default]
    Current,
    All,
}

#[derive(PartialEq, Eq)]
pub(super) struct Row {
    pub index: usize,
    pub name: String,
    pub items: Vec<(usize, Item)>,
    pub collisions: Vec<Item>,
    pub tabs: usize,
    pub fixed: usize,
    pub bound: bool,
    pub closed: Vec<u64>,
    pub issues: Vec<&'static str>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Plan {
    pub range: Range,
    pub rows: Vec<Row>,
    pub current: usize,
    pub cold: Option<(usize, u64)>,
    recent: Vec<PathBuf>,
    keep_recent: bool,
}

struct Paths {
    old: PathBuf,
    new: PathBuf,
    requested: PathBuf,
    stamp: Option<String>,
    fingerprint: Option<String>,
}

impl Paths {
    fn new(target: &Target) -> Self {
        Self {
            old: normalize(&target.old),
            new: normalize(&target.repo.root),
            requested: normalize(&target.requested),
            stamp: target.repo.checkout_stamp(),
            fingerprint: Checkouts::fingerprint(&target.repo),
        }
    }

    fn matches(&self, path: &Path) -> bool {
        let path = normalize(path);
        path == self.old || path == self.new || path == self.requested
    }

    fn owner(&self, owner: &Binding) -> bool {
        match owner {
            Binding::Known(r) => r
                .checkout_stamp()
                .is_some_and(|s| self.stamp.as_ref() == Some(&s)),
            Binding::Stamp(s) => self.stamp.as_ref() == Some(s),
            Binding::Fingerprint(s) => self.fingerprint.as_ref() == Some(s),
        }
    }

    fn bound(&self, space: &Workspace) -> bool {
        [&self.old, &self.new, &self.requested]
            .iter()
            .any(|p| space.checkouts.binding(p).is_some())
            || space
                .resume_owners
                .iter()
                .any(|(p, owner)| self.matches(p) || self.owner(owner))
            || space.tabs.iter().any(|p| {
                space
                    .checkouts
                    .binding(p)
                    .is_some_and(|owner| self.owner(&owner))
            })
    }
}

impl Plan {
    pub fn read(
        settings: &Settings,
        tabs: &[Tab],
        target: &Target,
        range: Range,
        drafts: [bool; 2],
    ) -> Result<Self, String> {
        let book = &settings.library;
        if book.active().get(&target.old).is_none() {
            return Err(STALE.into());
        }
        let keys = Paths::new(target);
        let mut rows = vec![];
        let mut cold = None;
        let mut keep_recent = false;
        for (index, space) in book.spaces.iter().enumerate() {
            let mut items = vec![];
            let mut collisions = vec![];
            for (slot, item) in space.repos.iter().enumerate() {
                let key = normalize(&item.path);
                if key == keys.old {
                    items.push((slot, item.clone()));
                } else if key == keys.new || key == keys.requested {
                    collisions.push(item.clone());
                }
            }
            if items.is_empty() {
                continue;
            }
            if range == Range::Current && index != book.current {
                keep_recent = true;
                continue;
            }
            let mut issues = vec![];
            if items.len() != 1 {
                issues.push("同一原路径有多个条目，无法确定要修改哪一项")
            }
            if !collisions.is_empty() {
                issues.push("目标已收录，不能合并目录项")
            }
            let occupied = space.tabs.iter().filter(|p| keys.matches(p)).count();
            let fixed = space.fixed.iter().filter(|p| keys.matches(p)).count();
            let bound = keys.bound(space);
            if fixed > 0 {
                issues.push("包含固定标签，请先取消固定并关闭")
            }
            if bound {
                issues.push("存在已绑定或失联的标签，请先核对并关闭")
            }
            if drafts[0] {
                issues.push("原位置有草稿，请先处理原草稿")
            }
            if drafts[1] {
                issues.push("新位置有草稿，请先处理目标草稿")
            }
            let mut live = 0;
            if index == book.current {
                for (slot, tab) in tabs.iter().enumerate() {
                    if tab.demo
                        || !(keys.matches(&tab.path)
                            || tab.binding().is_some_and(|b| keys.owner(&b)))
                    {
                        continue;
                    }
                    live += 1;
                    // Preserve the original single-space operation for an
                    // unopened, unbound saved path. Never transfer an editor.
                    if range == Range::Current
                        && tab.path == target.old
                        && !bound
                        && fixed == 0
                        && tab.visited == 0
                        && !tab.loading
                        && !tab.stale
                        && tab.repo.is_none()
                        && tab.offline.is_none()
                        && tab.problem.is_empty()
                        && tab.opening_view.is_none()
                        && tab.commit_draft.is_none()
                        && occupied == 1
                        && space.tabs.get(slot) == Some(&target.old)
                    {
                        cold = Some((slot, tab.id));
                    }
                }
            }
            let tabs = occupied.max(live);
            if tabs > 0 && !(index == book.current && cold.is_some() && tabs == 1) {
                issues.push("原位置或新位置有打开的标签，请先关闭")
            }
            let closed = space
                .closed
                .iter()
                .filter(|item| keys.matches(&item.path))
                .map(|item| item.id)
                .collect();
            rows.push(Row {
                index,
                name: space.name.clone(),
                items,
                collisions,
                tabs,
                fixed,
                bound,
                closed,
                issues,
            });
        }
        Ok(Self {
            range,
            rows,
            current: book.current,
            cold,
            recent: settings.recent.clone(),
            keep_recent,
        })
    }

    pub fn blocked(&self) -> bool {
        self.rows.is_empty() || self.rows.iter().any(|row| !row.issues.is_empty())
    }

    /// Construct all edits in a separate catalog. Publish only once, with
    /// the original settings and pending tab selection intact on failure.
    pub fn publish(
        &self,
        settings: &mut Settings,
        tabs: &[Tab],
        drafts: [bool; 2],
        target: &Target,
        hold: &RegistrationHold,
        transient: bool,
    ) -> Result<(), String> {
        if self.blocked()
            || (self.range == Range::All && transient)
            || Self::read(settings, tabs, target, self.range, drafts)? != *self
        {
            return Err(STALE.into());
        }
        let mut candidate = settings.library.clone();
        let new = &target.repo.root;
        for row in &self.rows {
            let space = &mut candidate.spaces[row.index];
            let (slot, item) = &row.items[0];
            space.forget_closed(&item.path);
            space.forget_closed(new);
            if target.requested != *new {
                space.forget_closed(&target.requested);
            }
            space.repos[*slot].path.clone_from(new);
            space.repos[*slot].verified_root = true;
        }
        if let Some((slot, _)) = self.cold {
            let active = candidate.active_mut();
            active.tabs[slot].clone_from(new);
            active.checkouts.remember(&target.repo);
            #[cfg(windows)]
            if active.checkouts.binding(new).is_none() {
                return Err("无法保存新位置的检出身份。".into());
            }
        }
        let mut recent = self.recent.clone();
        let old = normalize(&target.old);
        if !self.keep_recent && recent.iter().any(|p| normalize(p) == old) {
            let destination = normalize(new);
            let mut seen = false;
            recent.retain_mut(|p| {
                let path = normalize(p);
                if path != old && path != destination {
                    return true;
                }
                p.clone_from(new);
                !std::mem::replace(&mut seen, true)
            });
        }
        if transient {
            target.recheck(hold).map_err(|e| e.to_string())?;
            settings.library = candidate;
            settings.recent = recent;
        } else {
            let previous = std::mem::replace(&mut settings.recent, recent);
            if let Err(error) = settings.save_catalog_checked(candidate, || target.recheck(hold)) {
                settings.recent = previous;
                return Err(format!("工作空间保存失败，所有目录项均已保留。{error}"));
            }
        }
        settings.remember_opened(new, false);
        Ok(())
    }
}
