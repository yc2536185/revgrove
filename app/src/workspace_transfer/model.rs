//! A transfer changes open tab membership only. Existing catalog entries,
//! aliases, bookmarks and other workspaces belong to their respective owners.
use crate::{
    Scope, Tab,
    catalog::{Catalog, Item, Workspace},
    checkout_guard::CheckoutGuard,
    open_location::Binding,
    settings::Checkouts,
};
use gpui::{EntityId, SharedString};
use revgrove_git::{CancelToken, FileIdentity, Repository, watch::normalize};
use std::{io, path::Path, time::SystemTime};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Origin {
    pub id: u64,
    slot: usize,
    generation: u64,
    active: usize,
    active_id: u64,
    space: usize,
    pub name: String,
    pub item: Item,
    pub binding: Binding,
    // Keep this only in memory and never derive Debug or serialize this type.
    pub draft: Option<(EntityId, SharedString)>,
}

fn entry<'a>(space: &'a Workspace, path: &Path) -> Result<Option<&'a Item>, String> {
    let key = normalize(path);
    let mut matches = space.repos.iter().filter(|it| normalize(&it.path) == key);
    let found = matches.next();
    if matches.next().is_some() || found.is_some_and(|it| it.path != path) {
        return Err("同一路径有不同拼写或重复条目，请先核对仓库目录。".into());
    }
    Ok(found)
}

impl Origin {
    pub fn read(
        book: &Catalog,
        tabs: &[Tab],
        active: usize,
        id: u64,
        draft: Option<(EntityId, SharedString)>,
    ) -> Result<Self, String> {
        let space = book.active();
        let (slot, tab) = tabs
            .iter()
            .enumerate()
            .find(|(_, t)| t.id == id)
            .ok_or("标签已关闭，请重新选择。")?;
        if tab.demo || !tab.path.is_absolute() || active >= tabs.len() {
            return Err("请选择实际的仓库标签。".into());
        }
        let key = normalize(&tab.path);
        if space.fixed.iter().any(|p| normalize(p) == key) {
            return Err("标签已固定，请先取消固定再移动。".into());
        }
        if tab.loading || tab.opening_view.is_some() {
            return Err("标签仍在加载，请稍后重新选择。".into());
        }
        // Parked tabs are deliberately marked stale by cache eviction.
        // They still have a binding, and both checks reopen their checkout.
        if tab.dirty.is_some() || (tab.stale && !tab.parked) {
            return Err("检测到工作树有新变化，请先打开来源标签并刷新，再重新移动。".into());
        }
        if tabs.iter().any(|t| t.id != id && normalize(&t.path) == key) {
            return Err("当前空间有重复的工作树标签，请先核对。".into());
        }
        if tab
            .status
            .as_ref()
            .is_some_and(|changes| changes.iter().any(|c| c.is_conflicted()))
        {
            return Err("工作树仍有未解决的冲突，请先处理后刷新。".into());
        }
        let item = entry(space, &tab.path)?.ok_or("来源空间的仓库条目已变化。")?;
        let binding = tab
            .binding()
            .ok_or("请先打开此标签，确认工作树身份后再移动。")?;
        Ok(Self {
            id,
            slot,
            generation: tab.key(Scope::Load).2,
            active,
            active_id: tabs[active].id,
            space: book.current,
            name: space.name.clone(),
            item: item.clone(),
            binding,
            draft,
        })
    }

    pub fn path(&self) -> &Path {
        &self.item.path
    }

    pub fn active(&self) -> bool {
        self.slot == self.active
    }

