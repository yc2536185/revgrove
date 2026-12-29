use super::lifecycle::{check_entries, require_reachable};
use super::paths::reject_redirects;
use super::{Operations, WorktreeAction, WorktreePlan, invalid};
use revgrove_git::{Result, Worktree, run_operation};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Freeze a relative time such as 3.months.ago at the first preview. A new
/// candidate must not become eligible while the confirmation dialog is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PruneEvidence {
    setting: String,
    expiry: String,
    diagnostics: Vec<u8>,
    admins: Vec<PathBuf>,
}

impl PruneEvidence {
    pub(super) fn recheck(&self, ops: &Operations<'_>) -> Result<()> {
        // A Git prune is repository-wide. Recheck the complete native set
        // after the potentially slow per-worktree safety checks.
        if ops.repo.worktree_prune_preview(&self.expiry, ops.cancel)? != self.diagnostics {
            return Err(invalid("清理候选在检查期间变化，请重新预演"));
        }
        Ok(())
    }

    pub(super) fn verify_result(&self) -> Result<()> {
        // Git can report success while diagnosing a failed directory removal.
        for admin in &self.admins {
            if admin.try_exists()? {
                return Err(invalid("部分工作树记录未能清理，请刷新并重新检查"));
            }
        }
        Ok(())
    }
}

impl WorktreePlan {
    pub(super) fn prune(
        &mut self,
        ops: &Operations<'_>,
        previous: Option<&PruneEvidence>,
    ) -> Result<()> {
        let setting = if self.action == WorktreeAction::PruneNow {
            "now".to_owned()
        } else {
            let mut cmd = self.owner.command("config");
            cmd.args(["--get", "--default=3.months.ago", "gc.worktreePruneExpire"]);
            let bytes = run_operation(&mut cmd, None, ops.cancel)?;
            let raw = std::str::from_utf8(&bytes).map_err(|_| invalid("无法读取工作树保留期限"))?;
            let raw = raw.strip_suffix('\n').unwrap_or(raw);
            if raw.trim().is_empty() || raw.chars().any(char::is_control) {
                return Err(invalid("工作树保留期限无效"));
            }
            raw.to_owned()
        };
        let expiry = match previous {
            Some(old) if old.setting == setting => old.expiry.clone(),
            Some(_) => return Err(invalid("工作树保留期限已变化，请重新预演")),
            None => parse_expiry(ops, &setting)?,
        };
        let disabled = expiry == "never";
        let diagnostics = if disabled {
            Vec::new()
        } else {
            self.owner.worktree_prune_preview(&expiry, ops.cancel)?
        };
        let mut text = if expiry == "now" {
            "立即清理工作树登记（包括尚未过期的记录）。".to_owned()
        } else {
            format!("按 Git 保留期限 {setting} 清理工作树登记。")
        };
        let mut admins = Vec::new();
        for (id, reason) in candidates(&diagnostics)? {
            let admin = self.owner.common_dir.join("worktrees").join(id);
            let tree = self.validate_candidate(ops, &admin, reason)?;
            if self.affected.contains(&tree.path) {
                return Err(invalid("存在重复工作树登记，请先手动核对"));
            }
            text.push_str(&format!(
                "\n{} · {} · {}",
                tree.path.display(),
                tree.branch.as_deref().unwrap_or("分离 HEAD"),
                tree.head.as_deref().unwrap_or_default()
            ));
            self.affected.push(tree.path);
            admins.push(admin);
        }
        if self.affected.is_empty() {
            text = if disabled {
                "Git 配置已禁用工作树清理，无需清理".into()
            } else {
                format!("无需清理工作树（保留期限 {setting}）")
            };
        } else {
            text.push_str(
                "\n将删除以上工作树的管理记录。若目录已移动或磁盘暂时离线，请先修复或锁定工作树。",
            );
        }
        self.summary = text;
        self.args.extend([
            "prune".into(),
            "--verbose".into(),
            format!("--expire={expiry}").into(),
        ]);
        self.pruning = Some(PruneEvidence {
            setting,
            expiry,
            diagnostics,
            admins,
        });
        self.success = "已清理预演中的工作树记录";
        Ok(())
    }

