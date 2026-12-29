use super::{Journal, MAX_COMMITS, Verdict, invalid};
use crate::{CancelToken, Error, ErrorKind, Result, private_repo::Sandbox, process};
use std::{collections::BTreeSet, fs};

impl Sandbox {
    pub(super) fn range(&self, journal: &Journal, cancel: &CancelToken) -> Result<Vec<u8>> {
        let good = &journal.good;
        let bad = &journal.bad;
        let mut cmd = self.local()?;
        cmd.args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
        let objects = crate::run_operation(
            &mut cmd,
            Some(format!("{good}\n{bad}\n").as_bytes()),
            cancel,
        )?;
        if objects != format!("{good} commit\n{bad} commit\n").as_bytes() {
            return Err(invalid(
                "两个端点必须是本地完整提交 ID，无法使用缺失对象、标签对象或文件对象",
            ));
        }
        let check = self.run(&["merge-base", "--is-ancestor", good, bad], cancel);
        if let Err(e) = check {
            return Err(if e.kind == ErrorKind::Git && e.code == Some(1) {
                invalid("正常提交必须是异常提交的祖先，请核对二分范围")
            } else {
                e
            });
        }
        self.run(
            &[
                "rev-list",
                "--parents",
                "--topo-order",
                &format!("--max-count={}", MAX_COMMITS + 1),
                bad,
                &format!("^{good}"),
                "--",
            ],
            cancel,
        )
    }

    pub(super) fn replay(
        &self,
        journal: &Journal,
        bad: &str,
        testing: bool,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        let mut refs = BTreeSet::from([
            format!("refs/bisect/bad {bad}"),
            format!("refs/bisect/good-{} {}", journal.good, journal.good),
        ]);
        if journal.decisions.is_empty() {
            self.run(
                &[
                    "bisect",
                    "start",
                    "--no-checkout",
                    &journal.bad,
                    &journal.good,
                    "--",
                ],
                cancel,
            )?;
        } else {
            // git bisect replay reads the quoted argv format used by git bisect
            // log. Generate this exclusively from the typed, validated journal.
            let mut text = format!(
                "git bisect start '--no-checkout' '{}' '{}' '--'\n",
                journal.bad, journal.good
            );
            for decision in &journal.decisions {
                let id = &decision.commit;
                let verb = decision.verdict.name();
                text.push_str(&format!("git bisect {verb} {id}\n"));
                if decision.verdict != Verdict::Bad {
                    refs.insert(format!("refs/bisect/{verb}-{id} {id}"));
                }
            }
            let path = self.path.join("replay.txt");
            fs::write(&path, text)?;
            let mut cmd = self.local()?;
            cmd.args(["bisect", "replay"]).arg(&path);
            // Git returns 2 for the final ambiguous all-skipped interval.
            process::capture(&mut cmd, cancel, if testing { &[0] } else { &[0, 2] })?;
        }
        let raw = self.run(
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/bisect",
            ],
            cancel,
        )?;
        let actual = std::str::from_utf8(&raw)
            .map_err(|_| Error::invalid("bisect refs"))?
            .lines()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        if refs != actual {
            return Err(invalid("Git 产生的判定引用与二分记录不一致"));
        }
        if !testing {
            return Ok(None);
        }
        let raw = self.run(&["rev-parse", "--verify", "BISECT_HEAD"], cancel)?;
        Ok(Some(crate::line(&raw)?.to_owned()))
    }
}
