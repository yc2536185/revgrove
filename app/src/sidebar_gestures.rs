//! Windows counts clicks at a screen position. A second click there can
//! belong to a different item after search, scrolling or a topology refresh.
use super::{
    Arc, ClickEvent, MouseButton, OutlineFrame, Ref, RefKind, Row, Scope, Shell, Tab, hub, worker,
};
use std::sync::Weak;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Gesture {
    Select,
    Activate,
}

#[derive(Clone)]
enum Item {
    Tree(usize, Weak<hub::TreeList>),
    Leaf(usize, Weak<Vec<Ref>>),
}

#[derive(Clone)]
pub(super) struct Hit {
    frame: OutlineFrame,
    row: usize,
    item: Item,
}

pub(super) struct FirstClick {
    hit: Hit,
    jump: Option<worker::Key>,
}

impl Hit {
    pub(super) fn tree(t: &Tab, row: usize, index: usize) -> Self {
        Self {
            frame: OutlineFrame::new(t),
            row,
            item: Item::Tree(index, Arc::downgrade(&t.trees)),
        }
    }

    pub(super) fn leaf(t: &Tab, row: usize, index: usize) -> Self {
        Self {
            frame: OutlineFrame::new(t),
            row,
            item: Item::Leaf(index, Arc::downgrade(&t.refs)),
        }
    }

    fn current(&self, t: &Tab) -> bool {
        // A replacement checkout can have the same path, branch and tip.
        // Keep the original list (including root identities) as the source.
        self.frame.same_outline(t)
            && match (&self.item, t.sidebar.rows.get(self.row)) {
                (Item::Tree(i, trees), Some(Row::Tree(j))) => {
                    i == j && trees.ptr_eq(&Arc::downgrade(&t.trees))
                }
                (Item::Leaf(i, refs), Some(Row::Leaf { index: j, .. })) => {
                    i == j && refs.ptr_eq(&Arc::downgrade(&t.refs))
                }
                _ => false,
            }
    }

    pub(super) fn click(
        &self,
        shell: &mut Shell,
        event: &ClickEvent,
        cx: &gpui::App,
    ) -> Option<Gesture> {
        if shell.overview || !shell.can_open() || shell.search.read(cx).is_composing() {
            return None;
        }
        let t = shell.tabs.get_mut(shell.active)?;
        if !t.sidebar.filter_applied(cx) {
            return None;
        }
        self.accept(t, event)
    }

    fn accept(&self, t: &mut Tab, event: &ClickEvent) -> Option<Gesture> {
        let first = t.sidebar.first.take();
        if !self.current(t) {
            return None;
        }
        let plain = matches!(event, ClickEvent::Mouse(mouse)
            if mouse.down.button == MouseButton::Left && mouse.up.button == MouseButton::Left
                && mouse.down.click_count == mouse.up.click_count
                && !mouse.down.modifiers.modified() && !mouse.up.modifiers.modified());
        match event.click_count() {
            1 if !t.loading && !event.is_secondary() && !event.is_middle_click() => {
                if plain {
                    t.sidebar.first = Some(FirstClick {
                        hit: self.clone(),
                        jump: None,
                    });
                }
                Some(Gesture::Select)
            }
            2 if plain => {
                let first = first?;
                (first.hit.row == self.row
                    && first.hit.current(t)
                    && first.jump.is_none_or(|key| t.key(Scope::History) == key)
                    && (!t.loading || first.jump.is_some()))
                .then_some(Gesture::Activate)
            }
            _ => None,
        }
    }

    // A single-click jump to an off-page branch can start a history read.
    // Allow the second click only for that read and this unchanged outline.
    pub(super) fn record_jump(&self, t: &mut Tab) {
        if t.loading && self.current(t) {
            let key = t.key(Scope::History);
            if let Some(first) = &mut t.sidebar.first {
                first.jump = Some(key);
            }
        }
    }

    pub(super) fn remote(&self, t: &Tab) -> Option<(String, String)> {
        let Item::Leaf(index, _) = &self.item else {
            return None;
        };
        if !self.current(t) || t.demo || t.repo.as_ref()?.bare {
            return None;
        }
        let r = t.refs.get(*index)?;
        (r.kind == RefKind::Remote
            && r.full_name.strip_prefix("refs/remotes/") == Some(r.name.as_str())
            && r.name
                .split_once('/')
                .is_some_and(|(remote, branch)| !remote.is_empty() && !branch.is_empty())
            && matches!(r.id.len(), 40 | 64)
            && r.id.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (r.full_name.clone(), r.id.clone()))
    }
}