    pub fn slot(&self) -> usize {
        self.slot
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Placement {
    pub from: Origin,
    pub to: usize,
    pub name: String,
    pub existing: Option<Item>,
    pub same_title: bool,
    pub start_empty: bool,
    pub count: usize,
    selected: Option<std::path::PathBuf>,
}

impl Placement {
    pub fn plan(book: &Catalog, from: Origin, to: usize) -> Result<Self, String> {
        let dest = book.spaces.get(to).ok_or("找不到所选工作空间。")?;
        if book.current != from.space || from.name != book.active().name || from.space == to {
            return Err("来源空间已变化或与目标相同，请重新选择。".into());
        }
        let key = normalize(from.path());
        if dest
            .tabs
            .iter()
            .chain(&dest.fixed)
            .any(|p| normalize(p) == key)
        {
            return Err("目标空间已有此工作树的标签，未关闭来源标签。".into());
        }
        if dest.resume_owners.keys().any(|p| normalize(p) == key)
            || dest.checkouts.binding(from.path()).is_some()
        {
            return Err("目标空间仍有同路径的工作树记录，请先核对。".into());
        }
        let existing = entry(dest, from.path())?.cloned();
        let title = existing
            .as_ref()
            .unwrap_or(&from.item)
            .title()
            .to_lowercase();
        let same_title = dest
            .repos
            .iter()
            .any(|it| it.path != from.path() && it.title().to_lowercase() == title);
        Ok(Self {
            from,
            to,
            name: dest.name.clone(),
            existing,
            same_title,
            start_empty: dest.start_empty,
            count: dest.tabs.len(),
            selected: dest.tabs.get(dest.selected).cloned(),
        })
    }

    pub fn verify(&self, book: &Catalog, repo: &Repository) -> Result<(), String> {
        let stamp = repo
            .checkout_stamp()
            .ok_or("无法确认工作树的目录身份，请检查位置与权限。")?;
        let fingerprint = Checkouts::fingerprint(repo).ok_or("无法保存工作树身份，未移动标签。")?;
        if repo.root != self.from.path()
            || !self.from.binding.matches(repo)
            || book
                .active()
                .checkouts
                .binding(&repo.root)
                .is_some_and(|old| !old.matches(repo))
        {
            return Err("来源工作树已被替换，请检查原目录。".into());
        }
        // Another spelling can still refer to this exact physical checkout.
        // Shared common_dir alone never identifies a particular worktree.
        let same_owner = |binding: &Binding| match binding {
            Binding::Known(r) => r.checkout_stamp().as_ref() == Some(&stamp),
            Binding::Stamp(s) => s == &stamp,
            Binding::Fingerprint(digest) => digest == &fingerprint,
        };
        let dest = &book.spaces[self.to];
        if dest.resume_owners.values().any(same_owner)
            || dest
                .tabs
                .iter()
                .any(|p| dest.checkouts.binding(p).as_ref().is_some_and(same_owner))
        {
            return Err("目标空间已从另一路径打开同一工作树，请先核对标签。".into());
        }
        Ok(())
    }

    /// Build a candidate without closing or modifying live tabs. Match
    /// Shell::remove_tab_at's choice of successor when the active tab moves.
    pub fn candidate(&self, book: &Catalog, tabs: &[Tab]) -> Result<Catalog, String> {
        let path = self.from.path();
        let mut next = book.clone();
        let remaining: Vec<_> = tabs
            .iter()
            .filter(|t| !t.demo && t.id != self.from.id)
            .map(|t| t.path.clone())
            .collect();
        let selected = self
            .from
            .active
            .saturating_sub(usize::from(self.from.slot < self.from.active))
            .min(remaining.len().saturating_sub(1));
        next.active_mut().set_tabs(remaining, selected);
        let dest = &mut next.spaces[self.to];
        if self.existing.is_none() {
            let original = &self.from.item;
            dest.file(path, &original.alias, &original.group)?;
            let item = dest.ensure(path);
            item.pinned = original.pinned;
            item.bookmark = original.bookmark;
        }
        dest.ensure(path).verified_root = true;
        if dest.tabs.is_empty() {
            dest.selected = 0;
        }
        dest.tabs.push(path.into());
        dest.resume_owners
            .insert(path.into(), self.from.binding.clone());
        Ok(next)
    }
}

// An evicted or restored tab may no longer have a status list. A stash
// conflict can leave unmerged stages without any operation marker. Query
// Git in the worker and only recheck file metadata on the window thread.
#[derive(PartialEq, Eq)]
pub(super) struct TransferGuard {
    checkout: CheckoutGuard,
    index: Option<(FileIdentity, u64, SystemTime)>,
}

impl TransferGuard {
    fn index(repo: &Repository) -> Result<Option<(FileIdentity, u64, SystemTime)>, String> {
        if repo.bare {
            return Ok(None);
        }
        let path = repo.git_dir.join("index");
        let meta = match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err("无法核对工作树索引，请检查原位置并刷新。".into()),
        };
        let id = FileIdentity::read(&path).map_err(|e| e.to_string())?;
        Ok(Some((
            id,
            meta.len(),
            meta.modified().map_err(|e| e.to_string())?,
        )))
    }

    pub(super) fn check(&self, repo: &Repository) -> Result<(), String> {
        self.checkout.check()?;
        if Self::index(repo)? != self.index {
            return Err("工作树索引已变化，请刷新后重新核对。".into());
        }
        Ok(())
    }
}

pub(super) fn inspect(
    path: &Path,
    binding: &Binding,
    token: &CancelToken,
) -> Result<(Repository, TransferGuard), String> {
    let (repo, _) = crate::open_location::resolve(
        crate::runtime::git(),
        path.to_owned(),
        true,
        Some(binding),
        token,
    )
    .map_err(|e| format!("无法核对原工作树，请检查目录并刷新标签。{e}"))?;
    let ops = revgrove_operations::Operations::new(&repo, token);
    ops.check_idle().map_err(|e| e.to_string())?;
    let guard = TransferGuard {
        checkout: CheckoutGuard::capture(&repo)?,
        index: TransferGuard::index(&repo)?,
    };
    let state = ops.sequence_state().map_err(|e| e.to_string())?;
    if !state.conflicts.is_empty() {
        return Err("工作树仍有未解决的冲突，请先处理后刷新。".into());
    }
    if state.kind.is_some() || state.reason.is_some() {
        return Err("请先完成仓库中正在进行的操作并刷新。".into());
    }
    guard.check(&repo)?;
    Ok((repo, guard))
}
