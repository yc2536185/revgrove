//! Resolve Git's configured tracking target in the current checkout.
//! Neither short names nor any remote programs are needed for this walk.
use super::*;
use crate::line;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryUpstream {
    pub head: String,
    pub name: String,
    pub id: String,
}

impl Repository {
    pub(super) fn history_upstream(&self, cancel: &CancelToken) -> Result<HistoryUpstream> {
        let invalid = |s: &str| Error::new(ErrorKind::InvalidInput, s);
        let Some(branch) = &self.branch else {
            return Err(invalid("当前为分离 HEAD，无法确定上游。请先检出本地分支。"));
        };
        let Some(head) = &self.head else {
            return Err(invalid("当前分支还没有提交，无法与上游一起查看。"));
        };
        let local = format!("refs/heads/{branch}");
        let read = |name: &str, format: &str| {
            process::capture(
                self.command("for-each-ref")
                    .env("GIT_ALLOW_PROTOCOL", "")
                    .args(["--count=1", format, "--", name]),
                cancel,
                &[0],
            )
        };
        // %(upstream) yields the full local tracking ref, using configured
        // refspecs. The name is still available when that ref was pruned.
        let raw = read(
            &local,
            "--format=%(HEAD)%00%(refname)%00%(objectname)%00%(upstream)",
        )?;
        let fields = line(&raw)?.split('\0').collect::<Vec<_>>();
        let ["*", current, oid, upstream] = fields.as_slice() else {
            return Err(invalid("当前检出分支已变化，请刷新历史。"));
        };
        if *current != local || *oid != head || !is_oid(oid) {
            return Err(invalid("当前分支或 HEAD 已变化，请刷新历史。"));
        }
        if upstream.is_empty() {
            let merge = process::capture(
                self.command("config")
                    .args(["--get", &format!("branch.{branch}.merge")]),
                cancel,
                &[0, 1],
            )?;
            return Err(invalid(if merge.is_empty() {
                "当前分支未设置上游。可先设置上游，或切换到仅当前分支。"
            } else {
                "找不到已配置的上游映射。请检查远程和抓取规则，或切换到仅当前分支。"
            }));
        }
        if !upstream.starts_with("refs/") || upstream.contains(['\r', '\n']) {
            return Err(Error::invalid("upstream ref"));
        }
        let raw = read(
            upstream,
            "--format=%(refname)%00%(objectname)%00%(objecttype)",
        )?;
        let fields = line(&raw)?.split('\0').collect::<Vec<_>>();
        let [name, id, "commit"] = fields.as_slice() else {
            return Err(invalid(&format!(
                "上游 {upstream} 在本地不存在或不指向提交。请核对引用，未自动抓取。"
            )));
        };
        if name != upstream || !is_oid(id) {
            return Err(invalid(&format!(
                "上游 {upstream} 在本地不存在。请核对引用，未自动抓取。"
            )));
        }
        Ok(HistoryUpstream {
            head: head.clone(),
            name: (*name).to_owned(),
            id: (*id).to_owned(),
        })
    }
}
