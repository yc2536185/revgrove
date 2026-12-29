//! Compare the union of actual source pixels aligned at the top left.
//! The mask may be smaller than the union, the counts never are.

type Size = (u32, u32);

/// Inverse of the integer mapping in compare. A source pixel belongs to one
/// mask cell. The half-open rectangle can include absent pixels at the corner
/// of a tall-vs-wide union, which must not contribute to the reported totals.
pub(super) fn footprint(plane: Size, mask: Size, at: Size) -> Option<[std::ops::Range<u32>; 2]> {
    let axis = |extent: u32, small: u32, point: u32| {
        if point >= extent || extent > 8192 || small == 0 || small > extent {
            return None;
        }
        let cell = point * small / extent;
        Some((cell * extent).div_ceil(small)..((cell + 1) * extent).div_ceil(small))
    };
    Some([axis(plane.0, mask.0, at.0)?, axis(plane.1, mask.1, at.1)?])
}
pub(crate) const EQUAL: [u8; 4] = [42, 51, 66, 255];
pub(crate) const ADDED: [u8; 4] = [46, 187, 127, 255];
pub(crate) const DELETED: [u8; 4] = [222, 79, 99, 255];
pub(crate) const MODIFIED: [u8; 4] = [247, 161, 55, 255];
pub(crate) const ALPHA: [u8; 4] = [163, 118, 240, 255];

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Counts {
    pub changed: u64,
    pub total: u64,
    pub added: u64,
    pub removed: u64,
    pub alpha_only: u64,
}

fn shape((w, h): Size, len: usize) -> bool {
    w > 0 && h > 0 && w <= 8192 && h <= 8192 && len == 4 * w as usize * h as usize
}

/// Each side is at most the decoded pixel limit. Do not scan the empty
/// lower-right corner of a tall-vs-wide comparison. A reduced mask gives
/// priority to changes over equal pixels, even if only one pixel differs.
pub(crate) fn compare(
    (left, a): (Size, &[u8]),
    (right, b): (Size, &[u8]),
    (mask, bytes): (Size, &mut [u8]),
    cancelled: impl Fn() -> bool,
) -> Option<Counts> {
    if !shape(left, a.len()) || !shape(right, b.len()) || !shape(mask, bytes.len()) {
        return None;
    }
    let a = a.as_chunks::<4>().0;
    let b = b.as_chunks::<4>().0;
    let out = bytes.as_chunks_mut::<4>().0;
    let w = left.0.max(right.0);
    let h = left.1.max(right.1);
    if mask.0 > w || mask.1 > h {
        return None;
    }
    let mut stats = Counts::default();
    for y in 0..h {
        if y.is_multiple_of(16) && cancelled() {
            return None;
        }
        let old = if y < left.1 { left.0 } else { 0 };
        let new = if y < right.1 { right.0 } else { 0 };
        let end = old.max(new);
        let row = y * mask.1 / h * mask.0;
        stats.total += u64::from(end);
        for x in 0..end {
            let ink = if x >= old {
                stats.added += 1;
                ADDED
            } else if x >= new {
                stats.removed += 1;
                DELETED
            } else {
                let p = a[(y * old + x) as usize];
                let q = b[(y * new + x) as usize];
                if p == q {
                    EQUAL
                } else if p[..3] == q[..3] {
                    stats.alpha_only += 1;
                    ALPHA
                } else {
                    MODIFIED
                }
            };
            stats.changed += u64::from(ink != EQUAL);
            let dest = &mut out[(row + x * mask.0 / w) as usize];
            if dest[3] == 0 || *dest == EQUAL {
                *dest = ink;
            } else if *dest != ink && ink != EQUAL {
                *dest = MODIFIED;
            }
        }
    }
    Some(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_cell_bounds_match_every_source_pixel_even_at_uneven_edges() {
        for (size, small) in [(8192, 1536), (4096, 1536), (1025, 192), (1, 1)] {
            for x in 0..size {
                let [range, _] = footprint((size, 1), (small, 1), (x, 0)).unwrap();
                assert!(range.contains(&x));
                assert!(range.len() <= 7);
                for p in range {
                    assert_eq!(p * small / size, x * small / size);
                }
            }
        }
        assert!(footprint((1, 1), (1, 1), (1, 0)).is_none());
        assert!(footprint((1, 1), (0, 1), (0, 0)).is_none());
    }

    #[test]
    fn mixed_dimensions_count_only_real_pixels_and_distinguish_alpha() {
        let mut a = vec![0; 4 * 2 * 5];
        let mut b = vec![0; 4 * 3 * 2];
        a[0] = 17;
        b[7] = 7;
        let mut out = vec![0; 4 * 3 * 5];
        let stats = compare(((2, 5), &a), ((3, 2), &b), ((3, 5), &mut out), || false).unwrap();
        assert_eq!(
            stats,
            Counts {
                total: 12,
                changed: 10,
                added: 2,
                removed: 6,
                alpha_only: 1
            }
        );
        let mask = out.as_chunks::<4>().0;
        assert_eq!(mask[0], MODIFIED);
        assert_eq!(mask[1], ALPHA);
        assert_eq!(mask[2], ADDED);
        assert_eq!(mask[3], EQUAL);
        assert_eq!(mask[6], DELETED);
        assert_eq!(mask[14], [0; 4]);
    }
    #[test]
    fn one_changed_pixel_survives_reduction_and_transparent_rgb_is_not_lost() {
        let a = vec![0; 8192 * 4];
        let mut b = a.clone();
        b[4] = 1;
        let mut out = vec![0; 64 * 4];
        let counts = compare(
            ((8192, 1), &a),
            ((8192, 1), &b),
            ((64, 1), &mut out),
            || false,
        )
        .unwrap();
        assert_eq!((counts.changed, counts.total), (1, 8192));
        assert_eq!(&out[..4], &MODIFIED);
        assert_eq!(&out[4..8], &EQUAL);
        assert!(
            compare(
                ((8192, 1), &a),
                ((8192, 1), &b),
                ((64, 1), &mut out),
                || true
            )
            .is_none()
        );
    }
    #[test]
    fn skinny_cross_comparison_is_bounded_and_invalid_lengths_are_rejected() {
        let pixels = vec![0; 8192 * 4];
        let mut out = vec![0; 64 * 64 * 4];
        let c = compare(
            ((1, 8192), &pixels),
            ((8192, 1), &pixels),
            ((64, 64), &mut out),
            || false,
        )
        .unwrap();
        assert_eq!((c.total, c.changed), (16383, 16382));
        assert!(
            compare(
                ((1, 1), &pixels),
                ((1, 1), &pixels),
                ((64, 64), &mut out),
                || false
            )
            .is_none()
        );
    }
}
