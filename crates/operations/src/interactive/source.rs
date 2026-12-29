use super::{
    Identity, MAX_COMMITS, MAX_MESSAGE_BYTES, Operations, Original, Range, invalid, run_operation,
};
use revgrove_git::{ErrorKind, Result};
use std::fs;

fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| invalid("提交元数据或说明无法完整解码为 UTF-8"))
}

fn header<'a>(headers: &'a str, key: &str) -> Result<&'a str> {
    headers
        .lines()
        .find_map(|s| s.strip_prefix(key))
        .ok_or_else(|| invalid("提交对象头不完整"))
}

pub(super) fn decode_original(object: revgrove_git::GitObject) -> Result<Original> {
    let split = object
        .data
        .windows(2)
        .position(|w| w == b"\n\n")
        .ok_or_else(|| invalid("无法识别提交说明"))?;
    let raw = &object.data[..split];
    let meta = utf8(raw)?;
    if ["tree ", "author ", "committer "]
        .iter()
        .any(|key| meta.lines().filter(|line| line.starts_with(key)).count() != 1)
    {
        return Err(invalid("提交对象头缺失或重复，不能安全整理"));
    }
    let parent = header(meta, "parent ").map_err(|_| invalid("根提交不能作为批量重放的来源"))?;
    if meta.lines().filter(|s| s.starts_with("parent ")).count() != 1 {
        return Err(invalid("提交的真实父链不符合本次直线历史范围"));
    }
    let tree = header(meta, "tree ")?;
    let identity = Identity::parse(header(meta, "author ")?)?;
    let mut signed = false;
    for line in meta.lines() {
        if line.starts_with("gpgsig ") || line.starts_with("gpgsig-sha256 ") {
            signed = true;
        } else if !(["tree ", "parent ", "author ", "committer "]
            .iter()
            .any(|k| line.starts_with(k))
            || line.eq_ignore_ascii_case("encoding UTF-8")
            || (signed && line.starts_with(' ')))
        {
            return Err(invalid(format!(
                "提交 {} 含有无法保留的扩展头或编码，请缩小范围",
                &object.id[..10]
            )));
        }
    }
    let message = utf8(&object.data[split + 2..])?;
    if message.contains('\0') || message.len() > MAX_MESSAGE_BYTES {
        return Err(invalid("单条提交说明超过 64 KiB 或包含 NUL，无法安全编辑"));
    }
    Ok(Original {
        id: object.id,
        parent: parent.to_owned(),
        tree: tree.to_owned(),
        author: identity.name().to_owned(),
        email: identity.email().to_owned(),
        identity,
        message: message.to_owned(),
        empty: false,
        signed,
    })
}

