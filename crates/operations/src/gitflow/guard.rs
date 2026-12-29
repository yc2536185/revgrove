use super::*;
use revgrove_git::ErrorKind;
use std::fs;

#[derive(PartialEq, Eq)]
pub(crate) struct CheckoutGuard {
    pub trees: Vec<Worktree>,
    pub(crate) linked: Vec<(std::path::PathBuf, FileIdentity)>,
    index: Stamp,
    staged: Vec<u8>,
}

impl Operations<'_> {
    fn check_flow_helpers(&self, merging: bool) -> Result<()> {
        let mut refs = self.repo.command("for-each-ref");
        refs.args(["--count=1", "--format=%(refname)", "refs/replace"]);
        if !run_operation(&mut refs, None, self.cancel)?.is_empty()
            || self.repo.common_dir.join("info/grafts").try_exists()?
        {
            return Err(invalid("替换对象或嫁接历史无法用于安全的祖先检查"));
        }
        let mut cmd = self.repo.command("config");
        match run_operation(
            cmd.args(["--name-only", "--get-regexp", r"^hook\."]),
            None,
            self.cancel,
        ) {
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(invalid("仓库配置了额外钩子，请在原有工具中执行此流程")),
        }
        let mut hooks = self.repo.command("rev-parse");
        let data = run_operation(
            hooks.args(["--path-format=absolute", "--git-path", "hooks"]),
            None,
            self.cancel,
        )?;
        let directory = std::path::Path::new(
            std::str::from_utf8(data.trim_ascii_end())
                .map_err(|_| invalid("无法核实仓库钩子目录"))?,
        );
        for hook in [
            "post-checkout",
            "post-index-change",
            "reference-transaction",
            "post-merge",
        ] {
            if hook == "post-merge" && !merging {
                continue;
            }
            match fs::symlink_metadata(directory.join(hook)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(_) => {
                    return Err(invalid(format!(
                        "检测到 {hook} 钩子，请在原有工具中执行此流程"
                    )));
                }
            }
        }
        // Refuse external clean filters before even reading worktree status.
        let mut ls = self.repo.command("ls-files");
        let paths = run_operation(ls.args(["--cached", "-z"]), None, self.cancel)?;
        if !paths.is_empty() {
            let mut attrs = self.repo.command("check-attr");
            let data = run_operation(
                attrs.args(["--stdin", "-z", "filter"]),
                Some(&paths),
                self.cancel,
            )?;
            let fields = data.split(|b| *b == 0).collect::<Vec<_>>();
            if fields.len() != 3 * paths.iter().filter(|b| **b == 0).count() + 1
                || fields
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .any(|row| !matches!(row[2], b"unset" | b"unspecified"))
            {
                return Err(invalid("仓库文件使用外部过滤器，已停止分支操作"));
            }
        }
        Ok(())
    }

    pub(super) fn flow_guard(&self) -> Result<CheckoutGuard> {
        self.branch_move_guard(false)
    }
    pub(crate) fn branch_move_guard(&self, merging: bool) -> Result<CheckoutGuard> {
        self.check_idle()?;
        let branch = self
            .repo
            .branch
            .as_deref()
            .ok_or_else(|| invalid("请先检出本地分支"))?;
        self.checked_short_name(branch)?;
        let mut name = self.repo.command("symbolic-ref");
        if run_operation(
            name.args(["--quiet", "--no-recurse", "HEAD"]),
            None,
            self.cancel,
        )?
        .trim_ascii_end()
            != format!("refs/heads/{branch}").as_bytes()
        {
            return Err(invalid("HEAD 未直接指向当前分支"));
        }
        let index = Stamp::index(&self.repo.git_dir.join("index"))?;
        let flags = self.index_flags()?;
        if let Some(reason) = flags.blocked {
            return Err(invalid(reason));
        }
        if !flags.entries.is_empty() {
            return Err(invalid("索引含隐藏标记，请先在索引标记页核对并还原检查"));
        }
        self.check_flow_helpers(merging)?;
        let mut status = self.repo.command("status");
        if !run_operation(
            status.args([
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "-z",
            ]),
            None,
            self.cancel,
        )?
        .is_empty()
        {
            return Err(invalid(
                "此操作需要干净的工作区和暂存区，请先提交、储藏或备份文件",
            ));
        }
        let mut staged = self.repo.command("ls-files");
        let staged = run_operation(staged.args(["-v", "--stage", "-z"]), None, self.cancel)?;
        let trees = self.repo.worktrees(self.cancel)?;
        if !trees.iter().any(|t| {
            t.path == self.repo.root && t.branch == self.repo.branch && t.head == self.repo.head
        }) || trees
            .iter()
            .any(|t| t.path != self.repo.root && t.branch == self.repo.branch)
        {
            return Err(invalid("当前分支的工作树登记不唯一或与仓库不一致"));
        }
        // A linked checkout may temporarily have a detached HEAD during a
        // rebase. Inspect its actual admin directory as well as worktree list.
        Self::check_idle_dir(&self.repo.common_dir)?;
        let store = self.repo.common_dir.join("worktrees");
        let mut linked = Vec::new();
        if store.try_exists()? {
            FileIdentity::read(&store)?;
            for entry in fs::read_dir(store)? {
                let path = entry?.path();
                let id = FileIdentity::read(&path)?;
                if !path.is_dir() {
                    return Err(invalid("工作树登记目录异常，请先核对"));
                }
                Self::check_idle_dir(&path)?;
                linked.push((path, id));
            }
            linked.sort_by(|a, b| a.0.cmp(&b.0));
        }
        Ok(CheckoutGuard {
            index,
            staged,
            trees,
            linked,
        })
    }

    pub(super) fn flow_fast_forward(&self, base: &str, head: &str, name: &str) -> Result<()> {
        let mut cmd = self.repo.command("merge-base");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1");
        match run_operation(cmd.args(["--is-ancestor", base, head]), None, self.cancel) {
            Ok(_) => Ok(()),
            Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => Err(invalid(format!(
                "分支 {name} 无法快进到当前提交。请先在分支管理器单独审阅合并或变基。"
            ))),
            Err(e) => Err(e),
        }
    }
}
