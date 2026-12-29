//! Explicit local verification and recovery, without a filter process or
//! transport. The index pointer is the authority for both digest and size.
use super::*;
use crate::{SyncProgress, SyncStage};
use std::fmt;

#[cfg(windows)]
mod files;
#[cfg(windows)]
mod stream;
#[cfg(windows)]
mod windows_ops;
#[cfg(windows)]
use super::local_preview::windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LfsIntegrity {
    Pointer,
    Verified,
    Missing,
    SizeMismatch,
    DigestMismatch,
    Unavailable,
}
impl LfsIntegrity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pointer => "与索引指针逐字节相同",
            Self::Verified => "大小与 SHA-256 均已核对",
            Self::Missing => "缺失",
            Self::SizeMismatch => "长度与指针不同",
            Self::DigestMismatch => "长度相同，SHA-256 不符",
            Self::Unavailable => "不可安全读取",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LfsReview {
    pub cache: LfsIntegrity,
    pub working: LfsIntegrity,
    pub remote_urls: usize,
    pub custom_endpoint: bool,
}
impl LfsReview {
    pub fn summary(&self) -> String {
        format!(
            "本机对象  {}\n工作区  {}\n{}。仅查看本机配置，未联系远端。",
            self.cache.label(),
            self.working.label(),
            if self.custom_endpoint {
                "检测到自定义 LFS 地址".to_owned()
            } else {
                format!("远端 URL 配置 {} 项", self.remote_urls)
            }
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum LfsObjectAction {
    Import(PathBuf),
    Materialize,
}

pub struct LfsObjectPlan {
    #[cfg(windows)]
    owner: Repository,
    #[cfg(windows)]
    entry: LfsEntry,
    #[cfg(windows)]
    evidence: windows_ops::Evidence,
    action: LfsObjectAction,
    summary: String,
}
impl fmt::Debug for LfsObjectPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LfsObjectPlan")
            .field("materialize", &self.is_checkout())
            .finish_non_exhaustive()
    }
}
impl LfsObjectPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn is_checkout(&self) -> bool {
        matches!(self.action, LfsObjectAction::Materialize)
    }
}

impl Repository {
    pub fn review_lfs_object(&self, entry: &LfsEntry, cancel: &CancelToken) -> Result<LfsReview> {
        #[cfg(windows)]
        {
            windows_ops::review(self, entry, cancel)
        }
        #[cfg(not(windows))]
        {
            let _ = (entry, cancel);
            Err(invalid("当前平台无法安全校验本机 LFS 对象"))
        }
    }
    pub fn preview_lfs_object(
        &self,
        entry: &LfsEntry,
        action: LfsObjectAction,
        cancel: &CancelToken,
    ) -> Result<LfsObjectPlan> {
        #[cfg(windows)]
        {
            windows_ops::preview(self, entry, action, cancel)
        }
        #[cfg(not(windows))]
        {
            let _ = (entry, action, cancel);
            Err(invalid("当前平台无法安全校验本机 LFS 对象"))
        }
    }
    pub fn apply_lfs_object(
        &self,
        plan: &LfsObjectPlan,
        cancel: &CancelToken,
        progress: impl FnMut(SyncProgress),
    ) -> Result<String> {
        #[cfg(windows)]
        {
            windows_ops::apply(self, plan, cancel, progress)
        }
        #[cfg(not(windows))]
        {
            let _ = (plan, cancel, progress);
            Err(invalid("当前平台无法安全校验本机 LFS 对象"))
        }
    }
}