impl Operations<'_> {
    pub(super) fn read_range(&self, base: &str) -> Result<Range> {
        if self.repo.bare || self.repo.branch.is_none() {
            return Err(invalid("请先检出需要整理的本地分支"));
        }
        self.check_idle()?;
        let head = self
            .repo
            .head
            .as_deref()
            .ok_or_else(|| invalid("当前工作树没有提交"))?;
        if head.len() != base.len() || base.eq_ignore_ascii_case(head) {
            return Err(invalid("请从当前分支选择早于 HEAD 的完整基点提交"));
        }
        self.require_commit(base)?;
        self.reject_replacements()?;
        let base = base.to_ascii_lowercase();
        let mut walk = self.repo.command("rev-list");
        walk.env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["--topo-order", "--reverse", "--parents"])
            .arg(format!("--max-count={}", MAX_COMMITS + 1))
            .arg(format!("{base}..{head}"))
            .arg("--");
        let data = run_operation(&mut walk, None, self.cancel)?;
        let rows = utf8(&data)?;
        if rows.lines().count() > MAX_COMMITS {
            return Err(invalid("单次最多整理 128 条提交，请选择更近的基点"));
        }
        let mut ids = vec![base.as_str()];
        for row in rows.lines() {
            let mut fields = row.split_ascii_whitespace();
            let Some(id) = fields.next() else {
                return Err(invalid("缺少提交 ID"));
            };
            if fields.next() != ids.last().copied() || fields.next().is_some() {
                return Err(invalid(
                    "仅支持从基点到 HEAD 的连续直线历史，请避开合并提交",
                ));
            }
            ids.push(id);
        }
        if ids.len() == 1 || ids.last().copied() != Some(head) {
            return Err(invalid("基点必须是当前 HEAD 的祖先且至少有一条后续提交"));
        }
        let objects = self.repo.objects(&ids, self.cancel)?;
        let mut originals = Vec::with_capacity(ids.len() - 1);
        let mut base_tree = String::new();
        let mut previous_tree = String::new();
        for (index, object) in objects.into_iter().enumerate() {
            let object = object
                .filter(|obj| obj.kind == "commit" && obj.id == ids[index])
                .ok_or_else(|| invalid("本地缺少提交对象或对象类型不匹配"))?;
            if index == 0 {
                let raw = object.data.as_slice();
                base_tree = header(
                    utf8(raw.split(|b| *b == b'\n').next().unwrap_or_default())?,
                    "tree ",
                )?
                .to_owned();
                previous_tree = base_tree.clone();
                continue;
            }
            let mut row = decode_original(object)?;
            if row.parent != ids[index - 1] {
                return Err(invalid("提交的真实父链不符合本次直线历史范围"));
            }
            row.empty = previous_tree == row.tree;
            previous_tree = row.tree.clone();
            originals.push(row);
        }
        self.check_snapshot()?;
        Ok(Range {
            repo: self.repo.clone(),
            identities: self.checkout_ids()?,
            base,
            base_tree,
            originals,
        })
    }

    fn reject_replacements(&self) -> Result<()> {
        let mut refs = self.repo.command("for-each-ref");
        refs.args(["--count=1", "--format=%(refname)", "refs/replace"]);
        if !run_operation(&mut refs, None, self.cancel)?.is_empty()
            || self.repo.common_dir.join("info/grafts").try_exists()?
        {
            return Err(invalid("仓库使用了替换对象或嫁接历史，不能核实原始父链"));
        }
        Ok(())
    }

    /// Object-level replay cannot reproduce an arbitrary hook or signer.
    /// Decline such repositories instead of silently bypassing their policy.
    pub(super) fn rewrite_policy(&self) -> Result<Identity> {
        self.check_idle()?;
        self.reject_replacements()?;
        for key in ["commit.gpgsign", "rebase.gpgsign"] {
            let mut command = self.repo.command("config");
            command.args(["--type=bool", "--default=false", "--get", key]);
            if run_operation(&mut command, None, self.cancel)?.trim_ascii_end() != b"false" {
                return Err(invalid(
                    "仓库要求签名，当前隔离整理无法按此策略签名，已拒绝改写",
                ));
            }
        }
        let mut configured = self.repo.command("config");
        configured.args(["--name-only", "--get-regexp", r"^hook\."]);
        match run_operation(&mut configured, None, self.cancel) {
            Err(err) if err.kind == ErrorKind::Git && err.code == Some(1) => {}
            Err(err) => return Err(err),
            Ok(_) => return Err(invalid("仓库有配置式钩子，不能在隔离预览中保证其策略")),
        }
        let mut hooks = self.repo.command("rev-parse");
        hooks.args(["--path-format=absolute", "--git-path", "hooks"]);
        let output = run_operation(&mut hooks, None, self.cancel)?;
        let folder = std::path::Path::new(utf8(output.trim_ascii_end())?);
        for name in [
            "pre-rebase",
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "post-rewrite",
            "post-checkout",
            "post-index-change",
            "reference-transaction",
            "post-merge",
        ] {
            match fs::symlink_metadata(folder.join(name)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(_) => {
                    return Err(invalid(format!(
                        "检测到 {name} 钩子，请使用原生 Git 确保钩子策略"
                    )));
                }
            }
        }
        // A status check may otherwise invoke a configured external cleaner.
        let mut ls = self.repo.command("ls-files");
        ls.args(["--cached", "-z"]);
        let paths = run_operation(&mut ls, None, self.cancel)?;
        if !paths.is_empty() {
            let mut attrs = self.repo.command("check-attr");
            attrs.args(["--stdin", "-z", "filter", "merge"]);
            let data = run_operation(&mut attrs, Some(&paths), self.cancel)?;
            let fields = data.split(|c| *c == 0).collect::<Vec<_>>();
            if fields.len() != paths.iter().filter(|&&b| b == 0).count() * 6 + 1
                || fields.as_chunks::<3>().0.iter().any(|row| match row[1] {
                    b"filter" => !matches!(row[2], b"unset" | b"unspecified"),
                    b"merge" => !matches!(
                        row[2],
                        b"unset" | b"unspecified" | b"set" | b"text" | b"binary" | b"union"
                    ),
                    _ => true,
                })
            {
                return Err(invalid(
                    "跟踪文件启用了外部过滤器或合并驱动，不能安全执行隔离整理",
                ));
            }
        }
        let mut who = self.repo.command("var");
        who.arg("GIT_COMMITTER_IDENT");
        let identity = run_operation(&mut who, None, self.cancel)?;
        Identity::parse(utf8(identity.trim_ascii_end())?)
    }
}
