//! Only classic repository-local settings. A Next profile or included
//! overrides must not be silently reinterpreted as the classic workflow.
use super::*;
use crate::repository_settings::{atomic::PendingFile, config_command};
use revgrove_git::ErrorKind;
use std::path::Path;

const KEYS: [&str; 6] = [
    "gitflow.branch.master",
    "gitflow.branch.develop",
    "gitflow.prefix.feature",
    "gitflow.prefix.release",
    "gitflow.prefix.hotfix",
    "gitflow.prefix.versiontag",
];
const QUERY: &str = r"^gitflow\.(initialized|branch\.(master|develop|.+\.(type|parent|prefix))|prefix\.(feature|release|hotfix|versiontag))$";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowConfig {
    pub production: String,
    pub develop: String,
    pub feature: String,
    pub release: String,
    pub hotfix: String,
    pub version_tag: String,
}
impl Default for FlowConfig {
    fn default() -> Self {
        Self {
            production: "main".into(),
            develop: "develop".into(),
            feature: "feature/".into(),
            release: "release/".into(),
            hotfix: "hotfix/".into(),
            version_tag: String::new(),
        }
    }
}
impl FlowConfig {
    pub fn values(&self) -> [&str; 6] {
        [
            &self.production,
            &self.develop,
            &self.feature,
            &self.release,
            &self.hotfix,
            &self.version_tag,
        ]
    }
    pub fn prefix(&self, kind: FlowKind) -> &str {
        match kind {
            FlowKind::Feature => &self.feature,
            FlowKind::Release => &self.release,
            FlowKind::Hotfix => &self.hotfix,
        }
    }
    pub fn base(&self, kind: FlowKind) -> &str {
        if kind == FlowKind::Hotfix {
            &self.production
        } else {
            &self.develop
        }
    }
    pub fn identify<'a>(&self, branch: &'a str) -> Option<(FlowKind, &'a str)> {
        FlowKind::ALL.into_iter().find_map(|kind| {
            branch
                .strip_prefix(self.prefix(kind))
                .filter(|s| !s.is_empty())
                .map(|s| (kind, s))
        })
    }
    pub(super) fn validate(&self, ops: &Operations<'_>) -> Result<()> {
        if self
            .values()
            .iter()
            .any(|v| v.len() > 512 || v.chars().any(char::is_control))
        {
            return Err(invalid(
                "分支名和前缀只支持单行文本，每项最多 512 个 UTF-8 字节",
            ));
        }
        ops.checked_short_name(&self.production)?;
        ops.checked_short_name(&self.develop)?;
        let prod = self.production.to_lowercase();
        let dev = self.develop.to_lowercase();
        if prod == dev
            || prod.starts_with(&format!("{dev}/"))
            || dev.starts_with(&format!("{prod}/"))
        {
            return Err(invalid("生产分支与开发分支不能重名或互为父目录"));
        }
        let mut prefixes: Vec<String> = vec![];
        for kind in FlowKind::ALL {
            let prefix = self.prefix(kind);
            let valid = |s: &str| {
                s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
            };
            if !prefix.ends_with('/') || !valid(prefix) {
                return Err(invalid(
                    "分支前缀只允许文字、数字、连字符、下划线、点和斜杠，并须以 / 结尾",
                ));
            }
            let mut cmd = ops.repo.command("check-ref-format");
            run_operation(
                cmd.args(["--branch", &format!("{prefix}sample")]),
                None,
                ops.cancel,
            )?;
            let p = prefix.to_lowercase();
            if prefixes
                .iter()
                .any(|other| other.starts_with(&p) || p.starts_with(other))
                || [&prod, &dev]
                    .iter()
                    .any(|base| base.starts_with(&p) || p.starts_with(&format!("{base}/")))
            {
                return Err(invalid("工作分支前缀不能彼此重叠或与基线分支发生路径冲突"));
            }
            prefixes.push(p);
        }
        if !self
            .version_tag
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
            || self.version_tag.starts_with(['-', '/'])
        {
            return Err(invalid("版本标签前缀无效"));
        }
        let mut cmd = ops.repo.command("check-ref-format");
        run_operation(
            cmd.arg(format!("refs/tags/{}1.0.0", self.version_tag)),
            None,
            ops.cancel,
        )?;
        Ok(())
    }
}

enum Origin<'a> {
    Local,
    Effective,
    Candidate(&'a Path),
}

