use super::*;
use crate::protected_path::validate_relative;
use revgrove_git::{ErrorKind, run_operation};
use std::{collections::BTreeSet, process::Command};

fn local(ops: &Operations<'_>, verb: &str) -> Command {
    let mut cmd = ops.repo.command(verb);
    cmd.env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    cmd
}

pub(super) fn pin(held: &mut Vec<File>, path: &Path) -> Result<FileIdentity> {
    held.extend(
        FileIdentity::pin_local_directories(path)
            .map_err(|_| invalid("只能操作本机普通目录，不能经过目录联接、链接或离线占位符"))?,
    );
    Ok(FileIdentity::read(path)?)
}

pub(super) fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn storage(
    ops: &Operations<'_>,
    root: &Path,
    held: &mut Vec<File>,
) -> Result<(FileIdentity, Option<FileIdentity>)> {
    let parent = root
        .parent()
        .filter(|_| root.is_absolute() && root.file_name().is_some())
        .ok_or_else(|| invalid("恢复目录必须位于本机独立目录内"))?;
    let base = pin(held, parent)?;
    if !base.same_volume(&FileIdentity::read(&ops.repo.root)?) {
        return Err(invalid("恢复目录和工作树不在同一磁盘卷，不能安全移出文件"));
    }
    archive::storage_directory(ops, parent, false)?;
    let actual = if present(root)? {
        let folder = pin(held, root)?;
        archive::storage_directory(ops, root, false)?;
        Some(folder)
    } else {
        None
    };
    for dir in root.ancestors() {
        if dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
            || present(&dir.join(".git"))?
            || (present(&dir.join("HEAD"))?
                && present(&dir.join("objects"))?
                && present(&dir.join("refs"))?)
        {
            return Err(invalid("恢复目录不能位于 Git 仓库或工作树内"));
        }
    }
    Ok((base, actual))
}

pub(super) fn file_name(path: &Path) -> Result<String> {
    validate_relative(path)?;
    let raw = path.to_str().ok_or_else(changed)?.replace('\\', "/");
    if raw.chars().any(char::is_control)
        || raw.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || [".gitignore", ".gitattributes", ".gitmodules"]
                    .iter()
                    .any(|v| part.eq_ignore_ascii_case(v))
        })
    {
        return Err(invalid("请选择普通文件，不支持修改仓库规则文件或特殊路径"));
    }
    Ok(raw)
}

pub(super) fn check_paths(paths: &[PathBuf]) -> Result<Vec<String>> {
    if paths.is_empty() || paths.len() > LIMIT {
        return Err(invalid(format!("请选择 1 到 {LIMIT} 个未跟踪的普通文件")));
    }
    let names = paths
        .iter()
        .map(|p| file_name(p))
        .collect::<Result<Vec<_>>>()?;
    let mut keys = BTreeSet::new();
    if names.iter().any(|name| !keys.insert(name.to_lowercase())) {
        return Err(invalid("所选文件存在重复或大小写冲突"));
    }
    if names
        .iter()
        .map(|n| n.encode_utf16().count() + 3)
        .sum::<usize>()
        > 24000
    {
        return Err(invalid("所选路径总长度过大，请分批处理"));
    }
    Ok(names)
}

pub(super) fn source_path(
    ops: &Operations<'_>,
    relative: &Path,
    held: &mut Vec<File>,
) -> Result<CheckedPath> {
    let target = ops.repo.root.join(relative);
    let parent = target.parent().ok_or_else(changed)?;
    let id = pin(held, parent)?;
    let checked = CheckedPath::capture(ops.repo, relative)?;
    if checked.readonly || checked.parent != parent || checked.parent_id != id {
        return Err(invalid("文件为只读，或原上级目录已变化"));
    }
    for dir in parent.ancestors().take_while(|p| *p != ops.repo.root) {
        if present(&dir.join(".git"))?
            || (present(&dir.join("HEAD"))?
                && present(&dir.join("objects"))?
                && present(&dir.join("refs"))?)
        {
            return Err(invalid("不操作子模块或嵌套仓库中的文件"));
        }
    }
    Ok(checked)
}

/// Only inspect the literal names. Never ask Git to traverse an untracked
/// directory or to clean ignored paths, and never check out a file.
pub(super) fn status(ops: &Operations<'_>, paths: &[PathBuf], restore: bool) -> Result<()> {
    ops.check_idle()?;
    let names = check_paths(paths)?;
    if let Some(reason) = ops.index_flags()?.blocked {
        return Err(invalid(reason));
    }
    if !run_operation(
        local(ops, "rev-parse").arg("--show-superproject-working-tree"),
        None,
        ops.cancel,
    )?
    .is_empty()
    {
        return Err(invalid("不在子模块中移出或恢复未跟踪文件"));
    }
    let mut index = local(ops, "ls-files");
    if !run_operation(
        index.args(["--cached", "--stage", "-z", "--"]).args(&names),
        None,
        ops.cancel,
    )?
    .is_empty()
    {
        return Err(invalid("选中的路径已经进入索引，请先刷新"));
    }
    // A staged deletion can present a second untracked file with the
    // original name. Do not touch it, even if Git shows a ?? row too.
    let mut tree = local(ops, "ls-tree");
    if !run_operation(
        tree.args(["--full-tree", "-z", "HEAD", "--"]).args(&names),
        None,
        ops.cancel,
    )?
    .is_empty()
    {
        return Err(invalid("当前提交中已存在所选路径，不能作为未跟踪文件处理"));
    }
    // check-ignore rejects Git's global literal pathspec mode. It reads
    // individual NUL-delimited file names from stdin, never command options.
    let mut ignored = local(ops, "--no-literal-pathspecs");
    ignored
        .env_remove("GIT_LITERAL_PATHSPECS")
        .arg("check-ignore");
    let input = names
        .iter()
        .flat_map(|n| n.bytes().chain([0]))
        .collect::<Vec<_>>();
    match run_operation(
        ignored.args(["--no-index", "-z", "--stdin"]),
        Some(&input),
        ops.cancel,
    ) {
        Err(e) if e.kind == ErrorKind::Git && e.code == Some(1) => {}
        Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
        _ => return Err(invalid("选中的文件被忽略或忽略规则无法核实")),
    }
    let mut cmd = local(ops, "status");
    cmd.args([
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--ignore-submodules=all",
        "--untracked-files=all",
        "--",
    ])
    .args(&names);
    let data = run_operation(&mut cmd, None, ops.cancel)?;
    let actual = data
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>();
    let expected = if restore {
        vec![]
    } else {
        names.iter().map(|n| format!("?? {n}")).collect::<Vec<_>>()
    };
    if actual != expected.iter().map(|s| s.as_bytes()).collect() {
        return Err(invalid(
            "所选项目不再是独立的未跟踪文件，或恢复路径已有内容",
        ));
    }
    Ok(())
}
