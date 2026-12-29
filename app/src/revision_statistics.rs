//! Charts and their drill-down lists share one immutable sample. Re-bucketing
//! or choosing an author never has to walk the repository again.
use super::*;
use chrono::{Datelike, NaiveDate, Utc};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Period {
    #[default]
    Months,
    Weeks,
    ThisMonth,
    ThisWeek,
}

impl Period {
    fn bucket(self, day: NaiveDate, today: NaiveDate) -> Option<NaiveDate> {
        match self {
            Self::Months => day.with_day(1),
            Self::Weeks => day.checked_sub_days(chrono::Days::new(
                day.weekday().num_days_from_monday().into(),
            )),
            Self::ThisMonth => {
                (day.year() == today.year() && day.month() == today.month()).then_some(day)
            }
            Self::ThisWeek => (day.iso_week() == today.iso_week()).then_some(day),
        }
    }
    fn label(self, day: NaiveDate) -> String {
        match self {
            Self::Months => day.format("%Y-%m"),
            Self::Weeks => day.format("%G-W%V"),
            _ => day.format("%Y-%m-%d"),
        }
        .to_string()
    }
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Months => "months",
            Self::Weeks => "weeks",
            Self::ThisMonth => "month",
            Self::ThisWeek => "week",
        }
    }
}

pub(super) struct Bucket {
    pub(super) label: String,
    pub(super) rows: Vec<usize>,
}

#[derive(Default)]
pub(super) struct Chart {
    pub(super) author: Option<usize>,
    // Stable sample author IDs ordered by counts within the current period.
    // Selecting one narrows only the plotted rows, never the other choices.
    pub(super) author_order: Vec<usize>,
    pub(super) author_counts: Vec<usize>,
    pub(super) bars: Vec<Bucket>,
    pub(super) authors: usize,
    pub(super) days: usize,
    pub(super) count: usize,
    pub(super) merges: usize,
}

impl Chart {
    pub(super) fn build(
        stats: &HistoryStats,
        period: Period,
        author: Option<usize>,
        token: &CancelToken,
    ) -> Self {
        Self::at(stats, period, author, Utc::now().date_naive(), token)
    }

    fn at(
        stats: &HistoryStats,
        period: Period,
        author: Option<usize>,
        today: NaiveDate,
        token: &CancelToken,
    ) -> Self {
        let mut result = Self {
            author,
            author_counts: vec![0; stats.authors.len()],
            ..Self::default()
        };
        let mut buckets = BTreeMap::<NaiveDate, Vec<usize>>::new();
        let mut days = HashSet::new();
        let mut authors = HashSet::new();
        for (index, item) in stats.records.iter().enumerate() {
            if token.is_cancelled() {
                return Self::default();
            }
            let Some(at) = chrono::DateTime::from_timestamp(item.timestamp, 0) else {
                continue;
            };
            let day = at.date_naive();
            let Some(key) = period.bucket(day, today) else {
                continue;
            };
            result.author_counts[item.author] += 1;
            if author.is_some_and(|i| i != item.author) {
                continue;
            }
            buckets.entry(key).or_default().push(index);
            days.insert(day);
            authors.insert(item.author);
            result.count += 1;
            result.merges += usize::from(item.merge);
        }
        result.authors = authors.len();
        let counts = &result.author_counts;
        result.author_order = (0..counts.len()).filter(|&i| counts[i] > 0).collect();
        result.author_order.sort_unstable_by(|&i, &j| {
            counts[j]
                .cmp(&counts[i])
                .then_with(|| stats.authors[i].name.cmp(&stats.authors[j].name))
                .then_with(|| stats.authors[i].email.cmp(&stats.authors[j].email))
                .then_with(|| i.cmp(&j))
        });
        result.days = days.len();
        let limit = if matches!(period, Period::Months | Period::Weeks) {
            12
        } else {
            31
        };
        result.bars = buckets
            .into_iter()
            .rev()
            .take(limit)
            .map(|(day, rows)| Bucket {
                label: period.label(day),
                rows,
            })
            .collect();
        result
    }
}

