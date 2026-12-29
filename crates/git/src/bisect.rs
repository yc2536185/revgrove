//! Manual regression search. Every Git bisection runs with --no-checkout
//! in a fresh private bare repository. No bisect command uses the source
//! repository as its Git directory. Only validated IDs and decisions persist.
#[path = "bisect_sandbox.rs"]
mod sandbox;

use crate::private_repo::Sandbox;
use crate::{CancelToken, Error, ErrorKind, FileIdentity, Repository, Result, is_oid};
use std::{collections::HashMap, path::PathBuf, sync::Arc};

pub const MAX_DECISIONS: usize = 256;
const MAX_COMMITS: usize = 100_000;
const MAX_RECORD: usize = 24 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Good,
    Bad,
    Skip,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Bad => "bad",
            Self::Skip => "skip",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub commit: String,
    pub verdict: Verdict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Testing {
        candidate: String,
        remaining: usize,
    },
    FirstBad(String),
    /// Includes the current bad boundary, which can also be the first failure.
    Inconclusive(Vec<String>),
}

#[derive(Clone, Debug)]
struct Journal {
    good: String,
    bad: String,
    decisions: Vec<Decision>,
}

#[derive(Clone)]
pub struct Session {
    journal: Journal,
    outcome: Outcome,
    walk: Arc<Walk>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("journal", &self.journal)
            .field("outcome", &self.outcome)
            .finish()
    }
}

impl Session {
    pub fn good(&self) -> &str {
        &self.journal.good
    }
    pub fn bad(&self) -> &str {
        &self.journal.bad
    }
    pub fn decisions(&self) -> &[Decision] {
        &self.journal.decisions
    }
    pub fn outcome(&self) -> &Outcome {
        &self.outcome
    }
    pub fn record(&self) -> String {
        // Data only. Never pass user-provided text to git bisect replay.
        let mut text = format!("sg-bisect-v1 {} {}\n", self.good(), self.bad());
        for decision in self.decisions() {
            text.push_str(&format!(
                "{} {}\n",
                decision.verdict.name(),
                decision.commit
            ));
        }
        text
    }
}

