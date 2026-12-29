//! Sparse storage for large history lists. A range in one column is measured
//! in integer half-rows, so clipping is exact at any page or viewport boundary.

use super::{Ancestry, End, Graph, GraphBatch, Highlight, Lane, Pending, Row, Segment, Viewport};
use std::mem::size_of;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Node {
    pub column: usize,
    pub color: usize,
    pub width: usize,
    pub is_merge: bool,
}

impl From<&Row> for Node {
    fn from(row: &Row) -> Self {
        Self {
            column: row.column,
            color: row.color,
            width: row.width,
            is_merge: row.is_merge,
        }
    }
}

/// Owned geometry for a single visible row. Lines not intersecting the
/// viewport are omitted. Verticals paint first, then crossing curves.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub node: Node,
    pub segments: Vec<Segment>,
}

/// The actual parent reached by a line, including after joins to other lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination<'a> {
    Row(usize),
    Pending(&'a str),
}

#[derive(Debug)]
struct Run {
    start: usize,
    end: usize,
    color: usize,
    route: usize,
}

impl Run {
    fn extend(&mut self, next: &Self) -> bool {
        if self.end == next.start && self.route == next.route && self.color == next.color {
            self.end = next.end;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Runs(Vec<Vec<Run>>);

impl Runs {
    // A run stays open while a column passes through unmodified. frames()
    // already clips against the row bottom, even for a partially built page.
    pub(super) fn open(&mut self, column: usize, start: usize, lane: &Lane) {
        if self.0.len() <= column {
            self.0.resize_with(column + 1, Vec::new)
        }
        let runs = &mut self.0[column];
        let next = Run {
            start,
            end: usize::MAX,
            color: lane.color,
            route: lane.route,
        };
        if !runs.last_mut().is_some_and(|last| last.extend(&next)) {
            runs.push(next);
        }
    }

    pub(super) fn close(&mut self, column: usize, end: usize) {
        let runs = &mut self.0[column];
        let last = runs.last_mut().expect("open vertical");
        debug_assert_eq!(last.end, usize::MAX);
        debug_assert!(last.start <= end);
        if last.start == end {
            // A secondary parent can join on the very last page boundary.
            runs.pop();
        } else {
            last.end = end;
        }
    }

    pub(super) fn push(&mut self, row: usize, line: Segment) {
        let column = line.x1;
        if self.0.len() <= column {
            self.0.resize_with(column + 1, Vec::new);
        }
        let runs = &mut self.0[column];
        let next = Run {
            start: row * 2 + (line.y1 * 2.) as usize,
            end: row * 2 + (line.y2 * 2.) as usize,
            color: line.color,
            route: line.route,
        };
        if !runs.last_mut().is_some_and(|last| last.extend(&next)) {
            runs.push(next);
        }
    }

    pub(super) fn append(&mut self, page: Runs) {
        if self.0.len() < page.0.len() {
            self.0.resize_with(page.0.len(), Vec::new);
        }
        for (runs, incoming) in self.0.iter_mut().zip(page.0) {
            let mut incoming = incoming.into_iter();
            if let Some(first) = incoming.next() {
                if !runs.last_mut().is_some_and(|last| last.extend(&first)) {
                    runs.push(first);
                }
                runs.extend(incoming);
            }
        }
    }

    fn seek(&self, view: Viewport, row: usize) -> Vec<(usize, &[Run])> {
        let mut cursors = Vec::with_capacity(view.count.min(self.0.len()));
        for column in view.columns() {
            if let Some(runs) = self.0.get(column) {
                let start = runs.partition_point(|run| run.end <= 2 * row);
                cursors.push((column, &runs[start..]));
            }
        }
        cursors
    }
}

#[derive(Debug)]
pub struct CompactGraph(Graph);

impl Default for CompactGraph {
    fn default() -> Self {
        Self(Graph {
            verticals: Some(Runs::default()),
            ..Graph::default()
        })
    }
}

impl CompactGraph {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn width(&self) -> usize {
        self.0.width()
    }

    pub fn viewport(&self, first: usize, capacity: usize) -> Viewport {
        self.0.viewport(first, capacity)
    }

    pub fn begin_batch(&self) -> GraphBatch {
        self.0.begin_batch()
    }

    #[must_use]
    pub fn append_batch(&mut self, batch: GraphBatch) -> bool {
        self.0.append_batch(batch)
    }

    pub fn push(&mut self, oid: &str, parents: &[String]) {
        self.0.push(oid, parents);
    }

    pub fn push_with(&mut self, oid: &str, parents: &[String], ancestry: Ancestry) {
        self.0.push_with(oid, parents, ancestry);
    }

    pub fn pending(&self) -> impl ExactSizeIterator<Item = Pending<'_>> {
        self.0.pending()
    }

    pub fn highlight(&self, selected: &[usize], ancestry: Ancestry) -> Highlight {
        self.0.highlight(selected, ancestry)
    }

    pub fn row(&self, index: usize) -> Option<Node> {
        self.0.row(index).map(Node::from)
    }

    /// Seek once per visible column, then advance all cursors together.
    /// No segment allocations or iteration over off-screen straight lanes.
    pub fn frames(
        &self,
        range: Range<usize>,
        view: Viewport,
    ) -> impl ExactSizeIterator<Item = Frame> + '_ {
        let start = range.start.min(self.len());
        let mut cursors = self.0.verticals.as_ref().unwrap().seek(view, start);
        self.0
            .visible(range)
            .iter()
            .enumerate()
            .map(move |(offset, row)| {
                let top = (start + offset) * 2;
                let bottom = top + 2;
                let mut segments = Vec::with_capacity(
                    (cursors.len() + 1).min(row.width + 1) + row.segments.len().min(view.count),
                );
                for (column, runs) in &mut cursors {
                    while let Some(run) = runs.first() {
                        if run.start >= bottom {
                            break;
                        }
                        let y1 = run.start.saturating_sub(top) as f32 * 0.5;
                        let y2 = (run.end.min(bottom) - top) as f32 * 0.5;
                        segments.push(Segment::new(
                            (*column, y1),
                            (*column, y2),
                            run.color,
                            run.route,
                        ));
                        if run.end > bottom {
                            break;
                        }
                        *runs = &runs[1..];
                    }
                }
                segments.extend(
                    row.segments
                        .iter()
                        .filter(|line| view.intersects(line))
                        .copied(),
                );
                Frame {
                    node: Node::from(row),
                    segments,
                }
            })
    }

    /// Resolve on demand when clicked, not while painting each visible row.
    pub fn destination(&self, line: &Segment) -> Option<Destination<'_>> {
        let mut id = line.route;
        loop {
            match *self.0.routes.get(id)? {
                End::Node(row) => return Some(Destination::Row(row)),
                End::Pending => {
                    let lane = self.0.lanes.iter().find(|lane| lane.route == id)?;
                    return Some(Destination::Pending(&lane.target));
                }
                End::Join(route) => id = route,
            }
        }
    }