pub(super) struct Dashboard {
    pub(super) picker: Option<history::ReferencePicker>,
    pub(super) branch: Option<(String, String)>,
    pub(super) scope: HistoryScope,
    pub(super) inherited: Option<(HistoryScope, &'static str)>,
    pub(super) period: Period,
    pub(super) field: Option<Entity<TextInput>>,
    pub(super) path: Option<PathBuf>,
    pub(super) chart: Chart,
    pub(super) detail: Option<usize>,
}

impl Dashboard {
    pub(super) fn new(
        page: Page,
        scope: HistoryScope,
        id: Option<&str>,
        cx: &mut Context<Shell>,
    ) -> Self {
        let inherited = match scope {
            HistoryScope::References { .. } | HistoryScope::Tip(_) => Some((scope, "历史范围")),
            _ => id.map(|id| (HistoryScope::Tip(id.to_owned()), "所选提交")),
        };
        Self {
            picker: None,
            branch: None,
            scope: HistoryScope::Current,
            inherited,
            period: Period::default(),
            field: (page == Page::Stats).then(|| TextInput::create("相对目录或文件路径", cx)),
            path: None,
            chart: Chart::default(),
            detail: None,
        }
    }

    pub(super) fn clear_chart(&mut self) {
        self.chart = Chart::default();
        self.detail = None;
    }
    pub(super) fn bucket(&self) -> Option<&Bucket> {
        self.chart.bars.get(self.detail?)
    }
    pub(super) fn trace(&self, stats: &HistoryStats) -> Option<serde_json::Value> {
        self.field.as_ref()?;
        let bucket = self.bucket();
        Some(serde_json::json!({
            "period":self.period.key(),"path":self.path.is_some(),
            "branch_tip": self.branch.as_ref().map(|(_,oid)|oid),
            "author":self.chart.author,"bars":self.chart.bars.len(),"total":self.chart.count,
            "display_counts":self.chart.author_order.iter().take(12).map(|&i|self.chart.author_counts[i]).collect::<Vec<_>>(),
            "rows":bucket.map(|g|g.rows.len()),
            "first":bucket.and_then(|g|g.rows.first()).and_then(|&i|stats.records.get(i)).map(|r|&r.oid),
        }))
    }
}

impl Shell {
    pub(crate) fn stats_ref_slot(&mut self) -> Option<&mut Option<history::ReferencePicker>> {
        let id = self.tabs.get(self.active)?.id;
        let b = self
            .revisions
            .as_mut()
            .filter(|b| b.tab == id && b.page == Page::Stats)?;
        Some(&mut b.report.picker)
    }

    pub(crate) fn close_stats_refs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.stats_ref_slot() {
            *picker = None;
            self.focus.focus(w, cx);
            cx.notify();
        }
    }

    pub(crate) fn select_stats_ref(
        &mut self,
        name: String,
        oid: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(slot) = self.stats_ref_slot() else {
            return;
        };
        if slot.take().is_none() {
            return;
        }
        if let Some(b) = self.revisions.as_mut() {
            b.report.scope = HistoryScope::Tip(oid.clone());
            b.report.branch = Some((name, oid));
            self.focus.focus(w, cx);
            self.reload_revision(cx);
        }
    }

    pub(super) fn rechart(
        &mut self,
        period: Period,
        author: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let Some(b) = self
            .revisions
            .as_mut()
            .filter(|b| b.page == Page::Stats && !b.loading && b.error.is_empty())
        else {
            return;
        };
        let author = if b.report.period == period {
            author
        } else {
            None
        };
        b.report.period = period;
        let query = Query::Report(b.stats.clone(), period, author);
        self.query_revision(query, cx);
    }

    pub(super) fn change_stats_scope(&mut self, scope: HistoryScope, cx: &mut Context<Self>) {
        if let Some(b) = self.revisions.as_mut().filter(|b| {
            b.page == Page::Stats && (b.report.scope != scope || b.report.branch.is_some())
        }) {
            b.report.branch = None;
            b.report.scope = scope;
            self.reload_revision(cx);
        }
    }

    pub(super) fn apply_stats_path(&mut self, clear: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.revisions.as_mut().filter(|b| b.page == Page::Stats) else {
            return;
        };
        let Some(field) = &b.report.field else { return };
        if field.read(cx).is_composing() {
            return;
        }
        if clear {
            field.update(cx, |f, c| f.reset(w, c));
        }
        let path = field.read(cx).content.as_ref();
        b.report.path = (!path.is_empty()).then(|| PathBuf::from(path));
        self.focus.focus(w, cx);
        self.reload_revision(cx);
    }

    pub(super) fn drill_stats(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(b) = self
            .revisions
            .as_mut()
            .filter(|b| b.page == Page::Stats && !b.loading)
        else {
            return;
        };
        if index.is_some_and(|i| i >= b.report.chart.bars.len()) {
            return;
        }
        b.report.detail = index;
        b.content = UniformListScrollHandle::new();
        b.observe(if index.is_some() {
            "stats-drill"
        } else {
            "stats-overview"
        });
        cx.notify();
    }

