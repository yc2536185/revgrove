//! Catalog summaries occupy two workers. Limit queued + running requests,
//! including high-priority work originating from virtual list rendering.
use super::{Checkout, Filter, HashMap, Item, Path, PathBuf, Summary};
use std::collections::{BTreeSet, VecDeque};
const MAX_IN_FLIGHT: usize = 6;
const MAX_VISIBLE: usize = 128;
type Results = HashMap<PathBuf, Result<Checkout, String>>;

#[derive(Default)]
pub(super) struct Checks {
    pub paused: bool,
    // At most MAX_IN_FLIGHT entries. True means an explicit refresh.
    pending: HashMap<PathBuf, bool>,
    // Only user-requested paths. A pending+requested path is due again:
    // ignore its older result before dispatching the new request.
    requested: BTreeSet<PathBuf>,
    // The latest visible window replaces the old one. Scrolling past thousands
    // of rows can never create thousands of owned paths or queued jobs.
    visible: VecDeque<usize>,
    cursor: Option<usize>,
    retries: VecDeque<usize>,
    dirty: usize,
    conflicts: usize,
    remote: usize,
    pub failed: usize,
}
impl Checks {
    pub fn total(&self, filter: &Filter) -> Option<usize> {
        match filter {
            Filter::Dirty => Some(self.dirty),
            Filter::Conflict => Some(self.conflicts),
            Filter::Remote => Some(self.remote),
            Filter::Unavailable => Some(self.failed),
            _ => None,
        }
    }
    pub fn busy(&self, path: &Path) -> bool {
        self.pending.contains_key(path) || self.requested.contains(path)
    }
    pub fn targeting(&self) -> bool {
        !self.requested.is_empty() || self.pending.values().any(|manual| *manual)
    }
    pub fn request(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        self.requested.extend(paths)
    }
    fn adjust(&mut self, summary: Option<&Summary>, add: bool) {
        let update = |value: &mut usize| {
            if add {
                *value += 1;
            } else {
                *value -= 1;
            }
        };
        if let Some(value) = summary {
            if value.dirty {
                update(&mut self.dirty);
            }
            if value.conflicts > 0 {
                update(&mut self.conflicts);
            }
            if value.ahead > 0 || value.behind > 0 {
                update(&mut self.remote);
            }
        } else {
            update(&mut self.failed);
        }
    }
    pub fn record(
        &mut self,
        path: PathBuf,
        result: Result<Checkout, String>,
        states: &mut Results,
    ) -> bool {
        if self.pending.remove(&path).is_none() {
            return false;
        }
        if self.requested.contains(&path) {
            // Release the in-flight slot and pump again, without publishing
            // a response from before the last click.
            return true;
        }
        if let Some(old) = states.get(&path) {
            self.adjust(old.as_ref().ok().map(|value| &value.summary), false);
        }
        self.adjust(result.as_ref().ok().map(|value| &value.summary), true);
        states.insert(path, result);
        true
    }
    pub fn all(&mut self) {
        self.cursor.get_or_insert(0);
    }
    pub fn active(&self) -> bool {
        !self.paused
            && (!self.pending.is_empty()
                || self.cursor.is_some()
                || !self.retries.is_empty()
                || !self.requested.is_empty())
    }
    pub fn pause(&mut self) {
        if self.paused {
            return;
        }
        self.paused = true;
        self.pending.clear();
        self.requested.clear();
        self.visible.clear();
        self.retries.clear();
        // The next explicit resume revisits missing paths, never repeat
        // completed work. A fresh request generation discards late responses.
        self.cursor = Some(0);
    }
    pub fn retry(&mut self, catalog: &[Item], states: &mut Results) {
        if self.paused {
            self.request(
                catalog
                    .iter()
                    .filter(|item| states.get(&item.path).is_some_and(Result::is_err))
                    .map(|item| item.path.clone()),
            );
            return;
        }
        self.failed = 0;
        for (i, item) in catalog.iter().enumerate() {
            if states.get(&item.path).is_some_and(Result::is_err) {
                states.remove(&item.path);
                self.retries.push_back(i)
            }
        }
    }
    pub fn prioritize(&mut self, visible: &[usize]) {
        if self.paused {
            return;
        }
        self.visible.clear();
        self.visible
            .extend(visible.iter().copied().take(MAX_VISIBLE))
    }
    fn next_index(&mut self, n: usize) -> Option<usize> {
        if let Some(index) = self
            .visible
            .pop_front()
            .or_else(|| self.retries.pop_front())
        {
            return Some(index);
        }
        let cursor = self.cursor.as_mut()?;
        let i = *cursor;
        if i >= n {
            self.cursor = None;
            return None;
        }
        *cursor += 1;
        Some(i)
    }
    pub fn take(&mut self, catalog: &[Item], states: &Results) -> Option<PathBuf> {
        if self.pending.len() >= MAX_IN_FLIGHT {
            return None;
        }
        // At most six requested paths can still be in flight. No scan of
        // the whole catalog is required, even for a 4,096-item selection.
        if let Some(path) = self
            .requested
            .iter()
            .find(|p| !self.pending.contains_key(*p))
            .cloned()
        {
            self.requested.remove(&path);
            self.pending.insert(path.clone(), true);
            return Some(path);
        }
        if self.paused {
            return None;
        }
        while let Some(i) = self.next_index(catalog.len()) {
            if let Some(row) = catalog.get(i)
                && !states.contains_key(&row.path)
                && !self.pending.contains_key(&row.path)
            {
                self.pending.insert(row.path.clone(), false);
                return Some(row.path.clone());
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    fn catalog(n: usize) -> Vec<Item> {
        (0..n)
            .map(|i| Item::named(PathBuf::from(i.to_string())))
            .collect()
    }
    #[test]
    fn scrolling_does_not_bypass_limits_and_latest_viewport_gets_the_next_slot() {
        let items = catalog(4096);
        let mut q = Checks::default();
        let mut states = Results::new();
        q.all();
        for _ in 0..MAX_IN_FLIGHT {
            q.take(&items, &states).unwrap();
        }
        for first in 0..4000 {
            q.prioritize(&[first, first + 1]);
            assert!(q.take(&items, &states).is_none());
        }
        assert_eq!(q.pending.len(), 6);
        let path = items[0].path.clone();
        assert!(q.record(path, Err("missing".into()), &mut states));
        assert_eq!(q.take(&items, &states), Some(items[3999].path.clone()));
        assert_eq!(q.pending.len(), 6);
        q.prioritize(&(0..4096).collect::<Vec<_>>());
        assert!(q.visible.len() <= MAX_VISIBLE);
        q.pause();
        assert!(!q.record("1".into(), Err("cancelled".into()), &mut states));
        assert_eq!(q.failed, 1);
        assert!(!q.active());
        q.prioritize(&[7]);
        assert!(q.take(&items, &states).is_none());
        q.paused = false;
        assert_eq!(q.take(&items, &states), Some(items[1].path.clone()));
    }
    #[test]
    fn viewport_mode_retry_and_full_scan_deduplicate_the_same_rows() {
        let items = catalog(60);
        let mut q = Checks::default();
        let mut results = Results::new();
        q.prioritize(&[21, 21, 28, 31]);
        while let Some(path) = q.take(&items, &results) {
            assert!(q.record(path, Err("offline".into()), &mut results));
        }
        assert_eq!((q.failed, results.len()), (3, 3));
        q.retry(&items, &mut results);
        assert_eq!(q.failed, 0);
        assert_eq!(q.take(&items, &results), Some(items[21].path.clone()));
        q.all();
        q.prioritize(&[21, 28, 31]);
        let mut paths = HashSet::new();
        while let Some(path) = q.take(&items, &results) {
            assert!(paths.insert(path.clone()));
            assert!(q.record(path, Err("offline".into()), &mut results));
        }
        assert_eq!(paths.len(), 59);
        assert_eq!(q.pending.len(), 1);
        assert!(!paths.contains(&items[21].path));
    }
    #[test]
    fn targeted_checks_stay_paused_and_replace_late_replies_without_double_counting() {
        let items = catalog(4096);
        let mut q = Checks::default();
        let mut states = Results::new();
        q.pause();
        let first = items[17].path.clone();
        let second = items[3040].path.clone();
        q.request([second.clone(), first.clone(), second.clone()]);
        assert_eq!(q.take(&items, &states), Some(first.clone()));
        assert_eq!(q.take(&items, &states), Some(second.clone()));
        q.prioritize(&[5, 6, 7]);
        q.all();
        assert!(q.take(&items, &states).is_none());
        q.request([first.clone(), first.clone()]);
        assert!(q.record(second.clone(), Err("offline".into()), &mut states));
        assert!(q.record(first.clone(), Err("obsolete".into()), &mut states));
        assert!(!states.contains_key(&first));
        assert_eq!(q.failed, 1);
        assert_eq!(q.take(&items, &states), Some(first.clone()));
        assert!(q.record(first.clone(), Err("current".into()), &mut states));
        assert_eq!(q.failed, 2);
        assert!(!q.active() && q.paused && !q.targeting());
        q.request([first.clone()]);
        assert_eq!(q.take(&items, &states), Some(first.clone()));
        assert!(q.record(first.clone(), Err("rechecked".into()), &mut states));
        assert_eq!(q.failed, 2);
        q.retry(&items, &mut states);
        assert_eq!(q.take(&items, &states), Some(first));
        assert_eq!(q.take(&items, &states), Some(second));
        assert!(q.take(&items, &states).is_none() && q.paused);
    }

    #[test]
    fn a_large_explicit_batch_uses_the_same_six_slots_as_automatic_work() {
        let items = catalog(4096);
        let mut q = Checks::default();
        let mut states = Results::new();
        q.prioritize(&[0, 1]);
        let old = q.take(&items, &states).unwrap();
        q.request(items.iter().map(|item| item.path.clone()));
        for _ in 1..MAX_IN_FLIGHT {
            q.take(&items, &states).unwrap();
        }
        assert_eq!(q.pending.len(), MAX_IN_FLIGHT);
        assert!(q.take(&items, &states).is_none());
        assert!(q.record(old, Err("old".into()), &mut states));
        assert!(states.is_empty());
        while q.targeting() {
            while q.take(&items, &states).is_some() {}
            assert!(q.pending.len() <= MAX_IN_FLIGHT);
            let batch = q.pending.keys().cloned().collect::<Vec<_>>();
            assert!(!batch.is_empty());
            for path in batch {
                assert!(q.record(path, Err("missing".into()), &mut states));
            }
        }
        assert_eq!((states.len(), q.failed), (4096, 4096));
        assert!(q.take(&items, &states).is_none());
    }

    #[test]
    fn changing_an_existing_summary_retracts_each_old_filter_contribution() {
        let mut q = Checks::default();
        let dirty = Summary {
            dirty: true,
            conflicts: 2,
            ahead: 1,
            behind: 3,
            ..Summary::default()
        };
        q.adjust(Some(&dirty), true);
        assert_eq!((q.dirty, q.conflicts, q.remote, q.failed), (1, 1, 1, 0));
        q.adjust(Some(&dirty), false);
        q.adjust(None, true);
        assert_eq!((q.dirty, q.conflicts, q.remote, q.failed), (0, 0, 0, 1));
        q.adjust(None, false);
        q.adjust(Some(&Summary::default()), true);
        assert_eq!((q.dirty, q.conflicts, q.remote, q.failed), (0, 0, 0, 0));
    }
}