pub(super) fn continuing_jump(t: &Tab) -> bool {
    t.loading
        && t.sidebar
            .first
            .as_ref()
            .is_some_and(|first| first.jump == Some(t.key(Scope::History)) && first.hit.current(t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_location::companion_tests::{Sample, init};
    use gpui::{Modifiers, MouseClickEvent, MouseDownEvent, MouseUpEvent, TouchClickEvent};

    fn click(n: usize) -> ClickEvent {
        ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                click_count: n,
                ..Default::default()
            },
            up: MouseUpEvent {
                button: MouseButton::Left,
                click_count: n,
                ..Default::default()
            },
        })
    }

    fn sample() -> Tab {
        let mut t = Tab::new(3, "tree".into(), false);
        t.sidebar.rows = vec![
            Row::Tree(0),
            Row::Tree(1),
            Row::Leaf {
                index: 0,
                depth: 0,
                offset: 0,
                checkout: None,
            },
        ];
        t.refs = Arc::new(vec![Ref {
            kind: RefKind::Remote,
            full_name: "refs/remotes/origin/team/甲".into(),
            name: "origin/team/甲".into(),
            id: "a".repeat(40),
            current: false,
            upstream: None,
        }]);
        t
    }

    #[test]
    fn double_click_requires_the_same_tree_and_a_pair_of_plain_left_clicks() {
        let mut t = sample();
        let hit = Hit::tree(&t, 0, 0);
        let other = Hit::tree(&t, 1, 1);
        let leaf = Hit::leaf(&t, 2, 0);
        assert_eq!(hit.accept(&mut t, &click(2)), None);
        assert_eq!(hit.accept(&mut t, &click(1)), Some(Gesture::Select));
        assert_eq!(other.accept(&mut t, &click(2)), None);
        assert_eq!(hit.accept(&mut t, &click(1)), Some(Gesture::Select));
        assert_eq!(leaf.accept(&mut t, &click(2)), None);
        for press in [true, false] {
            for n in [1, 2] {
                let mut pair = [click(1), click(2)];
                let ClickEvent::Mouse(event) = &mut pair[n - 1] else {
                    unreachable!()
                };
                if press {
                    event.down.modifiers = Modifiers::shift();
                } else {
                    event.up.modifiers.control = true;
                }
                assert_eq!(hit.accept(&mut t, &pair[0]), Some(Gesture::Select));
                assert_eq!(hit.accept(&mut t, &pair[1]), None);
            }
        }
        let touch = ClickEvent::Touch(TouchClickEvent {
            tap_count: 2,
            ..Default::default()
        });
        assert_eq!(hit.accept(&mut t, &click(1)), Some(Gesture::Select));
        assert_eq!(hit.accept(&mut t, &touch), None);
        assert_eq!(hit.accept(&mut t, &click(1)), Some(Gesture::Select));
        assert_eq!(hit.accept(&mut t, &click(2)), Some(Gesture::Activate));
        assert_eq!(hit.accept(&mut t, &click(3)), None);
        assert_eq!(hit.accept(&mut t, &click(2)), None);
    }

    #[test]
    fn no_reuse_after_a_new_tree_snapshot_visit_summary_or_park() {
        let mut t = sample();
        for change in 0..5 {
            let old = Hit::tree(&t, 0, 0);
            assert_eq!(old.accept(&mut t, &click(1)), Some(Gesture::Select));
            match change {
                0 => t.trees = Arc::default(),
                1 => t.visited += 1,
                2 => t.requests[Scope::Summary as usize].next(),
                3 => t.requests[Scope::Load as usize].next(),
                _ => t.parked = true,
            }
            let new = Hit::tree(&t, 0, 0);
            assert_eq!(new.accept(&mut t, &click(2)), None);
        }
    }

    #[test]
    fn only_the_first_branch_jump_may_continue_through_a_history_read() {
        let mut t = sample();
        let hit = Hit::leaf(&t, 2, 0);
        for change in 0..3 {
            assert_eq!(hit.accept(&mut t, &click(1)), Some(Gesture::Select));
            t.loading = true;
            assert!(!continuing_jump(&t));
            if change != 0 {
                hit.record_jump(&mut t);
                assert!(continuing_jump(&t));
            }
            if change == 1 {
                t.panel.request.next();
                assert!(!continuing_jump(&t));
            }
            assert_eq!(
                hit.accept(&mut t, &click(2)),
                (change == 2).then_some(Gesture::Activate)
            );
            t.loading = false;
        }
    }

    #[test]
    fn remote_activation_requires_the_displayed_snapshot_namespace_and_full_id() {
        let dir = Sample::new();
        let mut t = sample();
        t.repo = Some(init(&dir.0));
        let hit = Hit::leaf(&t, 2, 0);
        assert_eq!(
            hit.remote(&t),
            Some(("refs/remotes/origin/team/甲".into(), "a".repeat(40)))
        );
        assert_eq!(hit.accept(&mut t, &click(1)), Some(Gesture::Select));
        Arc::make_mut(&mut t.refs)[0].id = "b".repeat(64);
        assert!(hit.remote(&t).is_none());
        let changed = Hit::leaf(&t, 2, 0);
        assert_eq!(changed.accept(&mut t, &click(2)), None);
        assert_eq!(changed.remote(&t).unwrap().1, "b".repeat(64));
        t.repo.as_mut().unwrap().bare = true;
        assert!(changed.remote(&t).is_none());
        t.repo.as_mut().unwrap().bare = false;
        t.topology_pending = true;
        assert!(changed.remote(&t).is_none());
        t.topology_pending = false;
        Arc::make_mut(&mut t.refs)[0].id.truncate(8);
        assert!(Hit::leaf(&t, 2, 0).remote(&t).is_none());
        let r = &mut Arc::make_mut(&mut t.refs)[0];
        r.id = "a".repeat(40);
        r.full_name = "refs/heads/origin/team/甲".into();
        assert!(Hit::leaf(&t, 2, 0).remote(&t).is_none());
    }
}
