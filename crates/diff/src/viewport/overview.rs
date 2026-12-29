//! A fixed-resolution change map. Build on the same worker as the row
//! projection. Painting and clicking touch at most MAX_SLOTS per lane,
//! regardless of the number or size of visible source lines.

use super::*;

const MAX_SLOTS: usize = 2048;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapKind {
    Deletion,
    Addition,
    Match,
}

#[derive(Debug, Default)]
struct Lane {
    /// First real visual row associated with each occupied bucket.
    samples: Vec<usize>,
    bands: Vec<Range<usize>>,
}
impl Lane {
    fn new(n: usize) -> Self {
        Self {
            samples: vec![usize::MAX; n],
            bands: vec![],
        }
    }

    fn mark(&mut self, rows: usize, range: Range<usize>) {
        if range.is_empty() || range.end > rows {
            return;
        }
        let slots = self.samples.len();
        let first = bucket(range.start, slots, rows);
        let last = bucket(range.end - 1, slots, rows);
        for (i, sample) in self
            .samples
            .iter_mut()
            .enumerate()
            .take(last + 1)
            .skip(first)
        {
            if *sample == usize::MAX {
                // Preserve a real row even if multiple edits map to one pixel.
                let top = (i as u64 * rows as u64).div_ceil(slots as u64) as usize;
                *sample = top.max(range.start).min(range.end - 1);
            }
        }
    }
    fn finish(&mut self) {
        for (i, &sample) in self.samples.iter().enumerate() {
            if sample == usize::MAX {
                continue;
            }
            if let Some(prev) = self.bands.last_mut()
                && prev.end == i
            {
                prev.end += 1;
            } else {
                self.bands.push(i..i + 1);
            }
        }
    }
}

fn bucket(index: usize, slots: usize, count: usize) -> usize {
    ((index as u64 * slots as u64) / (count.max(1) as u64)) as usize
}

#[derive(Debug)]
pub struct ChangeMap {
    rows: usize,
    lanes: [Lane; 3],
}

impl ChangeMap {
    /// Read only line kinds, sparse wrap references and search checkpoints.
    /// No decoded text, syntax lookup or individual GPUI row is required.
    pub fn build(
        doc: &DiffDocument,
        rows: &ViewRows,
        hits: Option<&SearchIndex>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        if cancelled() {
            return None;
        }
        let count = rows.len();
        let slots = count.min(MAX_SLOTS);
        let mut map = Self {
            rows: count,
            lanes: std::array::from_fn(|_| Lane::new(slots)),
        };
        if slots == 0 {
            return Some(map);
        }
        let logical_count = rows.filtered.as_ref().map_or_else(
            || {
                if rows.unified {
                    doc.len()
                } else {
                    doc.split_len()
                }
            },
            Vec::len,
        );
        let mut wraps = rows.wraps.iter().peekable();
        let mut visual = 0;
        for ordinal in 0..logical_count {
            if ordinal.is_multiple_of(1024) && cancelled() {
                return None;
            }
            let logical = rows.filtered.as_ref().map_or(ordinal, |f| f[ordinal]);
            let wrap = if wraps.peek().is_some_and(|w| w.ordinal == ordinal) {
                wraps.next()
            } else {
                None
            };
            let start = visual;
            visual += 1 + wrap.map_or(0, Wrap::extra);
            if start < rows.hidden {
                continue;
            }
            let first = start - rows.hidden;
            let ids = if rows.unified {
                [Some(logical), None]
            } else {
                doc.split_indices(logical)?
            };
            for (side, index) in ids.into_iter().enumerate() {
                let Some(index) = index else {
                    continue;
                };
                let lane = match doc.kind(index)? {
                    LineKind::Addition => MapKind::Addition,
                    LineKind::Deletion => MapKind::Deletion,
                    _ => continue,
                };
                let end = first + 1 + wrap.map_or(0, |w| w.breaks[side].len());
                map.lanes[lane as usize].mark(count, first..end);
            }
        }
        if let Some(hits) = hits {
            for (n, (index, bytes)) in hits.groups().enumerate() {
                if n.is_multiple_of(1024) && cancelled() {
                    return None;
                }
                let axis = |byte| rows.locate(doc, TextPoint { index, byte });
                let Some(first) = axis(bytes.start) else {
                    continue;
                };
                // A checkpoint describes at most 64 nearby matches. When a
                // dense group wraps, tint its span rather than scanning the
                // source again to resolve each individual occurrence.
                let last = if rows.wraps.is_empty() {
                    first
                } else {
                    axis(bytes.end - 1).unwrap_or(first)
                };
                map.lanes[MapKind::Match as usize].mark(count, first..last + 1);
            }
        }
        for lane in &mut map.lanes {
            lane.finish();
        }
        Some(map)
    }

    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn slots(&self) -> usize {
        self.lanes[0].samples.len()
    }
    pub fn bands(&self, kind: MapKind) -> &[Range<usize>] {
        &self.lanes[kind as usize].bands
    }

