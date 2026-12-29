//! Separate allocation pools for unrelated repositories. Equality includes
//! checkout-specific decorations and mailmap data, not just the object ID.
use revgrove_git::Commit;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

#[derive(Default)]
pub(super) struct CommitPool(Mutex<HashMap<String, Weak<Commit>>>);
impl CommitPool {
    pub fn intern(&self, record: Commit) -> Arc<Commit> {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = entries.get_mut(&record.id) {
            if let Some(found) = existing.upgrade().filter(|old| **old == record) {
                return found;
            }
            let owned = Arc::new(record);
            *existing = Arc::downgrade(&owned);
            return owned;
        }
        let owned = Arc::new(record);
        entries.insert(owned.id.clone(), Arc::downgrade(&owned));
        owned
    }
    fn prune(&self) -> bool {
        let mut entries = self.0.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, item| item.strong_count() > 0);
        if entries.len() < entries.capacity() / 4 {
            entries.shrink_to_fit()
        }
        entries.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Store(Mutex<HashMap<PathBuf, Arc<CommitPool>>>);
impl Store {
    pub fn pool(&self, path: &Path) -> Arc<CommitPool> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(path.to_owned())
            .or_default()
            .clone()
    }
    pub fn prune(&self, path: &Path) {
        let Some(pool) = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned()
        else {
            return;
        };
        if pool.prune() {
            let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
            // A live history load keeps an Arc to the inner pool. Leave its
            // table in place even if it has not delivered its first row yet.
            if Arc::strong_count(&pool) == 2
                && all.get(path).is_some_and(|p| Arc::ptr_eq(&pool, p))
                && pool.0.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
            {
                all.remove(path);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn entry(decoration: &str) -> Commit {
        Commit {
            id: "a".repeat(40),
            parents: vec![],
            author: "Example".into(),
            email: String::new(),
            timestamp: 123,
            committer_timestamp: 456,
            subject: "topic".into(),
            body: String::new(),
            decorations: vec![decoration.into()],
        }
    }
    #[test]
    fn reuse_only_identical_rows_in_the_same_common_directory() {
        let pools = Store::default();
        let path = Path::new("one.git");
        let pool = pools.pool(path);
        let a = pool.intern(entry("main"));
        let b = pools.pool(path).intern(entry("main"));
        let other = pools.pool(Path::new("two.git")).intern(entry("main"));
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &other));
        let c = pool.intern(entry("HEAD -> main"));
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(a.decorations, ["main"]);
        let mut corrected = entry("HEAD -> main");
        corrected.committer_timestamp = 4_294_967_320;
        let d = pool.intern(corrected.clone());
        assert!(!Arc::ptr_eq(&c, &d));
        assert_eq!((d.timestamp, d.committer_timestamp), (123, 4_294_967_320));
        assert!(Arc::ptr_eq(&d, &pool.intern(corrected)));
    }
    #[test]
    fn reclaim_after_all_readers_and_checkouts_have_released_a_pool() {
        let pools = Store::default();
        let path = Path::new("project.git");
        let pool = pools.pool(path);
        pools.prune(path);
        assert!(Arc::ptr_eq(&pool, &pools.pool(path)));
        let row = pool.intern(entry("topic"));
        drop(pool);
        pools.prune(path);
        assert_eq!(pools.0.lock().unwrap().len(), 1);
        drop(row);
        pools.prune(path);
        assert!(pools.0.lock().unwrap().is_empty())
    }
}