    pub(super) fn stats_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(b) = self.revisions.as_ref() else {
            return false;
        };
        if b.report.picker.is_some() {
            self.history_ref_key(e, w, cx);
            return true;
        }
        if let Some(field) = &b.report.field
            && field.focus_handle(cx).is_focused(w)
        {
            if field.read(cx).is_composing() {
                return true;
            }
            match e.keystroke.key.as_str() {
                "enter" => self.apply_stats_path(false, w, cx),
                "escape" => {
                    self.focus.focus(w, cx);
                    cx.notify();
                }
                _ => {}
            }
            return true;
        }
        if b.report.detail.is_some() && e.keystroke.key == "escape" {
            self.drill_stats(None, cx);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{CancelToken, Chart, HistoryStats, NaiveDate, Period};
    use revgrove_git::{ActivityRecord, AuthorStat};

    fn sample(days: &[i64]) -> HistoryStats {
        HistoryStats {
            authors: (0..2)
                .map(|i| AuthorStat {
                    name: format!("author {i}"),
                    email: format!("u{i}@example.invalid"),
                    commits: 0,
                    merges: 0,
                    latest: 0,
                })
                .collect(),
            records: days
                .iter()
                .enumerate()
                .map(|(i, d)| ActivityRecord {
                    oid: format!("{i:040x}"),
                    subject: String::new(),
                    author: i % 2,
                    timestamp: d * 86400,
                    merge: i == 0,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn statistics_group_by_utc_month_and_keep_the_latest_twelve_active_months() {
        let stats = sample(&[0, 0, 1, 1, 31, 31]);
        let cancel = CancelToken::new();
        let chart = Chart::build(&stats, Period::Months, None, &cancel);
        assert_eq!(
            chart
                .bars
                .iter()
                .map(|b| (b.label.as_str(), b.rows.len()))
                .collect::<Vec<_>>(),
            [("1970-02", 2), ("1970-01", 4)]
        );
        let many = sample(&(1..=14).map(|i| 365 * i).collect::<Vec<_>>());
        assert_eq!(
            Chart::build(&many, Period::Months, None, &cancel)
                .bars
                .len(),
            12
        );
    }

    #[test]
    fn period_author_order_tracks_counts_without_reindexing_drill_down_rows() {
        let stats = sample(&[0, 30, 1, 29, 28, 28]);
        let today = NaiveDate::from_ymd_opt(1970, 1, 31).unwrap();
        let token = CancelToken::new();
        let chart = Chart::at(&stats, Period::ThisWeek, None, today, &token);
        assert_eq!(chart.author_order, [1, 0]);
        assert_eq!(chart.author_counts, [1, 3]);
        let selected = Chart::at(&stats, Period::ThisWeek, Some(1), today, &token);
        assert_eq!(selected.author_order, chart.author_order);
        assert_eq!(selected.count, 3);
        assert_eq!(
            selected
                .bars
                .iter()
                .flat_map(|b| b.rows.iter().copied())
                .collect::<Vec<_>>(),
            [1, 3, 5]
        );
        let none = Chart::at(
            &stats,
            Period::ThisMonth,
            None,
            NaiveDate::from_ymd_opt(1970, 2, 1).unwrap(),
            &token,
        );
        assert!(none.author_order.is_empty());
    }
    #[test]
    fn week_starts_monday_and_author_filters_retain_original_order_across_years() {
        let today = NaiveDate::from_ymd_opt(2021, 1, 1).unwrap();
        let base = today
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp()
            .div_euclid(86400);
        let stats = sample(&[base, base + 3, base - 4, base - 5, base + 2]);
        let cancel = CancelToken::new();
        let week = Chart::at(&stats, Period::ThisWeek, None, today, &cancel);
        assert_eq!((week.count, week.authors, week.merges), (3, 1, 1));
        let month = Chart::at(&stats, Period::ThisMonth, None, today, &cancel);
        assert_eq!(month.count, 3);
        let by_author = Chart::at(&stats, Period::Weeks, Some(0), today, &cancel);
        assert_eq!(by_author.bars[0].label, "2020-W53");
        assert_eq!(by_author.bars[0].rows, [0, 2, 4]);
        cancel.cancel();
        assert_eq!(Chart::build(&stats, Period::Months, None, &cancel).count, 0);
    }
}
