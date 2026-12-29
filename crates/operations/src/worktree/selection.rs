//! Bind a displayed Git registration to the checkout that supplied it. No
//! handles survive the list worker. Offline lock protection uses the private
//! registration even though the checkout's .git file is out of reach.
use super::{
    Operations, WorktreeAction, WorktreePlan, invalid,
    paths::{is_redirect, reject_redirects},
};
use revgrove_git::{FileIdentity, Result, Worktree, watch::normalize};
use std::{
    collections::HashMap,
    fs,
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const CHANGED: &str = "工作树目录、Git 指针或登记状态已变化，请关闭预览并按 F5 刷新。";

// Compare both file IDs and contents. Replacing a file with an identical
// copy and overwriting a pointer in place are distinct changes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pointer(FileIdentity, Vec<u8>);

impl Pointer {
    fn read(path: &Path) -> Result<Self> {
        let id = FileIdentity::single_file(path)?;
        let file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        const LIMIT: usize = 64 * 1024;
        if FileIdentity::opened_file(&file)? != id
            || file.take((LIMIT + 1) as u64).read_to_end(&mut bytes)? > LIMIT
            || FileIdentity::single_file(path)? != id
        {
            return Err(invalid(CHANGED));
        }
        Ok(Self(id, bytes))
    }

    // Resolve only text here. Do not follow a changed link to a location
    // outside the owner's worktrees directory just to populate the list.
    fn target(&self, parent: &Path, prefix: &str) -> Option<PathBuf> {
        let value = std::str::from_utf8(&self.1)
            .ok()?
            .trim_end_matches(['\r', '\n'])
            .strip_prefix(prefix)?;
        if value.is_empty() || value.chars().any(char::is_control) {
            return None;
        }
        let value = Path::new(value);
        if !value.is_absolute()
            && (value.has_root() || matches!(value.components().next(), Some(Component::Prefix(_))))
        {
            return None;
        }
        let mut path = PathBuf::new();
        for part in parent.join(value).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    if !path.pop() {
                        return None;
                    }
                }
                _ => path.push(part.as_os_str()),
            }
        }
        Some(normalize(&path))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeSelection {
    row: Worktree,
    admin: PathBuf,
    admin_id: FileIdentity,
    common_id: FileIdentity,
    back: Pointer,
    common: Pointer,
    checkout: Option<(FileIdentity, Pointer)>,
}

impl WorktreeSelection {
    pub fn root_id(&self) -> Option<FileIdentity> {
        self.checkout.as_ref().map(|(id, _)| *id)
    }

    fn capture(row: &Worktree, admin: &Path, back: Pointer, common_dir: &Path) -> Result<Self> {
        let admin_id = FileIdentity::read(admin)?;
        let common = Pointer::read(&admin.join("commondir"))?;
        if common.target(admin, "") != Some(normalize(common_dir))
            || back.target(admin, "") != Some(normalize(&row.path.join(".git")))
        {
            return Err(invalid(CHANGED));
        }
        let checkout = match row.path.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                let id = FileIdentity::read(&row.path)?;
                let dot = Pointer::read(&row.path.join(".git"))?;
                if dot.target(&row.path, "gitdir: ") != Some(normalize(admin)) {
                    return Err(invalid(CHANGED));
                }
                Some((id, dot))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            _ => return Err(invalid(CHANGED)),
        };
        Ok(Self {
            row: row.clone(),
            admin: admin.to_owned(),
            admin_id,
            common_id: FileIdentity::read(common_dir)?,
            back,
            common,
            checkout,
        })
    }

    pub(super) fn check(&self, plan: &WorktreePlan) -> Result<()> {
        let path = match &plan.action {
            WorktreeAction::Lock { path, .. } => path,
            WorktreeAction::Move { from: path, .. }
            | WorktreeAction::Remove { path }
            | WorktreeAction::Unlock { path }
                if self.checkout.is_some() =>
            {
                path
            }
            _ => return Err(invalid(CHANGED)),
        };
        if path != &self.row.path
            || !plan.linked(path).is_ok_and(|row| row == self.row)
            || self.admin.parent() != Some(&plan.owner.common_dir.join("worktrees"))
            || plan
                .owner
                .checkout_identities()
                .is_none_or(|ids| ids[2] != self.common_id)
        {
            return Err(invalid(CHANGED));
        }
        let fresh = reject_redirects(&self.admin)
            .and_then(|()| Pointer::read(&self.admin.join("gitdir")))
            .and_then(|back| Self::capture(&self.row, &self.admin, back, &plan.owner.common_dir));
        if !fresh.is_ok_and(|observed| observed == *self) {
            return Err(invalid(CHANGED));
        }
        // The operation itself must have read the same directory and
        // pointer files, including if the path changed during preflight.
        if !plan.affected.is_empty()
            && let Some((root, dot)) = &self.checkout
        {
            for id in [*root, dot.0, self.admin_id, self.back.0, self.common.0] {
                if !plan.identities.iter().any(|(_, observed)| *observed == id) {
                    return Err(invalid(CHANGED));
                }
            }
        }
        Ok(())
    }
}

impl Operations<'_> {
    /// Build only the requested rows, in one pass over Git's private
    /// registrations. A malformed or ambiguous row remains browsable,
    /// with no write ticket. No Git commands run here.
    pub fn worktree_selections(
        &self,
        rows: &[Worktree],
    ) -> HashMap<PathBuf, Arc<WorktreeSelection>> {
        let mut result = HashMap::new();
        if self.cancel.is_cancelled() || rows.is_empty() {
            return result;
        }
        let mut wanted = HashMap::new();
        for row in rows.iter().filter(|r| !r.bare && r.path.is_absolute()) {
            wanted
                .entry(normalize(&row.path.join(".git")))
                .and_modify(|r| *r = None)
                .or_insert(Some((row, false)));
        }
        let store = self.repo.common_dir.join("worktrees");
        if reject_redirects(&store).is_err() {
            return result;
        }
        let mut visit = |admin: PathBuf| {
            if admin.parent() != Some(&store)
                || !admin
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir() && !is_redirect(&m))
            {
                return;
            }
            let Ok(back) = Pointer::read(&admin.join("gitdir")) else {
                return;
            };
            let Some(path) = back.target(&admin, "") else {
                return;
            };
            let Some(Some((row, seen))) = wanted.get_mut(&path) else {
                return;
            };
            // A second private directory must not win by enumeration
            // order, including for a checkout that is currently missing.
            if std::mem::replace(seen, true) {
                result.remove(&row.path);
                return;
            }
            if let Ok(shown) = WorktreeSelection::capture(row, &admin, back, &self.repo.common_dir)
            {
                result.insert(row.path.clone(), Arc::new(shown));
            }
        };
        if rows.len() == 1 && rows[0].path == self.repo.root {
            visit(self.repo.git_dir.clone());
        } else if let Ok(dirs) = fs::read_dir(&store) {
            for dir in dirs.flatten() {
                if self.cancel.is_cancelled() {
                    return HashMap::new();
                }
                visit(dir.path());
            }
        }
        if self.cancel.is_cancelled() {
            result.clear();
        }
        result
    }
}
