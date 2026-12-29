//! Most rows on a wide graph leave all but one or two columns unchanged.
//! Index the next requested object, and finish straight runs only on a turn.
//! Collapsing columns, roots and octopus commits still use the reference layout.
use super::{End, Graph, Lane, Prefix, Row};
use std::{collections::HashMap, mem::size_of};

pub(super) const THRESHOLD: usize = 128;

#[derive(Debug)]
struct Slot {
    first: usize,
    shared: bool,
}

#[derive(Debug)]
pub(super) struct Frontier(HashMap<String, Slot>);

impl Frontier {
    fn add(&mut self, target: String, column: usize) {
        self.0
            .entry(target)
            .and_modify(|slot| {
                slot.first = slot.first.min(column);
                slot.shared = true;
            })
            .or_insert(Slot {
                first: column,
                shared: false,
            });
    }
    pub(super) fn reserved_bytes(&self) -> usize {
        size_of::<Self>()
            + self.0.capacity() * size_of::<(String, Slot)>()
            + self.0.keys().map(String::capacity).sum::<usize>()
    }
}

impl Graph {
    pub(super) fn finish_wide(&mut self, next: usize) {
        if self.wide.take().is_some() {
            let spans = self.verticals.as_mut().unwrap();
            for column in 0..self.lanes.len() {
                spans.close(column, next * 2);
            }
        }
    }

    pub(super) fn push_wide(
        &mut self,
        oid: &str,
        parents: &[String],
        is_merge: bool,
        prefix: &mut Prefix,
    ) -> bool {
        let row = prefix.rows + self.len();
        let spans = self.verticals.as_mut().unwrap();
        let mut index = self.wide.take().unwrap_or_else(|| {
            let mut map = Frontier(HashMap::with_capacity(self.lanes.len()));
            for (column, lane) in self.lanes.iter().enumerate() {
                map.add(lane.target.clone(), column);
                spans.open(column, row * 2, lane);
            }
            Box::new(map)
        });
        let active = index.0.remove_entry(oid);
        if active.as_ref().is_some_and(|(_, s)| s.shared) {
            // Several incoming lanes converge. Their order and colors are
            // maintained only by the ordinary compaction path.
            self.wide = Some(index);
            return false;
        }
        let first = prefix.routes + self.routes.len();
        let outgoing = first..first + parents.len();
        self.routes
            .resize(outgoing.end - prefix.routes, End::Pending);
        let (column, next_key) = if let Some((mut key, slot)) = active {
            let col = slot.first;
            let lane = &mut self.lanes[col];
            spans.close(col, row * 2 + 1);
            prefix.end(&mut self.routes, lane.route, End::Node(row));
            lane.target.clone_from(&parents[0]);
            lane.route = first;
            key.clone_from(&parents[0]);
            (col, key)
        } else {
            self.lanes.push(Lane {
                target: parents[0].clone(),
                color: self.palette.acquire(),
                route: first,
            });
            (self.lanes.len() - 1, parents[0].clone())
        };
        let color = self.lanes[column].color;
        spans.open(column, row * 2 + 1, &self.lanes[column]);
        index.add(next_key, column);
        let mut segments = Vec::new();
        if let Some(parent) = parents.get(1).filter(|p| **p != parents[0]) {
            let existing = index.0.get(parent.as_str()).map(|s| s.first);
            let line = self.link_parent(column, parent, first + 1, existing, prefix);
            let to = line.x2;
            let spans = self.verticals.as_mut().unwrap();
            if existing.is_some() {
                spans.close(to, row * 2 + 2);
            } else {
                index.add(parent.clone(), to);
            }
            spans.open(to, row * 2 + 2, &self.lanes[to]);
            segments.push(line);
        }
        let width = self.lanes.len();
        self.width = self.width.max(width);
        self.rows.push(Row {
            column,
            color,
            width,
            is_merge,
            segments,
            parents: outgoing,
        });
        self.wide = Some(index);
        true
    }
}