    fn validate_candidate(
        &mut self,
        ops: &Operations<'_>,
        admin: &Path,
        reason: &str,
    ) -> Result<Worktree> {
        self.require_admin(admin)?;
        let (gitfile, _) = self.pointer(&admin.join("gitdir"), "")?;
        let root = gitfile
            .parent()
            .filter(|_| gitfile.ends_with(".git"))
            .ok_or_else(|| invalid("无法确定失联工作树的原始目录"))?;
        let tree = self.linked(root)?;
        if tree.locked.is_some()
            || tree.prunable.as_deref() != Some(reason)
            || !matches!(fs::symlink_metadata(root), Err(e) if e.kind() == ErrorKind::NotFound)
        {
            return Err(invalid("只允许清理已明确失联且未锁定的登记"));
        }
        let parent = root
            .parent()
            .filter(|p| p.is_dir())
            .ok_or_else(|| invalid("工作树上级目录也不可用，请先确认磁盘已连接"))?;
        reject_redirects(parent)?;
        self.bind(parent)?;
        self.bind(&admin.join("HEAD"))?;
        self.bind(&admin.join("index"))?;
        Operations::check_idle_dir(admin)?;
        if admin.join("modules").try_exists()? || admin.join("locked").try_exists()? {
            return Err(invalid("登记中仍有子模块或锁，请先修复工作树"));
        }
        require_reachable(ops, &tree)?;

        // A missing checkout can still have valuable staged changes. Read
        // precisely that worktree's index, never the host checkout's index.
        let isolated = |subcommand| {
            let mut cmd = self.owner.command(subcommand);
            cmd.env("GIT_DIR", admin).env("GIT_WORK_TREE", root);
            cmd
        };
        let mut diff = isolated("diff-index");
        diff.args([
            "--cached",
            "--raw",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "HEAD",
            "--",
        ]);
        if !run_operation(&mut diff, None, ops.cancel)?.is_empty() {
            return Err(invalid(format!(
                "失联工作树仍有暂存改动，请先修复 {}",
                root.display()
            )));
        }
        let mut files = isolated("ls-files");
        files.args(["--stage", "-v", "-z"]);
        check_entries(&run_operation(&mut files, None, ops.cancel)?)?;
        Ok(tree)
    }
}

fn parse_expiry(ops: &Operations<'_>, setting: &str) -> Result<String> {
    // Parse exactly the displayed value using Git's date parser and an
    // empty input config. Do not re-read a potentially changed setting.
    let mut cmd = ops.repo.command("config");
    cmd.args(["--file", "-", "--type=expiry-date", "--get"])
        .arg(format!("--default={setting}"))
        .arg("gc.worktreePruneExpire");
    let value = run_operation(&mut cmd, Some(b""), ops.cancel)?;
    let time = std::str::from_utf8(&value)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .ok_or_else(|| invalid("Git 无法解析工作树保留期限"))?;
    Ok(match time {
        0 => "never".into(),
        u64::MAX => "now".into(),
        n => format!("@{n} +0000"),
    })
}

fn candidates(bytes: &[u8]) -> Result<Vec<(&str, &str)>> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("工作树预演不是有效的 UTF-8"))?;
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(invalid("工作树清理预演被截断"));
    }
    text.lines()
        .map(|line| {
            let (id, reason) = line
                .strip_prefix("Removing worktrees/")
                .and_then(|s| s.split_once(": "))
                .ok_or_else(|| invalid("无法识别 Git 清理诊断，未执行清理"))?;
            let mut parts = Path::new(id).components();
            if !matches!(parts.next(), Some(Component::Normal(_)))
                || parts.next().is_some()
                || id.contains(['/', '\\', ':'])
                || reason.is_empty()
            {
                return Err(invalid("工作树清理记录不完整或路径不安全"));
            }
            Ok((id, reason))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::candidates;

    #[test]
    fn diagnostics_must_identify_single_complete_admin_names() {
        assert!(candidates(b"").unwrap().is_empty());
        assert_eq!(
            candidates("Removing worktrees/中文-one: missing\n".as_bytes()).unwrap(),
            vec![("中文-one", "missing")]
        );
        for line in [
            "warning: unable to read metadata\n",
            "Removing worktrees/../other: bad\n",
            "Removing worktrees/.: bad\n",
            "Removing worktrees/one: truncated",
        ] {
            assert!(candidates(line.as_bytes()).is_err());
        }
    }
}