    /// Translate a position on the rail into a zero-based visual row.
    /// A click near a thin marker lands on real content in that lane.
    /// During dragging pass None for smooth proportional movement.
    pub fn target(&self, ratio: f32, snap: Option<(MapKind, f32)>) -> Option<usize> {
        if self.rows == 0 || !ratio.is_finite() {
            return None;
        }
        let ratio = ratio.clamp(0., 1.);
        let row = ((ratio as f64 * self.rows as f64) as usize).min(self.rows - 1);
        if let Some((kind, radius)) = snap {
            let slot = bucket(row, self.slots(), self.rows);
            let tolerance = (radius.clamp(0., 1.) * self.slots() as f32).ceil() as usize;
            let lane = &self.lanes[kind as usize];
            for step in 0..=tolerance {
                for i in [slot.checked_add(step), slot.checked_sub(step)]
                    .into_iter()
                    .flatten()
                {
                    if let Some(&at) = lane.samples.get(i)
                        && at != usize::MAX
                    {
                        return Some(at);
                    }
                }
            }
        }
        Some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SearchOptions;

    #[test]
    fn split_wrap_keeps_padding_out_of_the_deleted_lane() {
        let doc = DiffDocument::parse(b"@@ -1,2 +1,2 @@\n-X\n+abcdefghij\n stop\n".to_vec());
        let metrics = TextMetrics::build(&doc, DiffEncoding::Utf8, || false).unwrap();
        let hits = SearchIndex::build(
            &doc,
            DiffEncoding::Utf8,
            "ij",
            SearchOptions::default(),
            || false,
        )
        .unwrap();
        let rows = ViewRows::build(&doc, &metrics, false, Some(4), None, || false).unwrap();
        let first = rows.locate(&doc, TextPoint { index: 1, byte: 0 }).unwrap();
        let map = ChangeMap::build(&doc, &rows, Some(&hits), || false).unwrap();
        assert_eq!(
            map.bands(MapKind::Deletion),
            std::slice::from_ref(&(first..first + 1))
        );
        assert_eq!(
            map.bands(MapKind::Addition),
            std::slice::from_ref(&(first..first + 3))
        );
        assert_eq!(
            map.bands(MapKind::Match),
            std::slice::from_ref(&(first + 2..first + 3))
        );
        let filtered = ViewRows::build(&doc, &metrics, true, None, Some(&hits), || false).unwrap();
        let map = ChangeMap::build(&doc, &filtered, Some(&hits), || false).unwrap();
        assert_eq!(map.rows(), 1);
        assert!(map.bands(MapKind::Deletion).is_empty());
        assert_eq!(map.bands(MapKind::Match), std::slice::from_ref(&(0..1)));
    }

    #[test]
    fn large_sparse_map_is_bounded_and_clicks_snap_to_real_rows() {
        let doc = DiffDocument::parse(
            format!(
                "@@ -1,100001 +1,100001 @@\n{}-X\n+Y\n{}",
                " a\n".repeat(78000),
                " b\n".repeat(22000)
            )
            .into_bytes(),
        );
        let rows = ViewRows::plain(&doc, false);
        assert!(ChangeMap::build(&doc, &rows, None, || true).is_none());
        let map = ChangeMap::build(&doc, &rows, None, || false).unwrap();
        assert_eq!(map.slots(), MAX_SLOTS);
        assert_eq!(
            map.target(0.78, Some((MapKind::Addition, 0.002))),
            Some(78001)
        );
        assert_eq!(map.target(1.3, None), Some(rows.len() - 1));
        assert_eq!(map.target(-1., None), Some(0));
        assert_eq!(map.target(f32::NAN, None), None);
        let map = ChangeMap::build(&DiffDocument::default(), &ViewRows::default(), None, || {
            false
        })
        .unwrap();
        assert_eq!(map.target(0.4, None), None);
    }
}
