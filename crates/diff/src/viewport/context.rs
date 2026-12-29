//! Folding is a projection over existing context. No manufactured source
//! lines, changed bytes or shifted patch indexes can enter a write selection.

use super::*;

#[derive(Debug)]
struct Region {
    header: usize,
    hidden: Range<usize>,
}

/// Candidate runs of untouched source in each Git hunk. A visible context
/// line remains at each end to orient the reader around the cut.
#[derive(Debug, Default)]
pub struct ContextIndex {
    regions: Vec<Region>,
    counts: Vec<(usize, usize)>,
}

#[derive(Debug, Default)]
pub struct ContextFolds {
    regions: Vec<Region>,
}

impl ContextIndex {
    pub fn build(doc: &DiffDocument, cancelled: impl Fn() -> bool) -> Option<Self> {
        let mut out = Self::default();
        for hunk in doc.hunks() {
            if cancelled() {
                return None;
            }
            let mut count = 0;
            let mut i = hunk.header + 1;
            while i < hunk.end {
                if i.is_multiple_of(1024) && cancelled() {
                    return None;
                }
                if doc.kind(i) != Some(LineKind::Context) {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < hunk.end && doc.kind(i) == Some(LineKind::Context) {
                    if i.is_multiple_of(1024) && cancelled() {
                        return None;
                    }
                    i += 1;
                }
                if i - start >= 5 {
                    count += i - start - 2;
                    out.regions.push(Region {
                        header: hunk.header,
                        hidden: start + 1..i - 1,
                    });
                }
            }
            if count > 0 {
                out.counts.push((hunk.header, count));
            }
        }
        Some(out)
    }

    pub fn hidden_count(&self, header: usize) -> usize {
        self.counts
            .binary_search_by_key(&header, |&(h, _)| h)
            .map_or(0, |i| self.counts[i].1)
    }

    /// Only known context ranges can be folded. Unknown, duplicate and
    /// unsorted hunk indexes cannot hide unrelated rows.
    pub fn select(&self, headers: &[usize]) -> ContextFolds {
        if headers.is_empty() {
            return ContextFolds::default();
        }
        let mut headers = headers.to_vec();
        headers.sort_unstable();
        headers.dedup();
        let regions = self
            .regions
            .iter()
            .filter(|r| headers.binary_search(&r.header).is_ok())
            .map(|r| Region {
                header: r.header,
                hidden: r.hidden.clone(),
            })
            .collect();
        ContextFolds { regions }
    }
}

impl ContextFolds {
    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// Returns the header to open and the number of context lines skipped
    /// immediately after the supplied source row.
    pub fn after(&self, index: usize) -> Option<(usize, usize)> {
        let start = index.checked_add(1)?;
        let item = self
            .regions
            .binary_search_by_key(&start, |r| r.hidden.start)
            .ok()?;
        let region = &self.regions[item];
        Some((region.header, region.hidden.len()))
    }

    pub fn enclosing_header(&self, index: usize) -> Option<usize> {
        let item = self.regions.partition_point(|r| r.hidden.end <= index);
        let group = self.regions.get(item)?;
        group.hidden.contains(&index).then_some(group.header)
    }
}
