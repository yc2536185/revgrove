//! A second window reopens a *specific* commit or ordered comparison. The
//! command line only carries explicit object IDs and the checkout identity.
//! No draft, shell command, query string or row index crosses the boundary.
use crate::{
    DiffTarget, Jobs, Payload, Repository, Shell, Tab, history, instance, open_location, runtime,
    trace,
};
use revgrove_git::CancelToken;
use std::{ffi::OsString, path::PathBuf, process::Command};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Commit(String),
    Compare {
        a: String,
        b: String,
        base: Option<String>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub target: Target,
    pub checkout: Option<String>,
}

const INVALID_ID: &str = "查看版本需要 40 或 64 位完整的十六进制提交 ID";
pub(crate) const VIEW_COMMIT: &str = "--view-commit";
pub(crate) const VIEW_COMPARE: &str = "--view-compare";
pub(crate) const VIEW_BASE: &str = "--view-base";
pub(crate) const VIEW_CHECKOUT: &str = "--view-checkout";

impl Target {
    pub fn parse(
        flag: &str,
        args: &mut impl Iterator<Item = OsString>,
    ) -> Result<Self, &'static str> {
        let mut next_id = || {
            let s = args
                .next()
                .and_then(|s| s.into_string().ok())
                .ok_or(INVALID_ID)?;
            if !matches!(s.len(), 40 | 64) || !s.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                return Err(INVALID_ID);
            }
            Ok(s.to_ascii_lowercase())
        };
        let a = next_id()?;
        if flag == VIEW_COMMIT {
            return Ok(Self::Commit(a));
        }
        let b = next_id()?;
        let base = match flag {
            VIEW_COMPARE => None,
            VIEW_BASE => Some(next_id()?),
            _ => return Err("未知的版本窗口类型"),
        };
        if a.len() != b.len() || base.as_ref().is_some_and(|x| x.len() != a.len()) {
            return Err("比较端点必须使用同一种对象 ID 格式");
        }
        Ok(Self::Compare { a, b, base })
    }
    fn verify(&self, repo: &Repository, c: &CancelToken) -> Result<(), String> {
        let require = |id: &str| -> Result<(), String> {
            let resolved = history::resolve_local_commit(repo, id, c)?;
            if resolved != id {
                return Err("提交 ID 不匹配，已取消打开".into());
            }
            Ok(())
        };
        match self {
            Self::Commit(id) => require(id),
            Self::Compare { a, b, base } => {
                require(a)?;
                require(b)?;
                if let Some(id) = base {
                    let result = repo.comparison_bases(a, b, c).map_err(|e| e.to_string())?;
                    if !result.bases.contains(id) {
                        return Err("指定基点不再是两个端点的共同基点".into());
                    }
                }
                Ok(())
            }
        }
    }
}

impl Request {
    pub(crate) fn add_args(&self, cmd: &mut Command) {
        match &self.target {
            Target::Commit(oid) => {
                cmd.arg(VIEW_COMMIT).arg(oid);
            }
            Target::Compare { a, b, base } => {
                cmd.arg(if base.is_some() {
                    VIEW_BASE
                } else {
                    VIEW_COMPARE
                })
                .arg(a)
                .arg(b)
                .args(base);
            }
        }
        if let Some(value) = &self.checkout {
            cmd.arg(VIEW_CHECKOUT).arg(value);
        }
    }
    fn resolve(&self, path: PathBuf, c: &CancelToken) -> Result<Repository, String> {
        // Require the exact root. Losing an inner .git may not open the parent.
        let (repo, _) = open_location::resolve(runtime::git(), path, true, None, c)
            .map_err(|e| e.to_string())?;
        if self.checkout.is_some() && self.checkout != repo.checkout_stamp() {
            return Err("工作树或 Git 目录已更换，不能在替代仓库中打开原来的版本".into());
        }
        self.target.verify(&repo, c)?;
        Ok(repo)
    }
    pub(crate) fn load(&self, tab: &Tab, jobs: &Jobs, cancel: CancelToken) {
        let view = self.clone();
        let path = tab.path.clone();
        jobs.run(tab.key(crate::Scope::Load), cancel, move |c| {
            Ok(match view.resolve(path, c) {
                Ok(repo) => Payload::Open(repo, None),
                Err(error) => Payload::Unavailable(error),
            })
        });
    }
}

impl Tab {
    /// Include the displayed endpoints in Task View. Only use resolved
    /// state, so a missing commit cannot masquerade as an open snapshot.
    pub(crate) fn append_window_target(&self, title: &mut String) {
        use crate::short;
        use std::fmt::Write;
        if self.loading || self.show_local {
            return;
        }
        match &self.target {
            Some(DiffTarget::Commit(id)) => {
                let _ = write!(title, "  ·  {}", short(id));
            }
            Some(DiffTarget::Range(a, b)) => {
                let _ = write!(title, "  ·  {} → {}", short(a), short(b));
            }
            _ => {}
        }
    }
    pub(crate) fn window_target(&self) -> Option<Target> {
        if self.demo
            || self.loading
            || self.show_local
            || self.repo.is_none()
            || self.inspecting.is_some()
            || self.comparing_file_revisions()
        {
            return None;
        }
        match self.target.as_ref()? {
            DiffTarget::Commit(id)
                if self
                    .selected
                    .and_then(|i| self.history.commits.get(i))
                    .is_some_and(|c| &c.id == id) =>
            {
                Some(Target::Commit(id.clone()))
            }
            DiffTarget::Range(..) => self.snapshot_pair(),
            _ => None,
        }
    }
}

impl Shell {
    pub(crate) fn separate_snapshot(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let (Some(repo), Some(target)) = (&tab.repo, tab.window_target()) else {
            return;
        };
        let request = Request {
            target,
            checkout: repo.checkout_stamp(),
        };
        self.notice = match instance::snapshot(&repo.root, &request) {
            Ok(()) => {
                trace(self.startup, "window-snapshot");
                "已请求在独立只读窗口打开所选版本".to_string()
            }
            Err(error) => format!("无法打开版本窗口 · {error}"),
        };
    }
}
