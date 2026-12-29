//! Incremental commit graphs for a virtualized history list.
//!
//! Supply each commit once, children before parents, as in git log --topo-order.
//! Use the same OID format throughout. Pages need no lookahead. A partial graph
//! ends at the bottom of its last row and can be continued at any time.
//! Coordinates use zero-based columns and fractions of one row height.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

mod compact;
mod wide;
pub use compact::{CompactGraph, Destination, Frame, Node, Storage};

/// Number of color slots in the SourceGit branch palette.
pub const COLOR_COUNT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub x1: usize,
    pub y1: f32,
    pub x2: usize,
    pub y2: f32,
    pub color: usize,
    route: usize,
}

impl Segment {
    fn new(start: (usize, f32), end: (usize, f32), color: usize, route: usize) -> Self {
        Self {
            x1: start.0,
            y1: start.1,
            x2: end.0,
            y2: end.1,
            color,
            route,
        }
    }
}

/// Draw the segments first, then the node at (column, 0.5).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub column: usize,
    pub color: usize,
    /// Includes both incoming and outgoing columns, even when a lane ends.
    pub width: usize,
    pub is_merge: bool,
    pub segments: Vec<Segment>,
    parents: Range<usize>,
}

/// A branch whose next commit lies outside the loaded prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending<'a> {
    pub column: usize,
    pub color: usize,
    pub oid: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Lane {
    // Reuse the allocation while this lane advances through equal-size IDs.
    target: String,
    color: usize,
    route: usize,
}

/// One route may cover many rows. A second parent joining an existing lane
/// splits the route at the join, so selection cannot bleed back up the lane.
#[derive(Clone, Copy, Debug)]
enum End {
    Pending,
    Node(usize),
    Join(usize),
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Palette {
    active: [usize; COLOR_COUNT],
    next: usize,
}

impl Palette {
    fn acquire(&mut self) -> usize {
        // Rotate among the least-used slots, preferring unused colors.
        let mut color = self.next;
        for offset in 1..COLOR_COUNT {
            if self.active[color] == 0 {
                break;
            }
            let candidate = (self.next + offset) % COLOR_COUNT;
            if self.active[candidate] < self.active[color] {
                color = candidate;
            }
        }
        self.active[color] += 1;
        self.next = (color + 1) % COLOR_COUNT;
        color
    }

    fn release(&mut self, color: usize) {
        self.active[color] -= 1;
    }
}

#[derive(Debug, Default)]
pub struct Graph {
    rows: Vec<Row>,
    width: usize,
    lanes: Vec<Lane>,
    routes: Vec<End>,
    palette: Palette,
    // None keeps the original dense Row API for consumers needing complete
    // rows. The list renderer uses CompactGraph with the same layout engine.
    verticals: Option<compact::Runs>,
    // Only present for a wide compact graph with deferred vertical runs.
    wide: Option<Box<wide::Frontier>>,
}

/// Deferred updates to open routes in a graph which remains on screen while
/// the next batch is computed on a worker thread. All IDs stay absolute.
#[derive(Debug, Default)]
struct Prefix {
    rows: usize,
    routes: usize,
    endings: Vec<(usize, End)>,
}

impl Prefix {
    fn end(&mut self, routes: &mut [End], id: usize, value: End) {
        if id < self.routes {
            self.endings.push((id, value));
        } else {
            routes[id - self.routes] = value;
        }
    }
}

/// Owned continuation of an existing graph. Dropping an incomplete batch
/// leaves every row, lane and highlight of the source graph intact.
#[derive(Debug)]
pub struct GraphBatch {
    prefix: Prefix,
    initial: Vec<Lane>,
    colors: Palette,
    tail: Graph,
}

impl GraphBatch {
    pub fn push(&mut self, oid: &str, parents: &[String], ancestry: Ancestry) {
        self.tail.layout(oid, parents, ancestry, &mut self.prefix);
    }
}

/// One horizontal window shared by all rows. Width changes inside a branch
/// no longer move the text column or change the pitch of a crossing edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    total: usize,
    start: usize,
    count: usize,
}

impl Viewport {
    pub fn columns(self) -> Range<usize> {
        self.start..self.start + self.count
    }

    pub fn pan(mut self, columns: isize) -> Self {
        self.start = self
            .start
            .saturating_add_signed(columns)
            .min(self.total - self.count);
        self
    }

    /// Leave an already visible node in place. Center off-screen nodes when possible.
    pub fn reveal(mut self, column: usize) -> Self {
        if column < self.total && !self.columns().contains(&column) {
            self.start = column
                .saturating_sub(self.count / 2)
                .min(self.total - self.count);
        }
        self
    }

    /// Keep crossing lines even if neither endpoint lies inside the viewport.
    pub fn intersects(self, segment: &Segment) -> bool {
        self.count > 0
            && segment.x1.min(segment.x2) < self.start + self.count
            && segment.x1.max(segment.x2) >= self.start
    }
}

