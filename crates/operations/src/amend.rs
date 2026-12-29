use super::{IndexSnapshot, Operations, invalid};
use revgrove_git::{FileIdentity, Repository, Result, run_operation};
use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub struct AmendPlan {
    owner: Repository,
    ids: [FileIdentity; 3],
    index: IndexSnapshot,
    head: String,
    original: String,
    published: Vec<u8>,
    summary: String,
}

impl fmt::Debug for AmendPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AmendPlan")
            .field("head", &self.head)
            .finish_non_exhaustive()
    }
}

impl AmendPlan {
    pub fn head(&self) -> &str {
        &self.head
    }
    /// Original subject and body, including the final newline when present.
    pub fn original_message(&self) -> &str {
        &self.original
    }
    pub fn summary(&self) -> &str {
        &self.summary
    }
}

impl Operations<'_> {
    pub fn amend_preview(&self) -> Result<AmendPlan> {
        self.guarded(|| self.prepare_amend())
    }

    /// The editor should present the proposed message together with the
    /// preview's rewrite warning. Staging is entirely separate from amend.
    pub fn amend_execute(&self, shown: &AmendPlan, message: &str) -> Result<String> {
        if message.trim().is_empty() || message.contains('\0') {
            return Err(invalid("请输入有效的提交说明"));
        }
        self.guarded(|| {
            if *self.repo != shown.owner || &self.prepare_amend()? != shown {
                return Err(invalid("提交、暂存内容或远程跟踪引用已变化，请重新核对"));
            }
            self.check_idle()?;
            let mut cmd = self.repo.command("commit");
            // Native commit retains the author and parent set and honors
            // configured signing and hooks. No implicit add, reset or push.
            cmd.args(["--amend", "--file=-", "--cleanup=verbatim"]);
            self.write(
                &mut cmd,
                Some(message.as_bytes()),
                "已在本地改写最后一次提交，未推送",
            )
        })
    }

    fn prepare_amend(&self) -> Result<AmendPlan> {
        self.check_idle()?;
        if self.repo.bare {
            return Err(invalid("裸仓库不能改写工作树提交"));
        }
        let head = self
            .repo
            .head
            .as_ref()
            .ok_or_else(|| invalid("尚无可修改的提交"))?;
        let mut unmerged = self.repo.command("ls-files");
        if !run_operation(unmerged.args(["--unmerged", "-z"]), None, self.cancel)?.is_empty() {
            return Err(invalid("请先处理索引中的冲突"));
        }
        let mut config = self.repo.command("config");
        let encoding = run_operation(
            config.args(["--default=UTF-8", "--get", "i18n.commitEncoding"]),
            None,
            self.cancel,
        )?;
        if !encoding.trim_ascii().eq_ignore_ascii_case(b"utf-8")
            && !encoding.trim_ascii().eq_ignore_ascii_case(b"utf8")
        {
            return Err(invalid("当前提交编码不是 UTF-8，不能安全写回编辑后的说明"));
        }
        let mut cmd = self.repo.command("show");
        cmd.args([
            "--no-show-signature",
            "--no-patch",
            "--no-notes",
            "--encoding=UTF-8",
            "--format=%B",
            "-z",
            head,
            "--",
        ]);
        let raw = run_operation(&mut cmd, None, self.cancel)?;
        let original = raw
            .strip_suffix(b"\0")
            .and_then(|body| std::str::from_utf8(body).ok())
            .filter(|text| !text.contains('\0'))
            .ok_or_else(|| invalid("无法完整读取原提交说明"))?
            .to_owned();

        // Only cached references are inspected. Never contact a remote just
        // to infer publication, and never claim that a missing ref proves it.
        let mut refs = self.repo.command("for-each-ref");
        refs.arg(format!("--contains={head}")).args([
            "--sort=refname",
            "--format=%(refname)%00%(objectname)",
            "--",
            "refs/remotes",
            "refs/tags",
        ]);
        let published = run_operation(&mut refs, None, self.cancel)?;
        let known = published.iter().filter(|&&b| b == b'\n').count();
        let branch = self.repo.branch.as_deref().unwrap_or("分离 HEAD");
        let mut summary = format!(
            "确认改写最后一次提交？\n{branch} · {head}\n使用当前暂存区和确认后的说明。提交 ID 可能改变，原签名不会保留。\n此操作仅在本地执行，不会自动推送。"
        );
        if known != 0 {
            summary.push_str(&format!(
                "\n已有 {known} 个远程跟踪引用或标签包含旧提交，改写可能造成历史分叉。"
            ));
        }
        Ok(AmendPlan {
            owner: self.repo.clone(),
            ids: self.checkout_ids()?,
            index: self.index_snapshot()?,
            head: head.clone(),
            original,
            published,
            summary,
        })
    }
}
