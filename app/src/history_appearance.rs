//! Keep display rules separate from graph identity and Git filtering.
use super::{Columns, Ref};
use chrono::{DateTime, Local};
use revgrove_git::RefKind;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

#[derive(Default)]
pub(super) struct Pairing {
    generation: Weak<Vec<Ref>>,
    by_commit: HashMap<String, Vec<(String, String)>>,
}
impl Pairing {
    /// Only index a remote-tracking branch when a unique short name really
    /// exists at the same object. A slash in a local branch is not a remote.
    pub(super) fn update(&mut self, refs: &Arc<Vec<Ref>>, enabled: bool) {
        if !enabled {
            if self.generation.strong_count() > 0 || !self.by_commit.is_empty() {
                *self = Self::default()
            }
            return;
        }
        let weak = Arc::downgrade(refs);
        if self.generation.ptr_eq(&weak) {
            return;
        }
        self.generation = weak;
        self.by_commit.clear();
        let locals: HashMap<_, _> = refs
            .iter()
            .filter(|r| r.kind == RefKind::Local)
            .map(|r| (r.name.as_str(), r.id.as_str()))
            .collect();
        for r in refs
            .iter()
            .filter(|r| r.kind == RefKind::Remote && !locals.contains_key(r.name.as_str()))
        {
            let mut names = r
                .name
                .match_indices('/')
                .map(|(i, _)| &r.name[i + 1..])
                .filter(|n| locals.get(n).is_some_and(|oid| *oid == r.id));
            if let Some(branch) = names.next()
                && names.next().is_none()
            {
                self.by_commit
                    .entry(r.id.clone())
                    .or_default()
                    .push((branch.to_owned(), r.name.clone()));
            }
        }
    }
    pub(super) fn badges<'a>(
        &'a self,
        oid: &str,
        labels: &'a [String],
        cols: Columns,
        limit: usize,
    ) -> Vec<Badge<'a>> {
        let mut aliases = HashMap::<&str, Vec<&str>>::new();
        let mut hidden = HashSet::new();
        if cols.compact_branches
            && let Some(pairs) = self.by_commit.get(oid)
        {
            let shown: HashSet<_> = labels
                .iter()
                .map(|s| s.strip_prefix("HEAD -> ").unwrap_or(s))
                .collect();
            for (branch, remote) in pairs {
                if shown.contains(branch.as_str()) && shown.contains(remote.as_str()) {
                    aliases
                        .entry(branch)
                        .or_default()
                        .push(&remote[..remote.len() - branch.len() - 1]);
                    hidden.insert(remote.as_str());
                }
            }
        }
        let mut visible = Vec::with_capacity(limit + 1);
        let mut more = 0;
        for name in labels {
            if (cols.hide_tags && name.starts_with("tag: ")) || hidden.contains(name.as_str()) {
                continue;
            }
            if visible.len() >= limit {
                more += 1;
                continue;
            }
            let local = name.strip_prefix("HEAD -> ").unwrap_or(name);
            visible.push(Badge::Name(name, aliases.remove(local).unwrap_or_default()));
        }
        if more > 0 {
            visible.push(Badge::More(more))
        }
        visible
    }
}
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Badge<'a> {
    Name(&'a str, Vec<&'a str>),
    More(usize),
}