    /// A line after a join can be shared by multiple children. Report a
    /// source only on a route that belongs to one unambiguous child.
    pub fn origin(&self, line: &Segment) -> Option<usize> {
        let index = self
            .0
            .rows
            .partition_point(|row| row.parents.end <= line.route);
        self.0
            .rows
            .get(index)?
            .parents
            .contains(&line.route)
            .then_some(index)
    }

    pub fn storage(&self) -> Storage {
        self.0.storage()
    }
}

/// Counts backing slices, not allocator bookkeeping, commit objects or UI caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Storage {
    pub curves_and_explicit_lines: usize,
    pub vertical_runs: usize,
    pub row_and_line_bytes: usize,
    pub reserved_bytes: usize,
}

impl Graph {
    pub fn storage(&self) -> Storage {
        let mut payload = self.rows.len() * size_of::<Row>();
        let mut reserved = self.rows.capacity() * size_of::<Row>()
            + self.routes.capacity() * size_of::<End>()
            + self.lanes.capacity() * size_of::<Lane>()
            + self
                .lanes
                .iter()
                .map(|lane| lane.target.capacity())
                .sum::<usize>();
        let mut explicit = 0;
        let mut vertical = 0;
        if let Some(index) = &self.wide {
            reserved += index.reserved_bytes();
        }
        for row in &self.rows {
            explicit += row.segments.len();
            reserved += row.segments.capacity() * size_of::<Segment>();
        }
        payload += explicit * size_of::<Segment>();
        if let Some(runs) = &self.verticals {
            payload += runs.0.len() * size_of::<Vec<Run>>();
            reserved += runs.0.capacity() * size_of::<Vec<Run>>();
            for column in &runs.0 {
                vertical += column.len();
                reserved += column.capacity() * size_of::<Run>();
            }
            payload += vertical * size_of::<Run>();
        }
        Storage {
            curves_and_explicit_lines: explicit,
            vertical_runs: vertical,
            row_and_line_bytes: payload,
            reserved_bytes: reserved,
        }
    }
}
