use super::{Edit, Identity, MAX_MESSAGE_BYTES, Output, Range, Step, Trial, invalid};
use revgrove_git::{CancelToken, Result};
use std::collections::{HashMap, HashSet};

pub(super) fn simulate(
    trial: &Trial,
    range: &Range,
    steps: &[Step],
    committer: &Identity,
    cancel: &CancelToken,
) -> Result<Vec<Output>> {
    let mut ordered = HashSet::new();
    let by_id = range
        .commits()
        .iter()
        .map(|row| (row.id.as_str(), row))
        .collect::<HashMap<_, _>>();
    if steps.len() != by_id.len()
        || steps
            .iter()
            .any(|row| !by_id.contains_key(row.id.as_str()) || !ordered.insert(row.id.as_str()))
    {
        return Err(invalid(
            "每个原始提交必须恰好出现一次。需要移除时请明确选择删除。",
        ));
    }
    if let Some(signed) = range.commits().iter().find(|c| c.signed) {
        return Err(invalid(format!(
            "提交 {} 已签名。此模式不会静默移除原签名，请将基点移至该提交或之后。",
            &signed.id[..10]
        )));
    }
    let mut outputs = Vec::<Output>::new();
    let mut current = range.base.clone();
    let mut current_tree = range.base_tree.clone();
    for (i, step) in steps.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(revgrove_git::Error {
                kind: revgrove_git::ErrorKind::Cancelled,
                message: "预演已取消".into(),
                code: None,
            });
        }
        let row = by_id[step.id.as_str()];
        let reject =
            |message: &str| invalid(format!("第 {} 步 · {} · {message}", i + 1, &step.id[..10]));
        match &step.edit {
            Edit::Drop => continue,
            Edit::Fixup | Edit::Squash if outputs.is_empty() => {
                return Err(reject("合并或 Fixup 前必须已有一条保留的提交"));
            }
            Edit::Reword(message)
                if message.trim().is_empty()
                    || message.contains('\0')
                    || message.len() > MAX_MESSAGE_BYTES =>
            {
                return Err(reject("新说明不能为空、包含 NUL 或超过 64 KiB"));
            }
            Edit::Reword(message)
                if message.trim_end_matches('\n') == row.message.trim_end_matches('\n') =>
            {
                return Err(reject("新说明与原说明相同。请编辑说明或选择保留。"));
            }
            _ => {}
        }
        let tree = if row.empty {
            // Empty commits remain real commits unless the user explicitly
            // chose Drop, Squash or Fixup.
            current_tree.clone()
        } else if row.parent == current {
            row.tree.clone()
        } else {
            trial
                .replay_tree(&row.parent, &current, &row.id, cancel)
                .map_err(|mut err| {
                    err.message = format!("第 {} 步 · {} · {}", i + 1, &row.id[..10], err.message);
                    err
                })?
        };
        if !row.empty && tree == current_tree {
            return Err(reject(
                "重放后不再产生修改。请调整顺序，或明确删除已重复的提交。",
            ));
        }
        let mut output = match &step.edit {
            Edit::Pick | Edit::Reword(_) => {
                let message = if let Edit::Reword(text) = &step.edit {
                    if text.ends_with('\n') {
                        text.clone()
                    } else {
                        format!("{text}\n")
                    }
                } else {
                    row.message.clone()
                };
                Output {
                    id: String::new(),
                    parent: current.clone(),
                    parent_tree: current_tree.clone(),
                    originals: vec![],
                    author: row.author.clone(),
                    identity: row.identity.clone(),
                    message,
                    empty: row.empty,
                }
            }
            Edit::Fixup | Edit::Squash => {
                let mut previous = outputs.pop().ok_or_else(|| reject("找不到要合入的提交"))?;
                if step.edit == Edit::Squash {
                    previous.message = format!(
                        "{}\n\n{}",
                        previous.message.trim_end_matches(['\n', '\r']),
                        row.message
                    );
                }
                previous
            }
            Edit::Drop => unreachable!(),
        };
        output.originals.push(row.id.clone());
        if output.message.len() > MAX_MESSAGE_BYTES {
            return Err(reject("合并后的说明超过 64 KiB，请缩短说明后重试"));
        }
        output.empty = output.parent_tree == tree;
        output.id = if row.parent == current && step.edit == Edit::Pick {
            row.id.clone()
        } else {
            trial.commit(
                &tree,
                &output.parent,
                &output.identity,
                committer,
                &output.message,
                cancel,
            )?
        };
        current = output.id.clone();
        current_tree = tree;
        outputs.push(output);
    }
    Ok(outputs)
}
