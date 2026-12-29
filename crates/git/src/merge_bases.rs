//! Read-only ancestry lookup. An empty set and multiple best bases are both
//! legitimate results, not permission to substitute a different snapshot.
use crate::{
    CancelToken, Error, ErrorKind, RelatedCommit, Repository, Result, is_oid, process,
    run_operation,
};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparisonBases {
    pub bases: Vec<String>,
    pub left_only: usize,
    pub right_only: usize,
}

/// `total` includes merges and commits with patch equivalents on the other
/// side. Offsets count filtered commits in Git's topological order. Each
/// side keeps just one page and the full first ID of the following page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparisonSide {
    pub total: usize,
    pub offset: usize,
    pub commits: Vec<RelatedCommit>,
    pub next: Option<String>,
    pub truncated: bool,
}

pub(super) fn local_history(mut cmd: Command) -> Command {
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_ALLOW_PROTOCOL", "");
    cmd
}

impl Repository {
    fn comparison_endpoints(
        &self,
        a: &str,
        b: &str,
        cancel: &CancelToken,
    ) -> Result<(String, String)> {
        cancel.check()?;
        let invalid = |message: &str| Error::new(ErrorKind::InvalidInput, message);
        if !is_oid(a) || !is_oid(b) || a.len() != b.len() {
            return Err(invalid("请选择同一仓库中的两个完整提交 ID"));
        }
        let a = a.to_ascii_lowercase();
        let b = b.to_ascii_lowercase();
        let command = |sub: &str| local_history(self.command(sub));
        if self.common_dir.join("shallow").try_exists()?
            || self.common_dir.join("info/grafts").try_exists()?
            || !process::capture(
                command("for-each-ref").args(["--count=1", "--format=%(refname)", "refs/replace/"]),
                cancel,
                &[0],
            )?
            .is_empty()
        {
            return Err(invalid(
                "浅克隆、替换对象或嫁接历史无法可靠判断分叉关系，可选择直接比较。",
            ));
        }
        let raw = run_operation(
            command("cat-file").arg("--batch-check=%(objectname) %(objecttype)"),
            Some(format!("{a}\n{b}\n").as_bytes()),
            cancel,
        )?;
        if raw != format!("{a} commit\n{b} commit\n").as_bytes() {
            return Err(invalid("两个端点必须是本地已有的提交对象"));
        }
        Ok((a, b))
    }

    pub fn comparison_bases(
        &self,
        a: &str,
        b: &str,
        cancel: &CancelToken,
    ) -> Result<ComparisonBases> {
        let (a, b) = self.comparison_endpoints(a, b, cancel)?;
        let output = process::capture(
            local_history(self.command("merge-base")).args(["--all", &a, &b]),
            cancel,
            &[0, 1],
        )?;
        let mut bases = Vec::new();
        for id in crate::line(&output)?.lines() {
            if !is_oid(id) || id.len() != a.len() {
                return Err(Error::invalid("merge-base ID"));
            }
            bases.push(id.to_owned());
        }
        bases.sort_unstable();
        bases.dedup();
        let (left_only, right_only) = self.comparison_counts(&a, &b, cancel)?;
        Ok(ComparisonBases {
            bases,
            left_only,
            right_only,
        })
    }

    pub(crate) fn comparison_counts(
        &self,
        a: &str,
        b: &str,
        cancel: &CancelToken,
    ) -> Result<(usize, usize)> {
        let counts = process::capture(
            local_history(self.command("rev-list")).args([
                "--left-right",
                "--count",
                &format!("{a}...{b}"),
                "--",
            ]),
            cancel,
            &[0],
        )?;
        let (left, right) = crate::line(&counts)?
            .split_once('\t')
            .ok_or_else(|| Error::invalid("comparison counts"))?;
        let count = |s: &str| {
            s.parse::<usize>()
                .map_err(|_| Error::invalid("comparison count"))
        };
        Ok((count(left)?, count(right)?))
    }

    /// A then B, in each side's own topological order. Keep this opt-in
    /// because comparing patch IDs can be much slower than counting commits.
    pub fn comparison_candidates(
        &self,
        a: &str,
        b: &str,
        cancel: &CancelToken,
    ) -> Result<[ComparisonSide; 2]> {
        self.comparison_candidates_at(a, b, [0; 2], cancel)
    }

    /// Open both columns, including when resuming independently saved pages.
    pub fn comparison_candidates_at(
        &self,
        a: &str,
        b: &str,
        offsets: [usize; 2],
        cancel: &CancelToken,
    ) -> Result<[ComparisonSide; 2]> {
        let (a, b) = self.comparison_endpoints(a, b, cancel)?;
        let (left, right) = self.comparison_counts(&a, &b, cancel)?;
        Ok([
            self.comparison_side(&b, &a, left, offsets[0], cancel)?,
            self.comparison_side(&a, &b, right, offsets[1], cancel)?,
        ])
    }

    /// Query only the column ending at `tip`. Keep the original opposite
    /// endpoint for --cherry-pick, including on every subsequent page.
    pub fn comparison_candidate_page(
        &self,
        other: &str,
        tip: &str,
        offset: usize,
        cancel: &CancelToken,
    ) -> Result<ComparisonSide> {
        let (other, tip) = self.comparison_endpoints(other, tip, cancel)?;
        let (_, total) = self.comparison_counts(&other, &tip, cancel)?;
        self.comparison_side(&other, &tip, total, offset, cancel)
    }
}
