//! The manager keeps one local metadata batch in flight. Visible rows and
//! the selected detail share it. No ref walk or filesystem probe in paint.
use super::*;
use revgrove_git::{BRANCH_DISTANCE_BATCH, BranchDistance, BranchDistanceCache, journal};
use std::{collections::VecDeque, ops::Range, sync::Weak};

const RECENT: usize = 64;
const LIFETIME: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Distances {
    cache: Arc<BranchDistanceCache>,
    owner: Option<(history::HistoryVisit, Weak<Vec<Ref>>)>,
    pending: Option<Arc<CancelToken>>,
    rows: VecDeque<(usize, BranchDistance, Instant)>,
}

impl Distances {
    pub(super) fn cancel(&mut self) {
        if let Some(token) = self.pending.take() {
            token.cancel()
        }
    }

    pub(super) fn reset(&mut self) {
        self.cancel();
        self.owner = None;
        self.rows.clear();
    }

    fn current(&self, tab: &Tab) -> bool {
        self.owner.as_ref().is_some_and(|(visit, refs)| {
            *visit == tab.history_visit() && Weak::ptr_eq(refs, &Arc::downgrade(&tab.refs))
        })
    }

    fn bind(&mut self, tab: &Tab) {
        if !self.current(tab) {
            self.reset();
            self.owner = Some((tab.history_visit(), Arc::downgrade(&tab.refs)));
        }
    }

    fn cached(&self, index: usize) -> Option<BranchDistance> {
        self.rows.iter().find_map(|(row, value, at)| {
            (*row == index && at.elapsed() < LIFETIME).then_some(*value)
        })
    }

    fn finish(&mut self, ticket: &Arc<CancelToken>) -> bool {
        if self
            .pending
            .as_ref()
            .is_none_or(|p| !Arc::ptr_eq(p, ticket))
        {
            return false;
        }
        self.pending = None;
        !ticket.is_cancelled()
    }

    fn record(&mut self, index: usize, value: BranchDistance) {
        self.rows.retain(|(i, _, _)| *i != index);
        self.rows.push_front((index, value, Instant::now()));
        self.rows.truncate(RECENT);
    }
}

impl Drop for Distances {
    fn drop(&mut self) {
        self.cancel()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Unmapped,
    Missing,
    Pending,
    Result(BranchDistance),
}

impl Status {
    pub(super) fn badge(self, p: Colors, row_number: Option<usize>) -> Stateful<Div> {
        use BranchDistance::*;
        let (compact, detail, name, color) = match self {
            Self::Result(Counts { ahead, behind }) => (
                format!("↑{ahead} ↓{behind}"),
                format!("领先 {ahead} · 落后 {behind}"),
                format!("branch-distance-{ahead}-{behind}"),
                if ahead == 0 && behind == 0 {
                    p.green
                } else {
                    p.accent
                },
            ),
            Self::Pending => (
                "计算中".into(),
                "正在核对上游…".into(),
                "branch-distance-loading".into(),
                p.dim,
            ),
            Self::Unmapped => (
                "无上游".into(),
                "无上游映射".into(),
                "branch-distance-unmapped".into(),
                p.dim,
            ),
            Self::Missing => (
                "上游失效".into(),
                "上游在本地不可用".into(),
                "branch-distance-missing".into(),
                p.red,
            ),
            Self::Result(Shallow) => (
                "浅克隆".into(),
                "浅克隆 · 历史不完整".into(),
                "branch-distance-shallow".into(),
                p.dim,
            ),
            Self::Result(Rewritten) => (
                "历史已修改".into(),
                "存在替换对象或嫁接历史".into(),
                "branch-distance-rewritten".into(),
                p.dim,
            ),
            Self::Result(Changed) => (
                "待刷新".into(),
                "检出或引用已变 · F5 刷新".into(),
                "branch-distance-stale".into(),
                p.red,
            ),
            Self::Result(Unavailable) => (
                "不可用".into(),
                "无法核对 · F5 重试".into(),
                "branch-distance-error".into(),
                p.red,
            ),
        };
        let key: ElementId = match row_number {
            Some(i) => ("branch-distance-row", i).into(),
            None => SharedString::from(name).into(),
        };
        let text = if row_number.is_some() {
            compact
        } else {
            detail.clone()
        };
        probe::instrument(cut().id(key.clone()).relative(), &key)
            .flex_shrink_0().max_w(relative(0.56))
            .text_size(p.font(if row_number.is_some() {11.} else {12.}))
            .text_color(rgb(color))
            .child(text)
            .tooltip(tip(format!("{detail}\n↑ 本地独有提交 · ↓ 上游独有提交\n根据本地记录计算，F5 重新核对，不执行抓取。"), p))
    }
}

impl Hub {
    fn distance_pair(&self, index: usize) -> Option<Result<(&Ref, &Ref), Status>> {
        if self.page != Page::Branches || self.picks.is_some() {
            return None;
        }
        let local = self.references.get(index)?;
        if local.kind != RefKind::Local {
            return None;
        }
        let Some(directory) = self.links.directory.as_ref() else {
            return Some(Err(Status::Result(BranchDistance::Unavailable)));
        };
        let Some(full) = directory.upstream(&local.name) else {
            return Some(Err(Status::Unmapped));
        };
        Some(
            branches::endpoint(&self.references, local, full)
                .map(|upstream| (local, upstream))
                .ok_or(Status::Missing),
        )
    }