fn invalid(message: &str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

impl Journal {
    fn new(good: &str, bad: &str) -> Result<Self> {
        if !is_oid(good)
            || good.len() != bad.len()
            || !is_oid(bad)
            || good.eq_ignore_ascii_case(bad)
        {
            return Err(invalid("请输入两个不同的完整提交 ID"));
        }
        Ok(Self {
            good: good.to_ascii_lowercase(),
            bad: bad.to_ascii_lowercase(),
            decisions: vec![],
        })
    }

    fn parse(record: &str) -> Result<Self> {
        if record.len() > MAX_RECORD {
            return Err(invalid("二分记录过长"));
        }
        let mut lines = record.lines();
        let (good, bad) = lines
            .next()
            .and_then(|s| s.strip_prefix("sg-bisect-v1 "))
            .and_then(|s| s.split_once(' '))
            .ok_or_else(|| invalid("二分记录格式无效"))?;
        let mut journal = Self::new(good, bad)?;
        for line in lines {
            let (mark, id) = line
                .split_once(' ')
                .ok_or_else(|| invalid("判定记录不完整"))?;
            let verdict = match mark {
                "good" => Verdict::Good,
                "bad" => Verdict::Bad,
                "skip" => Verdict::Skip,
                _ => return Err(invalid("只接受正常、异常或跳过判定")),
            };
            if !is_oid(id) || id.len() != good.len() || journal.decisions.len() >= MAX_DECISIONS {
                return Err(invalid("二分判定 ID 或数量无效"));
            }
            journal.decisions.push(Decision {
                commit: id.to_ascii_lowercase(),
                verdict,
            });
        }
        Ok(journal)
    }
}

impl Repository {
    pub fn bisect_start(&self, good: &str, bad: &str, cancel: &CancelToken) -> Result<Session> {
        cancel.check()?;
        self.bisect_open(Journal::new(good, bad)?, cancel)
    }

    pub fn bisect_replay(&self, record: &str, cancel: &CancelToken) -> Result<Session> {
        cancel.check()?;
        self.bisect_open(Journal::parse(record)?, cancel)
    }

    fn bisect_open(&self, journal: Journal, cancel: &CancelToken) -> Result<Session> {
        let lab = Sandbox::new(self, &journal.bad, cancel)?;
        let walk = Arc::new(Walk::read(self, &lab, &journal, cancel)?);
        walk.evaluate(journal, &lab, cancel)
    }

    pub fn bisect_mark(
        &self,
        session: &Session,
        verdict: Verdict,
        cancel: &CancelToken,
    ) -> Result<Session> {
        cancel.check()?;
        let Outcome::Testing { candidate, .. } = session.outcome() else {
            return Err(invalid("此轮二分已经结束"));
        };
        if session.decisions().len() >= MAX_DECISIONS {
            return Err(invalid("判定已达 256 次，请缩小搜索范围"));
        }
        let mut journal = session.journal.clone();
        journal.decisions.push(Decision {
            commit: candidate.clone(),
            verdict,
        });
        self.bisect_next(session, journal, cancel)
    }

    pub fn bisect_undo(&self, session: &Session, cancel: &CancelToken) -> Result<Session> {
        cancel.check()?;
        let mut journal = session.journal.clone();
        journal
            .decisions
            .pop()
            .ok_or_else(|| invalid("没有可撤销的判定"))?;
        self.bisect_next(session, journal, cancel)
    }

    fn bisect_next(
        &self,
        session: &Session,
        journal: Journal,
        cancel: &CancelToken,
    ) -> Result<Session> {
        session.walk.check_owner(self)?;
        let lab = Sandbox::new(self, &journal.bad, cancel)?;
        session.walk.evaluate(journal, &lab, cancel)
    }
}

// Keep an immutable, bounded walk so replay can validate every judgment and
// model skipped candidates independently of Git's localized progress text.
struct Walk {
    directory: PathBuf,
    identities: [FileIdentity; 3],
    ids: Vec<Arc<str>>,
    index: HashMap<Arc<str>, usize>,
    parents: Vec<Vec<usize>>,
}

impl Walk {
    fn read(
        repo: &Repository,
        lab: &Sandbox,
        journal: &Journal,
        cancel: &CancelToken,
    ) -> Result<Self> {
        let bytes = lab.range(journal, cancel)?;
        let lines = std::str::from_utf8(&bytes).map_err(|_| Error::invalid("bisect range"))?;
        let mut ids = Vec::new();
        let mut index = HashMap::new();
        for row in lines.lines() {
            cancel.check()?;
            if ids.len() >= MAX_COMMITS {
                return Err(Error::new(
                    ErrorKind::OutputLimit,
                    "区间超过 100,000 条提交，请缩小范围",
                ));
            }
            let id = row
                .split_ascii_whitespace()
                .next()
                .filter(|id| is_oid(id))
                .ok_or_else(|| Error::invalid("bisect commit"))?;
            let name: Arc<str> = Arc::from(id);
            if index.insert(name.clone(), ids.len()).is_some() {
                return Err(Error::invalid("duplicate bisect commit"));
            }
            ids.push(name);
        }
        if !index.contains_key(journal.bad.as_str()) {
            return Err(invalid("找不到有效的二分范围"));
        }
        let mut parents = Vec::with_capacity(ids.len());
        for row in lines.lines() {
            cancel.check()?;
            parents.push(
                row.split_ascii_whitespace()
                    .skip(1)
                    .filter_map(|id| index.get(id).copied())
                    .collect(),
            );
        }
        Ok(Self {
            directory: repo.git_dir.clone(),
            identities: Self::identities(repo)?,
            ids,
            index,
            parents,
        })
    }

    fn identities(repo: &Repository) -> Result<[FileIdentity; 3]> {
        Ok([
            FileIdentity::read(&repo.root)?,
            FileIdentity::read(&repo.git_dir)?,
            FileIdentity::read(&repo.common_dir)?,
        ])
    }

    fn check_owner(&self, repo: &Repository) -> Result<()> {
        if repo.git_dir != self.directory || Self::identities(repo)? != self.identities {
            return Err(invalid("二分记录与当前工作树不匹配"));
        }
        Ok(())
    }

    fn evaluate(
        self: &Arc<Self>,
        journal: Journal,
        lab: &Sandbox,
        cancel: &CancelToken,
    ) -> Result<Session> {
        let mut live = vec![true; self.ids.len()];
        let mut skipped = vec![false; self.ids.len()];
        let mut bad = self.index[journal.bad.as_str()];
        for decision in &journal.decisions {
            cancel.check()?;
            let Some(&node) = self.index.get(decision.commit.as_str()) else {
                return Err(invalid("判定不在指定区间内"));
            };
            if !live[node] || skipped[node] || node == bad {
                return Err(invalid("二分记录包含矛盾或重复的判定"));
            }
            if decision.verdict == Verdict::Skip {
                skipped[node] = true;
                continue;
            }
            let mut ancestors = vec![false; self.ids.len()];
            let mut stack = vec![node];
            while let Some(i) = stack.pop() {
                if !live[i] || ancestors[i] {
                    continue;
                }
                ancestors[i] = true;
                stack.extend(self.parents[i].iter().copied());
            }
            match decision.verdict {
                Verdict::Good => {
                    for (on, exclude) in live.iter_mut().zip(ancestors) {
                        *on &= !exclude;
                    }
                }
                Verdict::Bad => {
                    bad = node;
                    live = ancestors;
                }
                Verdict::Skip => unreachable!(),
            }
        }
        let remaining = (0..live.len())
            .filter(|&i| live[i] && !skipped[i] && i != bad)
            .count();
        let candidate = lab.replay(&journal, &self.ids[bad], remaining > 0, cancel)?;
        let outcome = if let Some(candidate) = candidate {
            let Some(&i) = self.index.get(candidate.as_str()) else {
                return Err(invalid("Git 选择了区间之外的候选，无法继续"));
            };
            if !live[i] || i == bad || skipped[i] {
                return Err(invalid("Git 候选与已保存判定不一致"));
            }
            Outcome::Testing {
                candidate,
                remaining,
            }
        } else {
            let possible = self
                .ids
                .iter()
                .zip(&live)
                .filter(|(_, on)| **on)
                .map(|(id, _)| id.to_string())
                .collect::<Vec<_>>();
            if possible.len() == 1 {
                Outcome::FirstBad(self.ids[bad].to_string())
            } else {
                Outcome::Inconclusive(possible)
            }
        };
        cancel.check()?;
        Ok(Session {
            journal,
            outcome,
            walk: self.clone(),
        })
    }
}
