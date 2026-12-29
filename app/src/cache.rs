//! Budget for *retained data*, not a process memory limit. The active tab
//! always wins. Dormant tabs keep input entities, drafts and navigation hints.
use super::*;

#[derive(Default)]
pub struct SavedView {
    pub selected: Option<String>,
    pub base: Option<String>,
    pub comparison: Option<history::ParkedComparison>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Size {
    tabs: usize,
    commits: usize,
    rows: usize,
    raw_bytes: usize,
}
impl Size {
    fn add(self, rhs: Self) -> Self {
        Self {
            tabs: self.tabs + rhs.tabs,
            commits: self.commits + rhs.commits,
            rows: self.rows + rhs.rows,
            raw_bytes: self.raw_bytes + rhs.raw_bytes,
        }
    }
    fn fits(self, limit: usize) -> bool {
        self.tabs <= limit
            && self.commits <= 120_000
            && self.rows <= 450_000
            && self.raw_bytes <= 48 * 1024 * 1024
    }
}
fn evictions(active: usize, limit: usize, mut candidates: Vec<(usize, u64, Size)>) -> Vec<usize> {
    if candidates
        .iter()
        .fold(Size::default(), |sum, (_, _, size)| sum.add(*size))
        .fits(limit)
    {
        return vec![];
    }
    candidates.sort_unstable_by_key(|(i, visit, _)| (*i != active, std::cmp::Reverse(*visit)));
    let mut retained = Size::default();
    let mut retire = vec![];
    for (i, _, weight) in candidates {
        let sum = retained.add(weight);
        if i == active || sum.fits(limit) {
            retained = sum;
        } else {
            retire.push(i)
        }
    }
    retire
}
impl Tab {
    fn cache_size(&self) -> Size {
        let count = self.patch.as_ref().map_or(0, |p| p.len());
        let bytes = self.patch.as_ref().map_or(0, |p| p.raw().len());
        Size {
            tabs: 1,
            commits: self.history.commits.len(),
            rows: count
                + self.files.len()
                + self.inspected.len()
                + self.refs.len()
                + self.status.as_deref().map_or(0, <[Change]>::len),
            // Images and external previews can keep multiple pixel buffers.
            raw_bytes: bytes
                + self.media.as_ref().map_or(0, |m| m.retained_bytes())
                + usize::from(self.paged.is_some()) * 3 * 1024 * 1024,
        }
    }
    pub(super) fn park(&mut self, jobs: &Jobs, start: Instant) {
        let oid = |index: Option<usize>| {
            index
                .and_then(|i| self.history.commits.get(i))
                .map(|c| c.id.clone())
        };
        let saved = SavedView {
            selected: oid(self.selected),
            base: oid(self.base),
            comparison: self.parked_comparison(),
        };
        self.custom_compare = None;
        // A tab can be revisited and left again before its first page arrives.
        if self.saved.is_none() {
            self.saved = Some(saved)
        }
        self.resume_file = self
            .file
            .and_then(|i| self.files.get(i))
            .map(|f| f.path.clone())
            .or_else(|| self.resume_file.take());
        self.retire_data(jobs);
        self.target = None;
        self.operation = Default::default();
        self.requests.iter_mut().for_each(Request::next);
        self.panel.reset_requests();
        self.selected = None;
        self.base = None;
        self.high = None;
        self.clear_patch();
        self.change_list.unload(jobs);
        self.parked = true;
        self.loading = false;
        self.stale = true;
        self.status_pending = false;
        self.topology_pending = false;
        self.dirty = None;
        trace(start, "tab-evicted");
    }
    pub(super) fn retire_data(&mut self, jobs: &Jobs) {
        use std::mem::take;
        self.cancel();
        self.paged = None;
        // Free the pixel reservation before a newly active tab starts decoding.
        self.media = None;
        self.resume_image = None;
        self.diff.unload(jobs);
        self.sidebar.unload(jobs);
        let old = (
            take(&mut self.history),
            take(&mut self.visible),
            take(&mut self.files),
            take(&mut self.status),
            take(&mut self.patch),
            take(&mut self.inspected),
            take(&mut self.refs),
            take(&mut self.trees),
            take(&mut self.high),
        );
        jobs.retire_checkout(self.repo.as_ref().map(|r| r.common_dir.clone()), old);
    }
}
impl Shell {
    pub(super) fn trim_cache(&mut self) {
        if self.tabs.len() < 2 {
            return;
        }
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i != self.active {
                let bytes = tab.suspend_image();
                if bytes > 0 {
                    trace(self.startup, &format!("media-released bytes={bytes}"));
                }
            }
        }
        let candidates = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.visited > 0 && !t.parked && !t.demo)
            .map(|(i, t)| (i, t.visited, t.cache_size()))
            .collect();
        let retire = evictions(self.active, self.settings.tab_limit(), candidates);
        if retire.is_empty() {
            return;
        }
        for i in retire {
            self.tabs[i].park(&self.jobs, self.startup)
        }
        let keep: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| !t.parked)
            .map(|t| t.id)
            .collect();
        self.watch.retain(&keep);
    }
}
#[cfg(test)]
mod tests {
    use super::{Size, evictions};

    #[test]
    fn visit_order_beats_position_and_active_tab_is_never_evicted() {
        let unit = Size {
            tabs: 1,
            ..Default::default()
        };
        assert_eq!(
            evictions(
                0,
                2,
                vec![(0, 1, unit), (1, 4, unit), (2, 2, unit), (3, 8, unit)]
            ),
            vec![1, 2]
        );
        assert_eq!(
            evictions(
                2,
                2,
                vec![
                    (0, 90, unit),
                    (1, 40, unit),
                    (
                        2,
                        1,
                        Size {
                            rows: 500_000,
                            ..unit
                        }
                    )
                ]
            ),
            vec![0, 1]
        );
    }
    #[test]
    fn large_tabs_release_room_for_multiple_smaller_tabs() {
        let heavy = Size {
            tabs: 1,
            commits: 80_000,
            raw_bytes: 10_000_000,
            ..Default::default()
        };
        let light = Size {
            commits: 20_000,
            ..heavy
        };
        assert_eq!(
            evictions(
                0,
                6,
                vec![(0, 8, heavy), (1, 7, heavy), (2, 6, light), (3, 5, light)]
            ),
            vec![1]
        );
        assert_eq!(
            evictions(0, 6, (0..6).map(|i| (i, (9 - i) as u64, light)).collect()),
            vec![5]
        );
    }
}
