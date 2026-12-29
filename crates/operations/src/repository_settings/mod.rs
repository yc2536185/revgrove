//! Explicit per-repository configuration. Never enumerate arbitrary keys,
//! invoke an editor, or copy a raw config value into diagnostics.
pub(crate) mod atomic;
mod branches;
mod ignore;
mod keys;

use super::{Operations, invalid};
pub use branches::{BranchDirectory, DescriptionPlan};
pub use ignore::{IgnoreAction, IgnorePlan, IgnoreRule, IgnoreRules, literal_ignore_rule};
pub use keys::{ConfigKey, ConfigScope, ConfigValue};
use revgrove_git::{CancelToken, Error, ErrorKind, FileIdentity, Result, run_operation};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
    process::Command,
};

#[derive(Clone, PartialEq, Eq)]
pub struct RepositorySettings {
    pub values: Vec<ConfigValue>,
    pub branch: Option<String>,
    pub worktree_config: bool,
}

impl RepositorySettings {
    pub fn get(&self, key: ConfigKey) -> Option<&ConfigValue> {
        self.values.iter().find(|item| item.key == key)
    }
    pub fn missing_identity(&self) -> bool {
        [ConfigKey::UserName, ConfigKey::UserEmail]
            .into_iter()
            .any(|key| {
                self.get(key)
                    .and_then(|row| row.effective.as_ref())
                    .is_none()
            })
    }
}

impl fmt::Debug for RepositorySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RepositorySettings")
            .field("keys", &self.values.len())
            .field("worktree_config", &self.worktree_config)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SettingEdit {
    pub key: ConfigKey,
    /// None removes just the direct local override. Inherited values remain.
    pub value: Option<String>,
}

impl fmt::Debug for SettingEdit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingEdit")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SettingsPlan {
    snapshot: RepositorySettings,
    head: Option<String>,
    ids: [FileIdentity; 3],
    source: atomic::Stamp,
    edits: Vec<SettingEdit>,
    summary: String,
}

impl SettingsPlan {
    pub fn summary(&self) -> &str {
        &self.summary
    }
    pub fn edits(&self) -> &[SettingEdit] {
        &self.edits
    }
}

impl fmt::Debug for SettingsPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SettingsPlan")
            .field("edits", &self.edits)
            .finish_non_exhaustive()
    }
}

fn safe_error(mut error: Error) -> Error {
    if !matches!(error.kind, ErrorKind::InvalidInput | ErrorKind::Cancelled) {
        error.message = "无法读取或更新本地仓库设置，请核对仓库权限和配置格式".into();
    }
    error
}

pub(crate) fn config_command(ops: &Operations<'_>) -> Command {
    let mut cmd = ops.repo.command("config");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_TRACE")
        {
            cmd.env_remove(name);
        }
    }
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TRACE_REDACT", "1")
        .env_remove("GIT_CURL_VERBOSE");
    cmd
}

enum Scope<'a> {
    Local,
    Effective,
    Pending(&'a Path),
}