impl Graph {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Maximum column count across all loaded rows.
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn viewport(&self, first: usize, capacity: usize) -> Viewport {
        let count = capacity.min(self.width);
        Viewport {
            total: self.width,
            start: first.min(self.width - count),
            count,
        }
    }

    /// Only the open lanes are copied. The existing rows and route table stay
    /// in place regardless of how deeply the user has paged into history.
    pub fn begin_batch(&self) -> GraphBatch {
        GraphBatch {
            prefix: Prefix {
                rows: self.len(),
                routes: self.routes.len(),
                endings: Vec::new(),
            },
            initial: self.lanes.clone(),
            colors: self.palette,
            tail: Graph {
                lanes: self.lanes.clone(),
                palette: self.palette,
                verticals: self.verticals.as_ref().map(|_| compact::Runs::default()),
                ..Graph::default()
            },
        }
    }

    /// Publish a completed batch. Reject stale continuations before any mutation.
    #[must_use]
    pub fn append_batch(&mut self, batch: GraphBatch) -> bool {
        let GraphBatch {
            prefix,
            initial,
            colors,
            mut tail,
        } = batch;
        if self.len() != prefix.rows
            || self.routes.len() != prefix.routes
            || self.lanes != initial
            || self.palette != colors
            || self.verticals.is_some() != tail.verticals.is_some()
        {
            return false;
        }
        self.finish_wide(prefix.rows);
        for (id, end) in prefix.endings {
            self.routes[id] = end;
        }
        self.rows.append(&mut tail.rows);
        if let (Some(spans), Some(page)) = (&mut self.verticals, tail.verticals) {
            spans.append(page);
        }
        self.routes.append(&mut tail.routes);
        self.lanes = tail.lanes;
        self.wide = tail.wide;
        self.palette = tail.palette;
        self.width = self.width.max(tail.width);
        true
    }

    pub fn row(&self, index: usize) -> Option<&Row> {
        self.rows.get(index)
    }

    /// Clipped, allocation-free viewport lookup, independent of scroll offset.
    pub fn visible(&self, range: Range<usize>) -> &[Row] {
        let end = range.end.min(self.len());
        &self.rows[range.start.min(end)..end]
    }

