//! A partial cache may answer only the leading candidates in search order.
//! Coordinates remain absolute, including UTF-16's even-byte constraint.
use super::STREAM_CHUNK;
use std::ops::Range;

/// Starts are in [scope.start, limit). The nearest candidate must be covered
/// in full. Clip only the far edge of the search, never the near edge.
pub(super) fn resident_span(
    scope: &Range<u64>,
    cursor: u64,
    length: usize,
    backward: bool,
    available: &Range<u64>,
) -> Option<Range<u64>> {
    let length = length as u64;
    let limit = scope.end - length + 1;
    let pivot = cursor.clamp(scope.start, limit);
    let span = if backward {
        let end = if pivot == scope.start {
            scope.end
        } else {
            pivot + (length - 1)
        };
        if end > available.end {
            return None;
        }
        scope
            .start
            .max(available.start)
            .max(end.saturating_sub(STREAM_CHUNK as u64))..end
    } else {
        let start = if pivot == limit { scope.start } else { pivot };
        if start < available.start {
            return None;
        }
        start
            ..scope
                .end
                .min(available.end)
                .min(start.saturating_add(STREAM_CHUNK as u64))
    };
    (span.end.saturating_sub(span.start) >= length).then_some(span)
}

/// Streaming KMP, preserving overlapping matches even when the caller skips
/// an unaligned match. The longest accepted needle is 4096 bytes.
pub(super) struct Kmp<'a> {
    needle: &'a [u8],
    prefix: Vec<usize>,
    matched: usize,
}

impl<'a> Kmp<'a> {
    pub(super) fn new(needle: &'a [u8]) -> Self {
        let mut prefix = vec![0; needle.len()];
        let mut n = 0;
        for i in 1..needle.len() {
            while n > 0 && needle[n] != needle[i] {
                n = prefix[n - 1];
            }
            if needle[n] == needle[i] {
                n += 1;
            }
            prefix[i] = n;
        }
        Self {
            needle,
            prefix,
            matched: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.matched = 0;
    }

    #[inline]
    pub(super) fn advance(&mut self, byte: u8) -> bool {
        while self.matched > 0 && self.needle[self.matched] != byte {
            self.matched = self.prefix[self.matched - 1];
        }
        if self.needle[self.matched] == byte {
            self.matched += 1;
        }
        if self.matched == self.needle.len() {
            self.matched = self.prefix[self.matched - 1];
            return true;
        }
        false
    }
}

pub(super) fn nearest(
    bytes: &[u8],
    at: u64,
    needle: &[u8],
    backward: bool,
    alignment: u64,
) -> Option<u64> {
    if backward {
        let reversed = needle.iter().rev().copied().collect::<Vec<_>>();
        let mut matcher = Kmp::new(&reversed);
        for (i, &b) in bytes.iter().enumerate().rev() {
            let start = at + i as u64;
            if matcher.advance(b) && start.is_multiple_of(alignment) {
                return Some(start);
            }
        }
    } else {
        let mut matcher = Kmp::new(needle);
        for (i, &b) in bytes.iter().enumerate() {
            if matcher.advance(b) {
                let start = at + (i + 1 - needle.len()) as u64;
                if start.is_multiple_of(alignment) {
                    return Some(start);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_hits_never_skip_a_nearer_candidate_or_wrap_past_an_unknown_start() {
        let data = b"zaaaa\x61\0b\0a\0b\0\x61\0";
        for needle in [
            b"aa".as_slice(),
            b"aaa",
            b"a\0b\0",
            b"\0b\0a",
            b"absent",
            b"z",
        ] {
            for alignment in [1u64, 2] {
                for skip in 0..3 {
                    let scope = skip..data.len() as u64;
                    let hits: Vec<_> = data
                        .windows(needle.len())
                        .enumerate()
                        .filter(|(_, b)| *b == needle)
                        .map(|(i, _)| i as u64)
                        .filter(|i| *i >= scope.start && i.is_multiple_of(alignment))
                        .collect();
                    for cursor in 0..=scope.end + 1 {
                        for backward in [false, true] {
                            let expected = if backward {
                                hits.iter()
                                    .rev()
                                    .find(|&&i| i < cursor)
                                    .or_else(|| hits.last())
                            } else {
                                hits.iter().find(|&&i| i >= cursor).or_else(|| hits.first())
                            }
                            .copied();
                            for start in 0..=scope.end {
                                for end in start..=scope.end {
                                    let Some(range) = resident_span(
                                        &scope,
                                        cursor,
                                        needle.len(),
                                        backward,
                                        &(start..end),
                                    ) else {
                                        continue;
                                    };
                                    assert!(start <= range.start && range.end <= end);
                                    let actual = nearest(
                                        &data[range.start as usize..range.end as usize],
                                        range.start,
                                        needle,
                                        backward,
                                        alignment,
                                    );
                                    assert_eq!(
                                        actual,
                                        expected.filter(|&hit| range.start <= hit
                                            && hit + needle.len() as u64 <= range.end)
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn partial_probes_are_bounded_even_at_the_largest_offsets() {
        for backward in [false, true] {
            let span = resident_span(
                &(0..u64::MAX),
                u64::MAX - 8192,
                4096,
                backward,
                &(0..u64::MAX),
            )
            .unwrap();
            assert!(span.end - span.start <= STREAM_CHUNK as u64);
            assert!(span.end - span.start >= 4096);
        }
    }
}