const FORMATS: [&str; 11] = [
    "%Y-%m-%d",
    "%Y/%m/%d",
    "%Y.%m.%d",
    "%m/%d/%Y",
    "%m.%d.%Y",
    "%m-%d-%Y",
    "%d/%m/%Y",
    "%d.%m.%Y",
    "%d-%m-%Y",
    "%b %-d %Y",
    "%-d %b %Y",
];
fn relative(now: i64, stamp: i64) -> String {
    let delta = now.abs_diff(stamp);
    let suffix = if now >= stamp { "前" } else { "后" };
    let (unit, divisor) = match delta {
        ..60 => return "刚刚".into(),
        60..3600 => ("分钟", 60),
        3600..86400 => ("小时", 3600),
        86400..2592000 => ("天", 86400),
        2592000..31536000 => ("个月", 2592000),
        _ => ("年", 31536000),
    };
    format!("{} {unit}{suffix}", delta / divisor)
}
impl Columns {
    fn date_pattern(self) -> &'static str {
        FORMATS
            .get(usize::from(self.date_format))
            .copied()
            .unwrap_or(FORMATS[0])
    }
    pub(crate) fn date_example(index: u8) -> String {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 25)
            .unwrap()
            .format(
                Self {
                    date_format: index,
                    ..Self::default()
                }
                .date_pattern(),
            )
            .to_string()
    }
    fn clock(self, seconds: bool) -> &'static str {
        match (self.clock12, seconds) {
            (true, true) => "%I:%M:%S %p",
            (true, false) => "%I:%M %p",
            (false, true) => "%H:%M:%S",
            (false, false) => "%H:%M",
        }
    }
    pub(crate) fn person_date(self, iso: &str) -> String {
        DateTime::parse_from_rfc3339(iso)
            .map(|time| {
                format!(
                    "{}  {}  {}",
                    time.format(self.date_pattern()),
                    time.format(self.clock(true)),
                    time.format("%:z")
                )
            })
            .unwrap_or_else(|_| iso.replace('T', " "))
    }
    pub(super) fn display_time(self, timestamp: i64, role: &str) -> (String, String) {
        let Some(when) = DateTime::from_timestamp(timestamp, 0).map(|v| v.with_timezone(&Local))
        else {
            return Default::default();
        };
        let date = when.format(self.date_pattern()).to_string();
        let label = match self.date_mode {
            1 => format!("{}  {}", date, when.format(self.clock(false))),
            2 => relative(chrono::Utc::now().timestamp(), timestamp),
            _ => date.clone(),
        };
        let full = format!(
            "{role}  {}  {}  {}",
            date,
            when.format(self.clock(true)),
            when.format("%:z")
        );
        (label, full)
    }
    pub(super) fn date_width(self) -> f32 {
        let text = if self.date_format == 9 || self.date_format == 10 {
            14.
        } else {
            0.
        };
        match self.date_mode {
            1 => {
                if self.clock12 {
                    157. + text
                } else {
                    133. + text
                }
            }
            2 => 94.,
            _ => 86. + text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_require_two_visible_refs_at_one_commit_and_no_ambiguity() {
        let make = |name: &str, kind, id: &str| Ref {
            name: name.into(),
            full_name: String::new(),
            kind,
            id: id.into(),
            current: false,
            upstream: None,
        };
        let mut refs = Arc::new(vec![
            make("app/main", RefKind::Local, "a"),
            make("team/lib/app/main", RefKind::Remote, "a"),
            make("origin/other", RefKind::Remote, "b"),
            make("other", RefKind::Local, "a"),
        ]);
        let names = ["HEAD -> app/main", "tag: v1", "team/lib/app/main", "other"].map(String::from);
        let mut index = Pairing::default();
        let mut c = Columns {
            compact_branches: true,
            hide_tags: true,
            ..Default::default()
        };
        index.update(&refs, true);
        assert_eq!(
            index.badges("a", &names, c, 2),
            [
                Badge::Name("HEAD -> app/main", vec!["team/lib"]),
                Badge::Name("other", vec![])
            ]
        );
        assert_eq!(
            index.badges("a", &names[2..], c, 1),
            [Badge::Name("team/lib/app/main", vec![]), Badge::More(1)]
        );
        c.hide_tags = false;
        assert_eq!(index.badges("a", &names, c, 1)[1], Badge::More(2));
        Arc::make_mut(&mut refs).push(make("main", RefKind::Local, "a"));
        index.update(&refs, true);
        assert_eq!(index.badges("a", &names, c, 1)[1], Badge::More(3));
        index.update(&refs, false);
        assert!(index.by_commit.is_empty());
    }
    #[test]
    fn calendar_clock_and_offsets_roundtrip_without_changing_the_instant() {
        for i in 0..=10 {
            assert!(Columns::date_example(i).contains("2026"))
        }
        let c = Columns {
            date_format: 6,
            clock12: true,
            ..Default::default()
        };
        assert_eq!(
            c.person_date("2026-12-25T21:10:15+08:00"),
            "25/12/2026  09:10:15 PM  +08:00"
        );
        assert_eq!(c.person_date("invalid"), "invalid");
        assert_eq!(relative(500, 440), "1 分钟前");
        assert_eq!(relative(1, 86401), "1 天后");
        assert_eq!(relative(1, 4), "刚刚");
        assert!(c.display_time(i64::MAX, "作者时间").0.is_empty());
        for (stamp, role) in [(4102444800, "作者时间"), (4294967401, "提交者时间")] {
            let (label, title) = c.display_time(stamp, role);
            assert!(!label.is_empty() && title.starts_with(role));
        }
    }
}