    pub(super) fn branch_distance(&self, tab: &Tab, index: usize) -> Option<Status> {
        Some(match self.distance_pair(index)? {
            Err(status) => status,
            Ok(_) if self.distances.current(tab) => self
                .distances
                .cached(index)
                .map_or(Status::Pending, Status::Result),
            Ok(_) => Status::Pending,
        })
    }
}

// Keep the selection first even when the user scrolls it off screen. Never
// retain or iterate a complete filtered list to plan one viewport request.
fn demand(
    rows: &[usize],
    range: Range<usize>,
    selected: usize,
) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(selected)
        .chain(range.take(32).filter(move |i| *i != selected))
        .filter_map(move |i| rows.get(i).copied())
}

impl Shell {
    pub(super) fn request_branch_distances(
        &mut self,
        indexes: &Arc<[usize]>,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        let (Some(h), Some(tab)) = (&mut self.hub, self.tabs.get(self.active)) else {
            return;
        };
        if h.page != Page::Branches
            || h.loading
            || h.picks.is_some()
            || !h.error.is_empty()
            || h.compare_picker.is_some()
            || !h.has_source(tab)
            || !Arc::ptr_eq(&h.indexes(), indexes)
        {
            return;
        }
        h.distances.bind(tab);
        if h.distances.pending.is_some() {
            return;
        }
        let targets = demand(indexes, range, h.selected)
            .filter(|&i| h.distances.cached(i).is_none())
            .filter_map(|i| {
                let (local, upstream) = h.distance_pair(i)?.ok()?;
                Some((i, local.clone(), upstream.clone()))
            })
            .take(BRANCH_DISTANCE_BATCH)
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return;
        }
        let ticket = Arc::new(CancelToken::new());
        h.distances.pending = Some(ticket.clone());
        let worker = ticket.clone();
        let repo = h.source.clone();
        let request = h.request.generation;
        let cache = h.distances.cache.clone();
        let id = h.tab;
        trace(
            self.startup,
            &format!("branch-distance-request rows={}", targets.len()),
        );
        cx.spawn(async move |this, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move {
                    let pairs = targets.iter().map(|(_, a, b)| (a, b)).collect::<Vec<_>>();
                    let result = journal::Request::new(id, journal::Task::Reference)
                        .run(|| cache.read(&repo, &pairs, &worker))
                        .unwrap_or_else(|_| vec![BranchDistance::Unavailable; pairs.len()]);
                    targets
                        .into_iter()
                        .zip(result)
                        .map(|((index, _, _), value)| (index, value))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                let (Some(h), Some(tab)) = (&mut s.hub, s.tabs.get(s.active)) else {
                    return;
                };
                if !h.distances.finish(&ticket) {
                    return;
                }
                cx.notify();
                if h.page != Page::Branches
                    || request != h.request.generation
                    || h.loading
                    || !h.has_source(tab)
                    || !h.distances.current(tab)
                {
                    trace(s.startup, "branch-distance-stale");
                    return;
                }
                for (index, value) in rows {
                    h.distances.record(index, value);
                }
                trace(s.startup, "branch-distance-ready");
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, BranchDistance, CancelToken, Distances, LIFETIME, RECENT, Tab, demand};

    #[test]
    fn a_large_branch_list_only_offers_visible_indexes_and_one_selected_detail() {
        let indexes = (0..5000).rev().collect::<Vec<_>>();
        let requested = demand(&indexes, 2000..2010, 4).collect::<Vec<_>>();
        assert_eq!(requested.len(), 11);
        assert_eq!(requested[0], 4995);
        assert_eq!(&requested[1..], &indexes[2000..2010]);
        assert_eq!(demand(&indexes, 0..10, 4).count(), 10);
        assert_eq!(demand(&indexes, 0..5000, 200).count(), 33);
        assert_eq!(demand(&[], 0..5, 0).count(), 0);
    }

    #[test]
    fn cancelled_batches_cannot_publish_into_another_checkout_or_reference_snapshot() {
        let mut state = Distances::default();
        let mut tab = Tab::new(7, "sample".into(), false);
        state.bind(&tab);
        let old = Arc::new(CancelToken::new());
        state.pending = Some(old.clone());
        state.record(4, BranchDistance::Changed);
        tab.refs = Arc::default();
        state.bind(&tab);
        assert!(old.is_cancelled() && state.cached(4).is_none());
        let current = Arc::new(CancelToken::new());
        state.pending = Some(current.clone());
        assert!(!state.finish(&old));
        assert!(state.finish(&current));
        assert!(!state.finish(&current));
        for i in 0..RECENT + 5 {
            state.record(i, BranchDistance::Unavailable)
        }
        assert_eq!(state.rows.len(), RECENT);
        assert!(state.cached(0).is_none());
        tab.visited += 1;
        assert!(!state.current(&tab));
        state.bind(&tab);
        assert!(state.rows.is_empty());
    }

    #[test]
    fn a_row_expires_even_without_a_checkout_refresh() {
        let mut state = Distances::default();
        let value = BranchDistance::Counts {
            ahead: 3,
            behind: 0,
        };
        state.record(1, value);
        assert_eq!(state.cached(1), Some(value));
        state.rows.front_mut().unwrap().2 -= LIFETIME;
        assert!(state.cached(1).is_none());
        state.record(1, BranchDistance::Changed);
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.cached(1), Some(BranchDistance::Changed));
    }
}