    pub fn pending(&self) -> impl ExactSizeIterator<Item = Pending<'_>> {
        self.lanes.iter().enumerate().map(|(column, lane)| Pending {
            column,
            color: lane.color,
            oid: &lane.target,
        })
    }

    /// Append one batch using exactly the same lane state as individual pushes.
    pub fn extend<'a>(&mut self, commits: impl IntoIterator<Item = (&'a str, &'a [String])>) {
        let commits = commits.into_iter();
        self.rows.reserve(commits.size_hint().0);
        for (oid, parents) in commits {
            self.push(oid, parents);
        }
    }

    /// Append a commit. Only the open lanes need to keep copies of OIDs.
    pub fn push(&mut self, oid: &str, parents: &[String]) {
        self.push_with(oid, parents, Ancestry::All);
    }

    /// First-parent walks still draw merge nodes using the original parents,
    /// while excluding edges to commits outside that walk.
    pub fn push_with(&mut self, oid: &str, parents: &[String], ancestry: Ancestry) {
        self.layout(oid, parents, ancestry, &mut Prefix::default());
    }

    fn layout(&mut self, oid: &str, parents: &[String], ancestry: Ancestry, prefix: &mut Prefix) {
        let is_merge = parents.len() > 1;
        let parents = match ancestry {
            Ancestry::All => parents,
            Ancestry::FirstParent => &parents[..parents.len().min(1)],
        };
        let index = prefix.rows + self.len();
        let incoming = self.lanes.len();
        if incoming >= wide::THRESHOLD && self.verticals.is_some() {
            // Avoid rebuilding an index on every row in a sequence of
            // collapsing columns or alternating high-fan-out merges.
            let stable = self.wide.is_some()
                || self
                    .rows
                    .last()
                    .is_none_or(|r| r.width <= incoming && r.parents.len() <= 2);
            if stable
                && matches!(parents.len(), 1 | 2)
                && self.push_wide(oid, parents, is_merge, prefix)
            {
                return;
            }
            self.finish_wide(index);
        }
        let mut segments = if self.verticals.is_some() {
            Vec::new()
        } else {
            Vec::with_capacity(incoming + parents.len())
        };
        let mut record = |segment: Segment| {
            if segment.x1 == segment.x2
                && let Some(spans) = &mut self.verticals
            {
                spans.push(index, segment);
            } else {
                segments.push(segment);
            }
        };
        let first = prefix.routes + self.routes.len();
        let outgoing = first..first + parents.len();
        self.routes
            .resize(outgoing.end - prefix.routes, End::Pending);

        // The leftmost lane reaching this commit carries on to its first parent.
        // Other lanes reaching the same commit converge here. Compact the rest
        // without changing their relative order or their colors.
        let mut node = None;
        let mut from = 0;
        let mut to = 0;
        self.lanes.retain_mut(|lane| {
            let x = from;
            from += 1;
            if lane.target != oid {
                record(Segment::new((x, 0.), (to, 1.), lane.color, lane.route));
                to += 1;
                return true;
            }

            let primary = node.is_none();
            let column = node.get_or_insert((to, lane.color)).0;
            record(Segment::new((x, 0.), (column, 0.5), lane.color, lane.route));
            prefix.end(&mut self.routes, lane.route, End::Node(index));
            if primary && let Some(parent) = parents.first() {
                lane.target.clone_from(parent);
                lane.route = first;
                to += 1;
                true
            } else {
                self.palette.release(lane.color);
                false
            }
        });

        let (column, color) = node.unwrap_or_else(|| {
            let column = self.lanes.len();
            let color = self.palette.acquire();
            if let Some(parent) = parents.first() {
                self.lanes.push(Lane {
                    target: parent.clone(),
                    color,
                    route: first,
                });
            } else {
                self.palette.release(color);
            }
            (column, color)
        });
        if !parents.is_empty() {
            record(Segment::new((column, 0.5), (column, 1.), color, first));
        }
        if parents.len() > 1 {
            self.merge_parents(column, parents, first, &mut segments, prefix);
        }

        let width = incoming.max(self.lanes.len()).max(column + 1);
        self.width = self.width.max(width);
        self.rows.push(Row {
            column,
            color,
            width,
            is_merge,
            segments,
            parents: outgoing,
        });
    }

    fn merge_parents(
        &mut self,
        column: usize,
        parents: &[String],
        first: usize,
        segments: &mut Vec<Segment>,
        prefix: &mut Prefix,
    ) {
        // A two-parent merge needs only one scan. Index octopus parents once to
        // avoid a quadratic scan and still append in Git's parent order.
        let mut targets = HashMap::new();
        if parents.len() > 2 {
            for parent in &parents[1..] {
                targets.insert(parent.as_str(), None);
            }
            for (i, lane) in self.lanes.iter().enumerate() {
                if let Some(slot) = targets.get_mut(lane.target.as_str()) {
                    slot.get_or_insert(i);
                }
            }
        }

        for (offset, parent) in parents.iter().enumerate().skip(1) {
            if parent == &parents[0] {
                continue;
            }
            let existing = if parents.len() == 2 {
                self.lanes.iter().position(|lane| &lane.target == parent)
            } else if let Some(slot) = targets.remove(parent.as_str()) {
                slot
            } else {
                continue; // Repeated parent in this commit.
            };
            let route = first + offset;
            segments.push(self.link_parent(column, parent, route, existing, prefix));
        }
    }

    fn link_parent(
        &mut self,
        column: usize,
        parent: &str,
        route: usize,
        existing: Option<usize>,
        prefix: &mut Prefix,
    ) -> Segment {
        let (to, color) = if let Some(to) = existing {
            let lane = &mut self.lanes[to];
            let continuation = prefix.routes + self.routes.len();
            self.routes.push(End::Pending);
            prefix.end(&mut self.routes, lane.route, End::Join(continuation));
            prefix.end(&mut self.routes, route, End::Join(continuation));
            lane.route = continuation;
            (to, lane.color)
        } else {
            let to = self.lanes.len();
            let color = self.palette.acquire();
            self.lanes.push(Lane {
                target: parent.into(),
                color,
                route,
            });
            (to, color)
        };
        Segment::new((column, 0.5), (to, 1.), color, route)
    }

    /// Trace selected row indices, optionally including the current HEAD index.
    /// Recompute after loading more rows to extend the highlight into the page.
    pub fn highlight(&self, selected: &[usize], ancestry: Ancestry) -> Highlight {
        let mut nodes = vec![false; self.len()];
        let mut routes = vec![false; self.routes.len()];
        let mut stack = selected.to_vec();
        while let Some(index) = stack.pop() {
            if index >= nodes.len() || nodes[index] {
                continue;
            }
            nodes[index] = true;
            let parents = self.rows[index].parents.clone();
            let count = match ancestry {
                Ancestry::All => parents.len(),
                Ancestry::FirstParent => 1,
            };
            for mut route in parents.take(count) {
                while !routes[route] {
                    routes[route] = true;
                    match self.routes[route] {
                        End::Pending => break,
                        End::Join(next) => route = next,
                        End::Node(parent) => {
                            stack.push(parent);
                            break;
                        }
                    }
                }
            }
        }
        Highlight(Arc::new(Marks { nodes, routes }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ancestry {
    All,
    FirstParent,
}

#[derive(Debug, Default)]
struct Marks {
    nodes: Vec<bool>,
    routes: Vec<bool>,
}

/// Cheaply cloneable selection overlay. It never mutates geometry or colors.
#[derive(Clone, Debug, Default)]
pub struct Highlight(Arc<Marks>);

impl Highlight {
    pub fn node(&self, index: usize) -> bool {
        self.0.nodes.get(index).copied().unwrap_or(false)
    }

    pub fn segment(&self, segment: &Segment) -> bool {
        self.0.routes.get(segment.route).copied().unwrap_or(false)
    }
}

#[cfg(test)]
mod tests;
