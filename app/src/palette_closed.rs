//! The :: prefix is separate from open-tab ordinals (:1) and commands.
use super::{Entry, Route};
use crate::{catalog::Workspace, glyph::Glyph, label};

pub(super) fn entries(space: &Workspace, query: &str) -> Vec<Entry> {
    let query = query.to_lowercase();
    space
        .closed
        .iter()
        .filter_map(|closed| {
            let item = space.get(&closed.path);
            let title = item
                .map(|i| i.title())
                .unwrap_or_else(|| label(&closed.path));
            let detail = closed.path.display().to_string();
            let group = item.map_or("", |i| i.group.as_str());
            let text = format!("{title} {detail} {group}").to_lowercase();
            query
                .split_whitespace()
                .all(|word| text.contains(word))
                .then(|| Entry {
                    label: title,
                    detail,
                    hint: if closed.owner.is_some() {
                        "原工作树"
                    } else {
                        "仅路径"
                    }
                    .to_owned(),
                    symbol: Glyph::Clock,
                    route: Route::Closed(closed.id),
                })
        })
        .collect()
}

impl Entry {
    pub(super) fn closed_id(&self) -> Option<u64> {
        match &self.route {
            Route::Closed(id) => Some(*id),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tab, open_location::Binding};

    #[test]
    fn closed_filter_preserves_the_actual_ticket_not_the_visible_ordinal() {
        let mut w = Workspace::default();
        let mut a = Tab::new(18, "芯片/Source/R1".into(), false);
        a.offline = Some(Binding::Fingerprint("1".repeat(64)));
        w.file(&a.path, "同名", "固件/调试").unwrap();
        let b = Tab::new(41, "其它/R2".into(), false);
        w.file(&b.path, "同名", "固件").unwrap();
        w.remember_closed(&a);
        w.remember_closed(&b);
        let many = entries(&w, "同名 固件");
        assert_eq!(
            many.iter().map(Entry::closed_id).collect::<Vec<_>>(),
            [Some(41), Some(18)]
        );
        assert_eq!(many[0].hint, "仅路径");
        let found = entries(&w, "  source  调试  ");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].hint, "原工作树");
        assert_eq!(found[0].closed_id(), Some(18));
        assert!(entries(&w, "R2 调试").is_empty());
        w.take_closed(18).unwrap();
        assert!(w.take_closed(found[0].closed_id().unwrap()).is_none());
        assert_eq!(w.closed.len(), 1);
    }
}
