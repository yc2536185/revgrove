//! Read-only, bounded ahead/behind requests for a snapshot of visible branches.
//! Never infer a tracked ref from its short name or run a network operation.
use crate::{
    CancelToken, Error, ErrorKind, FileIdentity, Ref, Repository, Result, capture,
    merge_bases::local_history,
};
use std::{collections::VecDeque, sync::Mutex};

pub const BRANCH_DISTANCE_BATCH: usize = 16;
const CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchDistance {
    Counts { ahead: usize, behind: usize },
    Shallow,
    Rewritten,
    Changed,
    Unavailable,
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    checkout: [FileIdentity; 3],
    local: String,
    upstream: String,
}

#[derive(Default)]
pub struct BranchDistanceCache {
    // Numeric results alone are reusable. Never cache live names, negative
    // status, shallow state or the association between a branch and its peer.
    values: Mutex<VecDeque<(Key, BranchDistance)>>,
}

impl BranchDistanceCache {
    fn lookup(&self, key: &Key) -> Option<BranchDistance> {
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        let index = values.iter().position(|(k, _)| k == key)?;
        let entry = values.remove(index)?;
        let result = entry.1;
        values.push_front(entry);
        Some(result)
    }

    fn remember(&self, key: Key, result: BranchDistance) {
        if !matches!(result, BranchDistance::Counts { .. }) {
            return;
        }
        let mut values = self.values.lock().unwrap_or_else(|e| e.into_inner());
        values.retain(|(k, _)| *k != key);
        values.push_front((key, result));
        values.truncate(CAPACITY);
    }

    /// Pairs are ordered (local, upstream). Count only immutable commit IDs,
    /// with a single exact-name verification per batch on either side of the
    /// walks. Two different branches pointing at the same pair share one walk.
    pub fn read(
        &self,
        repo: &Repository,
        pairs: &[(&Ref, &Ref)],
        cancel: &CancelToken,
    ) -> Result<Vec<BranchDistance>> {
        use BranchDistance::*;
        cancel.check()?;
        if pairs.len() > BRANCH_DISTANCE_BATCH {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "分支计数请求超出单批上限",
            ));
        }
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let Some(checkout) = repo.checkout_identities() else {
            return Ok(vec![Unavailable; pairs.len()]);
        };
        if let Some(status) = unavailable(repo, cancel)? {
            return Ok(vec![status; pairs.len()]);
        }
        let before = repo.tracking_pairs_live(pairs, cancel)?;
        let mut results = vec![Changed; pairs.len()];
        let mut computed: Vec<(Key, BranchDistance)> = Vec::new();
        for (i, &(local, upstream)) in pairs.iter().enumerate() {
            cancel.check()?;
            if !before[i] {
                continue;
            }
            let key = Key {
                checkout,
                local: local.id.clone(),
                upstream: upstream.id.clone(),
            };
            if key.local == key.upstream {
                results[i] = Counts {
                    ahead: 0,
                    behind: 0,
                };
            } else if let Some(cached) = self.lookup(&key) {
                results[i] = cached;
            } else if let Some((_, value)) = computed.iter().find(|(k, _)| *k == key) {
                results[i] = *value;
            } else {
                let value = match repo.comparison_counts(&key.local, &key.upstream, cancel) {
                    Ok((ahead, behind)) => Counts { ahead, behind },
                    Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
                    Err(_) => Unavailable,
                };
                results[i] = value;
                computed.push((key, value));
            }
        }
        let after = repo.tracking_pairs_live(pairs, cancel)?;
        if let Some(status) = unavailable(repo, cancel)? {
            return Ok(vec![status; pairs.len()]);
        }
        cancel.check()?;
        for (i, live) in after.into_iter().enumerate() {
            if !live {
                results[i] = Changed;
            }
        }
        for (key, value) in computed {
            if pairs.iter().enumerate().any(|(i, (local, upstream))| {
                local.id == key.local && upstream.id == key.upstream && results[i] == value
            }) {
                self.remember(key, value);
            }
        }
        Ok(results)
    }
}

fn unavailable(repo: &Repository, cancel: &CancelToken) -> Result<Option<BranchDistance>> {
    cancel.check()?;
    if repo.git().open(&repo.root, cancel)? != *repo {
        return Ok(Some(BranchDistance::Changed));
    }
    if repo.common_dir.join("shallow").try_exists()?
        || repo.common_dir.join("shallow.lock").try_exists()?
    {
        return Ok(Some(BranchDistance::Shallow));
    }
    if repo.common_dir.join("info/grafts").try_exists()?
        || !capture(
            local_history(repo.command("for-each-ref")).args([
                "--count=1",
                "--format=%(refname)",
                "refs/replace/",
            ]),
            cancel,
            &[0],
        )?
        .is_empty()
    {
        return Ok(Some(BranchDistance::Rewritten));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_is_bounded_and_never_confuses_directions_or_repositories() {
        let fixture = std::env::temp_dir();
        let parent = fixture.parent().unwrap();
        let a = FileIdentity::read(&fixture).unwrap();
        let b = FileIdentity::read(parent).unwrap();
        let cache = BranchDistanceCache::default();
        let key = |i: usize| Key {
            checkout: [a; 3],
            local: format!("{i:040x}"),
            upstream: "f".repeat(40),
        };
        let value = BranchDistance::Counts {
            ahead: 6,
            behind: 1,
        };
        for i in 0..CAPACITY {
            cache.remember(key(i), value);
        }
        assert_eq!(cache.lookup(&key(0)), Some(value));
        cache.remember(key(CAPACITY), value);
        assert!(cache.lookup(&key(1)).is_none());
        assert_eq!(cache.lookup(&key(0)), Some(value));
        let mut other = key(0);
        other.checkout[1] = b;
        assert!(cache.lookup(&other).is_none());
        let mut reversed = key(0);
        std::mem::swap(&mut reversed.local, &mut reversed.upstream);
        assert!(cache.lookup(&reversed).is_none());
        cache.remember(reversed.clone(), BranchDistance::Unavailable);
        assert!(cache.lookup(&reversed).is_none());
    }
}
