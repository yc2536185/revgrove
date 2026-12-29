//! Compile once per request, then search each complete decoded row on the
//! worker. Never re-run a regex on a clipped row or on the UI thread.
use super::{Locations, Matches, SearchIndex, SearchMatch, SearchOptions, identifier, whole_word};
use crate::{DiffDocument, DiffEncoding, DiffLine};
use regex::RegexBuilder;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

const MAX_PATTERN_BYTES: usize = 16 * 1024;
const MAX_PROGRAM_BYTES: usize = 2 * 1024 * 1024;
pub(super) struct Limits {
    max_spans: usize,
    timeout: Duration,
}

pub(super) const LIMITS: Limits = Limits {
    max_spans: 4 * 1024 * 1024, // 32 MiB of exact match offsets
    timeout: Duration::from_secs(5),
};

/// A completed search with no navigable hits. OnlyEmpty is informational.
/// Cancellation is separate and never produces a replacement index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchIssue {
    Invalid(String),
    PatternTooLarge,
    IndexTooLarge,
    TimedOut,
    OnlyEmpty,
}

impl SearchIndex {
    pub(super) fn build_regex<'a>(
        doc: &DiffDocument,
        encoding: DiffEncoding,
        needle: &str,
        options: SearchOptions,
        cancelled: impl Fn() -> bool,
        line: impl Fn(usize) -> Option<DiffLine<'a>>,
        limits: Limits,
    ) -> Option<Self> {
        // Don't publish a partial result on failure, even with a row filter.
        let issue = |why| Self {
            encoding,
            matches: Matches::Issue(why),
            locations: Locations::default(),
        };
        if cancelled() {
            return None;
        }
        if needle.len() > MAX_PATTERN_BYTES {
            return Some(issue(SearchIssue::PatternTooLarge));
        }
        let built = RegexBuilder::new(needle)
            .case_insensitive(!options.case_sensitive)
            .size_limit(MAX_PROGRAM_BYTES)
            .dfa_size_limit(MAX_PROGRAM_BYTES)
            .build();
        if cancelled() {
            return None;
        }
        let re = match built {
            Ok(re) => re,
            Err(regex::Error::CompiledTooBig(_)) => {
                return Some(issue(SearchIssue::PatternTooLarge));
            }
            Err(error) => {
                // Exclude the echoed expression and caret diagram from UI hints.
                let description = error.to_string();
                let reason = description.lines().last().unwrap_or_default();
                return Some(issue(SearchIssue::Invalid(
                    reason.chars().take(160).collect(),
                )));
            }
        };
        let started = Instant::now();
        let mut locations = Locations::default();
        let mut spans = Vec::new();
        let mut saw_empty = false;
        let mut saw_text = false;
        for index in 0..doc.len() {
            if cancelled() {
                return None;
            }
            if options.changes_only && !doc.kind(index)?.is_change() {
                continue;
            }
            let row = line(index)?;
            let text = row.text.as_ref();
            let mut from = 0;
            let row_base = locations.count;
            loop {
                // find_at keeps ^, $, and word assertions relative to the
                // original line. A single call cannot be interrupted. Check
                // even a miss, and bound repeated greedy scans of long tails.
                let found = re.find_at(text, from);
                if cancelled() {
                    return None;
                }
                if started.elapsed() >= limits.timeout {
                    return Some(issue(SearchIssue::TimedOut));
                }
                let Some(m) = found else { break };
                saw_empty |= m.is_empty();
                saw_text |= !m.is_empty();
                if m.is_empty() {
                    // Empty matches have no glyph to highlight or text to copy.
                    if m.start() == text.len() {
                        break;
                    }
                    from = text.ceil_char_boundary(m.start() + 1);
                    continue;
                }
                if options.whole_word && !whole_word(text, &m.range()) {
                    // An overlapping candidate can still be a word. Skip
                    // impossible starts inside the identifier in one pass,
                    // instead of re-running a greedy regex at every scalar.
                    from = text.len();
                    for (step, (byte, c)) in text[m.start()..].char_indices().enumerate() {
                        if step.is_multiple_of(4096) && cancelled() {
                            return None;
                        }
                        if !identifier(c) {
                            from = m.start() + byte + c.len_utf8();
                            break;
                        }
                    }
                    continue;
                }
                if spans.len() == limits.max_spans || m.end() > u32::MAX as usize {
                    return Some(issue(SearchIssue::IndexTooLarge));
                }
                spans.push(m.start() as u32..m.end() as u32);
                locations.push(index, row_base, m.range());
                from = m.end();
            }
        }
        if saw_empty && !saw_text {
            return Some(issue(SearchIssue::OnlyEmpty));
        }
        Some(Self {
            encoding,
            matches: Matches::Regex(spans),
            locations,
        })
    }

    pub(super) fn regex_hit(
        &self,
        index: usize,
        text: &str,
        ordinal: usize,
    ) -> Option<SearchMatch> {
        let Matches::Regex(spans) = &self.matches else {
            return None;
        };
        let span = spans.get(ordinal)?;
        let range = span.start as usize..span.end as usize;
        text.get(range.clone())?;
        Some(SearchMatch {
            index,
            ordinal,
            range,
        })
    }
}