impl Operations<'_> {
    pub fn repository_settings(&self) -> Result<RepositorySettings> {
        self.check_snapshot().map_err(safe_error)?;
        let config = self.repo.common_dir.join("config");
        let stamp = atomic::Stamp::read(&config)?;
        let values = self.read_allowed_settings()?;
        if stamp != atomic::Stamp::read(&config)? {
            return Err(invalid("读取期间本地配置发生变化，请刷新"));
        }
        Ok(values)
    }

    fn read_allowed_settings(&self) -> Result<RepositorySettings> {
        let mut rows = keys::rows(self.repo.branch.as_deref());
        self.read_config(&mut rows, Scope::Local, self.cancel)?;
        let worktree_config = self.read_config(&mut rows, Scope::Effective, self.cancel)?;
        let mut values: Vec<_> = rows.into_values().collect();
        values.sort_by_key(|v| v.key);
        Ok(RepositorySettings {
            values,
            worktree_config,
            branch: self.repo.branch.clone(),
        })
    }

    fn read_config(
        &self,
        rows: &mut BTreeMap<String, ConfigValue>,
        scope: Scope<'_>,
        cancel: &CancelToken,
    ) -> Result<bool> {
        let mut cmd = config_command(self);
        let effective = matches!(scope, Scope::Effective);
        match scope {
            Scope::Local => {
                cmd.args(["--local", "--no-includes"]);
            }
            Scope::Effective => {
                cmd.arg("--show-scope");
            }
            Scope::Pending(file) => {
                cmd.arg("--file").arg(file).arg("--no-includes");
            }
        }
        // The regex is generated only from the typed allowlist and escaped
        // branch name. The child never prints unselected settings or origins.
        cmd.args(["--null", "--get-regexp"])
            .arg(keys::expression(rows));
        let raw = match run_operation(&mut cmd, None, cancel) {
            Ok(out) => out,
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => return Ok(false),
            Err(e) => return Err(safe_error(e)),
        };
        keys::parse(rows, &raw, effective)
    }

    pub fn settings_preview(&self, edits: &[SettingEdit]) -> Result<SettingsPlan> {
        self.guarded(|| self.prepare_settings(edits))
            .map_err(safe_error)
    }

    fn prepare_settings(&self, edits: &[SettingEdit]) -> Result<SettingsPlan> {
        let source = atomic::Stamp::read(&self.repo.common_dir.join("config"))?;
        let snapshot = self.read_allowed_settings()?;
        let mut seen = BTreeSet::new();
        let mut changes = Vec::new();
        let mut summary = "更新本地 .git/config。此仓库的所有工作树共享这些设置。".to_owned();
        for edit in edits {
            let key = edit.key;
            let row = snapshot
                .get(key)
                .ok_or_else(|| invalid("当前没有可设置的本地分支"))?;
            if !seen.insert(key) || row.duplicate {
                return Err(invalid("存在重复的本地设置，请先核对"));
            }
            let value = edit
                .value
                .as_deref()
                .map(|value| key.validate(value))
                .transpose()?;
            if !row.local_hidden && row.local == value {
                continue;
            }
            let before = if row.local_hidden {
                "已隐藏"
            } else {
                row.local.as_deref().unwrap_or("继承")
            };
            let after = value.as_deref().unwrap_or("移除本仓覆盖，改为继承");
            summary.push_str(&format!("\n{}   {before} → {after}", key.label()));
            if row.overridden() {
                summary.push_str("（更高优先级配置仍可能生效）");
            }
            changes.push(SettingEdit { key, value });
        }
        if changes.is_empty() {
            return Err(invalid("没有需要保存的设置变化"));
        }
        if snapshot.worktree_config {
            summary.push_str("\n已启用 worktreeConfig。工作树单独配置可能覆盖本次修改。");
        }
        summary.push_str("\n不会写入全局或系统配置，不会重新检出或暂存文件。");
        Ok(SettingsPlan {
            snapshot,
            head: self.repo.head.clone(),
            source,
            ids: self.checkout_ids()?,
            edits: changes,
            summary,
        })
    }

    pub fn settings_execute(&self, plan: &SettingsPlan) -> Result<String> {
        self.guarded(|| {
            if self.prepare_settings(&plan.edits)? != *plan {
                return Err(invalid("本地设置、工作树或生效值已变化，请重新预览"));
            }
            let target = self.repo.common_dir.join("config");
            let mut pending = atomic::PendingFile::begin(&target, Some(&plan.source), true)?;
            // Git parses and serializes the private copy. Only an entirely
            // verified result is promoted to .git/config.
            let commit = CancelToken::new();
            for edit in &plan.edits {
                let name = edit.key.name(self.repo.branch.as_deref())?;
                let mut cmd = config_command(self);
                cmd.arg("--file")
                    .arg(pending.temporary_path())
                    .arg("--no-includes");
                if let Some(value) = &edit.value {
                    cmd.args(["--replace-all", "--", &name, value]);
                } else {
                    cmd.args(["--unset-all", "--", &name]);
                }
                run_operation(&mut cmd, None, &commit).map_err(safe_error)?;
                pending.record_replacement()?;
            }
            let mut verify = keys::rows(self.repo.branch.as_deref());
            self.read_config(
                &mut verify,
                Scope::Pending(pending.temporary_path()),
                &commit,
            )?;
            for edit in &plan.edits {
                let name = edit.key.name(self.repo.branch.as_deref())?;
                let row = verify
                    .get(&name)
                    .ok_or_else(|| invalid("缺少待保存配置项"))?;
                if row.local != edit.value || row.local_hidden || row.duplicate {
                    return Err(invalid("Git 配置回读与预览不一致，原配置未修改"));
                }
            }
            self.check_snapshot()?;
            if self.read_allowed_settings()? != plan.snapshot || self.checkout_ids()? != plan.ids {
                return Err(invalid("确认过程中本仓配置或工作树发生变化"));
            }
            pending.commit()?;
            Ok("已更新本仓配置，所有关联工作树共享，未修改全局或系统设置".into())
        })
        .map_err(safe_error)
    }
}