impl Operations<'_> {
    fn flow_values(&self, origin: Origin<'_>) -> Result<BTreeMap<String, String>> {
        let mut cmd = config_command(self);
        match origin {
            Origin::Local => {
                cmd.args(["--local", "--no-includes"]);
            }
            Origin::Effective => {}
            Origin::Candidate(path) => {
                cmd.arg("--file").arg(path).arg("--no-includes");
            }
        }
        let data = match run_operation(
            cmd.args(["--null", "--get-regexp", QUERY]),
            None,
            self.cancel,
        ) {
            Ok(v) => v,
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => return Ok(BTreeMap::new()),
            Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
            Err(_) => return Err(invalid("无法读取 Git Flow 本地配置")),
        };
        let mut map = BTreeMap::new();
        for raw in data.split(|b| *b == 0).filter(|row| !row.is_empty()) {
            let row = std::str::from_utf8(raw).map_err(|_| invalid("Git Flow 配置编码不支持"))?;
            let (key, value) = row
                .split_once('\n')
                .ok_or_else(|| invalid("Git Flow 配置缺少值"))?;
            if !KEYS.contains(&key) {
                return Err(invalid(
                    "检测到 Git Flow Next 或扩展配置，请用原有工具管理。",
                ));
            }
            if map.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err(invalid("Git Flow 配置项重复，请先检查本仓和继承的设置"));
            }
        }
        Ok(map)
    }

    pub fn gitflow_state(&self) -> Result<FlowState> {
        self.check_snapshot()?;
        if self.repo.bare || self.repo.head.is_none() || self.repo.branch.is_none() {
            return Err(invalid("请先打开已有提交并检出本地分支的工作树"));
        }
        let file = self.repo.common_dir.join("config");
        let stamp = Stamp::read(&file)?;
        let mut local = self.flow_values(Origin::Local)?;
        if self.flow_values(Origin::Effective)? != local {
            return Err(invalid(
                "Git Flow 设置来自其他作用域或包含文件，已停用写入。请先检查配置。",
            ));
        }
        let initialized = KEYS[..5].iter().all(|k| local.contains_key(*k));
        let mut config = FlowConfig::default();
        if !local.contains_key(KEYS[0]) {
            let refs = self.repo.refs(self.cancel)?;
            config.production = ["master", "main"]
                .into_iter()
                .find(|s| {
                    refs.iter()
                        .any(|r| r.kind == revgrove_git::RefKind::Local && r.name == *s)
                })
                .map(str::to_owned)
                .unwrap_or_else(|| self.repo.branch.clone().unwrap_or_default());
        }
        let fields = [
            &mut config.production,
            &mut config.develop,
            &mut config.feature,
            &mut config.release,
            &mut config.hotfix,
            &mut config.version_tag,
        ];
        for (key, field) in KEYS.into_iter().zip(fields) {
            if let Some(value) = local.remove(key) {
                if value.len() > 512 || value.chars().any(char::is_control) {
                    return Err(invalid("Git Flow 存在不支持的配置值"));
                }
                *field = value;
            }
        }
        if Stamp::read(&file)? != stamp {
            return Err(invalid("读取期间 Git Flow 设置变化，请刷新"));
        }
        Ok(FlowState {
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            stamp,
            config,
            initialized,
        })
    }

    pub(super) fn pending_flow_settings(
        &self,
        state: &FlowState,
        config: &FlowConfig,
    ) -> Result<PendingFile> {
        let target = self.repo.common_dir.join("config");
        let mut pending = PendingFile::begin(&target, Some(&state.stamp), true)?;
        let cancel = CancelToken::new();
        let mut expected = BTreeMap::new();
        for (key, value) in KEYS.into_iter().zip(config.values()) {
            let mut cmd = config_command(self);
            cmd.arg("--file").arg(pending.temporary_path()).args([
                "--no-includes",
                "--replace-all",
                "--",
                key,
                value,
            ]);
            run_operation(&mut cmd, None, &cancel)
                .map_err(|_| invalid("无法更新待提交的 Git Flow 配置，原配置未变"))?;
            pending.record_replacement()?;
            expected.insert(key.to_owned(), value.to_owned());
        }
        if self.flow_values(Origin::Candidate(pending.temporary_path()))? != expected {
            return Err(invalid("Git Flow 配置回读不一致，原配置未变"));
        }
        Ok(pending)
    }
}
