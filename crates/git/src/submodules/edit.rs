//! Review a declaration only. Reconfiguring the initialized child or its
//! parent URL is a separate operation on the committed manifest.
use super::{
    Source, Submodule, SubmoduleState, guard, inspect, invalid, settings, update, valid_path,
};
use crate::{CancelToken, FileIdentity, Repository, Result};
use std::{fmt, path::Path};

#[derive(Clone, PartialEq, Eq)]
pub struct SubmoduleEdit {
    owner: Repository,
    entry: Submodule,
    parent: guard::Snapshot,
    child: Option<guard::Snapshot>,
    ids: Vec<FileIdentity>,
    url: Option<String>,
    branch: Option<String>,
    edits: Vec<(String, Option<String>)>,
    summary: String,
}

impl fmt::Debug for SubmoduleEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubmoduleEdit")
            .field("path", &self.entry.path)
            .finish_non_exhaustive()
    }
}
impl SubmoduleEdit {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    /// Only validated new values are returned, never a previous raw URL.
    pub fn edits(&self) -> &[(String, Option<String>)] {
        &self.edits
    }
    pub fn recheck(&self, repo: &Repository, cancel: &CancelToken) -> Result<()> {
        if self.owner != *repo
            || repo.preview_submodule_edit(
                &self.entry,
                self.url.as_deref(),
                self.branch.as_deref(),
                cancel,
            )? != *self
        {
            return Err(invalid("父仓库、子模块、声明或索引已变化，请重新预览"));
        }
        Ok(())
    }
}

impl Repository {
    /// A missing URL keeps the existing declaration. A missing branch
    /// removes the branch override. No transfer is attempted by an edit.
    pub fn preview_submodule_edit(
        &self,
        selected: &Submodule,
        url: Option<&str>,
        branch: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<SubmoduleEdit> {
        let entry = self.current_module(selected, cancel)?;
        if entry.depth != 0 || entry.repo != *self || !valid_path(Path::new(&entry.name)) {
            return Err(invalid("请在实际父仓库内编辑直接子模块"));
        }
        if entry.index.is_none()
            || entry.committed != entry.index
            || entry.declared.url.is_none()
            || !matches!(
                entry.state,
                SubmoduleState::Normal
                    | SubmoduleState::Modified
                    | SubmoduleState::RevisionChanged
                    | SubmoduleState::Uninitialized
            )
        {
            return Err(invalid("请先核对子模块登记、已暂存的 gitlink 或冲突"));
        }
        update::idle(self)?;
        let parent = guard::Snapshot::read(self)?;
        update::clean_manifest(self, cancel)?;
        if settings(self, Source::Effective, cancel)?
            .remove(&entry.name)
            .unwrap_or_default()
            != entry.local
        {
            return Err(invalid("子模块配置存在外部覆盖，请先核对"));
        }
        let mut ids = Vec::new();
        inspect::directory(&self.root, &entry.direct)?;
        let mut component = self.root.clone();
        for part in entry.direct.components() {
            component.push(part);
            if !component.try_exists()? {
                break;
            }
            ids.push(FileIdentity::read(&component)?);
        }
        let child = if let Some(child) = entry.child.as_ref() {
            update::idle(child)?;
            ids.push(FileIdentity::read(&child.root.join(".git"))?);
            Some(guard::Snapshot::read(child)?)
        } else {
            None
        };
        let mut edits = Vec::new();
        let mut summary = format!(
            "修改 .gitmodules 中的 {} · {}",
            entry.name,
            entry.path.display()
        );
        if let Some(source) = url
            && Some(source) != entry.declared.url.as_deref()
        {
            let address = guard::address(self, source, cancel)?;
            if let Some(child) = entry.child.as_ref() {
                address.check_rewrites(&mut child.command("config"), cancel)?;
            }
            let label = if address.transport == "file" {
                source.to_owned()
            } else {
                crate::remotes::display(source)
            };
            let old = entry
                .declared
                .url
                .as_deref()
                .filter(|s| {
                    Path::new(s).is_absolute()
                        && !s.starts_with(['/', '\\'])
                        && !s.chars().any(char::is_control)
                })
                .unwrap_or(&entry.source);
            summary.push_str(&format!(
                "\n来源  {old} → {label}\n提交声明后可另行预览同步 URL。"
            ));
            edits.push((
                format!("submodule.{}.url", entry.name),
                Some(source.to_owned()),
            ));
        }
        if branch != entry.declared.branch.as_deref() {
            if let Some(name) = branch {
                guard::branch(self, name, true, cancel)?;
            }
            summary.push_str(&format!(
                "\n跟踪分支  {} → {}",
                entry.declared.branch.as_deref().unwrap_or("默认"),
                branch.unwrap_or("默认")
            ));
            if entry.local.branch.is_some() {
                summary.push_str("\n已有本地分支覆盖，请另行核对实际生效值。");
            }
            edits.push((
                format!("submodule.{}.branch", entry.name),
                branch.map(str::to_owned),
            ));
        }
        if edits.is_empty() {
            return Err(invalid("子模块声明没有变化"));
        }
        summary.push_str("\n只改当前工作树的 .gitmodules。不暂存、不更改本地配置或子仓，不抓取。");
        Ok(SubmoduleEdit {
            owner: self.clone(),
            entry,
            parent,
            child,
            ids,
            url: url.map(str::to_owned),
            branch: branch.map(str::to_owned),
            edits,
            summary,
        })
    }
}
