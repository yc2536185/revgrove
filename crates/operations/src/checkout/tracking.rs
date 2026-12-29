use super::{Operations, invalid};
use revgrove_git::{ErrorKind, Result, run_operation};

#[derive(PartialEq, Eq)]
pub(super) struct Mapping {
    pub origin: String,
    pub branch: String,
    pub config: Vec<u8>,
}

impl Operations<'_> {
    /// Read only local configuration. A remote-tracking ref can be used while
    /// its server (or removable drive) is offline. It must map to exactly one
    /// remote and source branch for Git's --track=direct to be predictable.
    pub(crate) fn checkout_tracking_config(&self, remote: &str) -> Result<Vec<u8>> {
        let mapping = self.tracking_mapping(remote)?;
        // Keep the existing manual checkout/worktree contract. Only the
        // automatic action derives its local branch from the entire mapping.
        if mapping.origin.contains('/') {
            return Err(invalid("请确认远程及对应的分支跟踪映射"));
        }
        Ok(mapping.config)
    }

    pub(super) fn tracking_mapping(&self, remote: &str) -> Result<Mapping> {
        let mut cmd = self.repo.command("config");
        cmd.args([
            "--null",
            "--get-regexp",
            r"^(remote\..*\.(url|fetch|mirror)|branch\.autosetuprebase)$",
        ]);
        let data = run_operation(&mut cmd, None, self.cancel).map_err(|e| {
            if e.kind == ErrorKind::Cancelled {
                e
            } else {
                invalid("无法核对远程配置")
            }
        })?;
        let full = format!("refs/remotes/{remote}");
        let mut mapping = None;
        let mut urls = Vec::new();
        let mut excluded = Vec::new();
        for row in data.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let mut fields = row.splitn(2, |b| *b == b'\n');
            let key = fields
                .next()
                .and_then(|s| std::str::from_utf8(s).ok())
                .ok_or_else(|| invalid("无法核对远程名称"))?;
            let value = fields.next().unwrap_or_default();
            let Some((owner, field)) = key.strip_prefix("remote.").and_then(|s| s.rsplit_once('.'))
            else {
                continue;
            };
            if field == "url" && !value.is_empty() {
                urls.push(owner);
            }
            if field != "fetch" {
                continue;
            }
            let raw = std::str::from_utf8(value).map_err(|_| invalid("无法核对远程映射"))?;
            let spec = raw.strip_prefix('+').unwrap_or(raw);
            if spec.starts_with('^') {
                excluded.push(owner);
                continue;
            }
            if let Some((_, destination)) = spec.split_once(':')
                && (destination == full
                    || destination.split_once('*').is_some_and(|(left, right)| {
                        full.starts_with(left) && full.ends_with(right)
                    }))
            {
                // Both an owner and a branch may contain '/'. Never guess
                // the first component or pick the longest owner on a tie.
                let branch = remote
                    .strip_prefix(owner)
                    .and_then(|tail| tail.strip_prefix('/'))
                    .filter(|b| !b.is_empty() && *b != "HEAD" && !owner.starts_with('-'))
                    .ok_or_else(|| invalid("无法确定同名远程分支，请核对远程映射"))?;
                let standard = format!("refs/heads/*:refs/remotes/{owner}/*");
                let exact = format!("refs/heads/{branch}:{full}");
                if mapping.is_some() || (spec != standard && spec != exact) {
                    return Err(invalid("远程跟踪映射不唯一或不同名，无法安全确定上游"));
                }
                mapping = Some((owner, branch));
            }
        }
        let (origin, branch) = mapping.ok_or_else(|| invalid("未找到对应的远程跟踪映射"))?;
        if excluded.contains(&origin) {
            return Err(invalid("远程配置含排除规则，请先核对抓取范围"));
        }
        if urls.iter().filter(|&&name| name == origin).count() != 1 {
            return Err(invalid("请确认已配置单一远程及对应的分支跟踪映射"));
        }
        Ok(Mapping {
            origin: origin.into(),
            branch: branch.into(),
            config: data,
        })
    }
}
