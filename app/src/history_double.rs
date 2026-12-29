//! A native click count identifies a point, not a commit. Validate both
//! presses and releases against the painted row, including after a redraw.
use super::*;
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Subject,
    Node,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    frame: HistoryFrame,
    row: usize,
    oid: String,
    part: Part,
}

impl Target {
    fn allowed(t: &Tab, readonly: bool) -> bool {
        !readonly
            && !t.demo
            && !t.stale
            && !t.parked
            && !t.topology_pending
            && t.offline.is_none()
            && t.repo.as_ref().is_some_and(|r| !r.bare)
            && t.panel.menu.is_none()
            && t.panel.jump.is_none()
            && t.single_commit_actions()
            && t.accepts_history_frame(t.history_frame())
    }

    fn selected(&self, t: &Tab) -> bool {
        t.accepts_history_frame(self.frame)
            && t.panel.page_focus == Some(self.frame)
            && t.single_commit_actions()
            && t.selected == Some(self.row)
            && t.base.is_none()
            && t.custom_compare.is_none()
            && t.current_history_id() == Some(self.oid.as_str())
            && t.visible.binary_search(&self.row).is_ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    FirstDown,
    FirstUp,
    SecondDown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Gesture {
    target: Target,
    stage: Stage,
}

impl Gesture {
    fn press(previous: Option<Self>, target: Target, e: &MouseDownEvent) -> Option<Self> {
        if e.button != MouseButton::Left || e.first_mouse || e.modifiers.modified() {
            return None;
        }
        let stage = match e.click_count {
            1 => Stage::FirstDown,
            2 if previous.is_some_and(|g| g.stage == Stage::FirstUp && g.target == target) => {
                Stage::SecondDown
            }
            _ => return None,
        };
        Some(Self { target, stage })
    }

    fn released(&self, target: &Target, e: &ClickEvent) -> bool {
        let ClickEvent::Mouse(mouse) = e else {
            return false;
        };
        let count = match self.stage {
            Stage::FirstDown => 1,
            Stage::SecondDown => 2,
            Stage::FirstUp => return false,
        };
        &self.target == target
            && mouse.down.click_count == count
            && mouse.up.click_count == count
            && mouse.down.button == MouseButton::Left
            && mouse.up.button == MouseButton::Left
            && !mouse.down.first_mouse
            && !mouse.down.modifiers.modified()
            && !mouse.up.modifiers.modified()
    }
}

impl Panel {
    pub(crate) fn cancel_commit_click(&mut self) {
        self.commit_click = None;
    }
}

pub(super) struct Row {
    shown: HistoryFrame,
    index: usize,
    commit: Arc<Commit>,
    graph: Option<Rc<lane_view::RowTarget>>,
    pub(super) subject: Cell<Bounds<Pixels>>,
}

impl Row {
    pub(super) fn new(t: &Tab, index: usize, graph: Option<Rc<lane_view::RowTarget>>) -> Rc<Self> {
        Rc::new(Self {
            shown: t.history_frame(),
            index,
            commit: t.history.commits[index].clone(),
            graph,
            subject: Cell::default(),
        })
    }

    pub(super) fn active(&self, s: &Shell) -> bool {
        !s.overview
            && s.can_open()
            && s.tabs.get(s.active).is_some_and(|t| {
                self.shown.same_list(t.history_frame())
                    && t.visible.binary_search(&self.index).is_ok()
                    && t.history
                        .commits
                        .get(self.index)
                        .is_some_and(|c| c.id == self.commit.id)
            })
    }

    fn target(&self, s: &Shell, at: Point<Pixels>, cx: &Context<Shell>) -> Option<Target> {
        let t = s.tabs.get(s.active)?;
        if !s.history_motion_ready(cx)
            || t.side_composing(cx)
            || !Target::allowed(t, s.actions.readonly)
        {
            return None;
        }
        let part = if self.subject.get().contains(&at) {
            Part::Subject
        } else if self.graph.as_ref().is_some_and(|g| g.hits_node(s, at)) {
            Part::Node
        } else {
            return None;
        };
        Some(Target {
            frame: t.history_frame(),
            row: self.index,
            oid: self.commit.id.clone(),
            part,
        })
    }

    fn press(&self, s: &mut Shell, e: &MouseDownEvent, w: &Window, cx: &Context<Shell>) {
        if !self.active(s) {
            return;
        }
        // Cancel a delayed node inspector on the next press, even if its
        // release is dragged off the row or held past the double-click time.
        let previous = s.tabs[s.active].panel.commit_click.take();
        let Some(hit) = self.target(s, e.position, cx) else {
            return;
        };
        if e.click_count == 2 && (!s.focus.is_focused(w) || !hit.selected(&s.tabs[s.active])) {
            return;
        }
        s.tabs[s.active].panel.commit_click = Gesture::press(previous, hit, e);
    }

    fn click(&self, s: &mut Shell, e: &ClickEvent, w: &mut Window, cx: &mut Context<Shell>) {
        if !self.active(s) {
            return;
        }
        let gesture = s.tabs[s.active].panel.commit_click.take().filter(|g| {
            self.target(s, e.position(), cx)
                .is_some_and(|hit| g.released(&hit, e))
        });
        if let Some(g) = &gesture
            && g.stage == Stage::SecondDown
        {
            if s.focus.is_focused(w) && g.target.selected(&s.tabs[s.active]) {
                cx.stop_propagation();
                s.auto_commit_branch(g.target.oid.clone(), w, cx);
            }
            return;
        }

        // A line navigates to its other endpoint. Never select its containing
        // commit with a second listener or treat the line as a node.
        if !self
            .graph
            .as_ref()
            .is_some_and(|g| g.click(s, e, gesture.is_some(), w, cx))
        {
            let t = &mut s.tabs[s.active];
            t.panel.menu = None;
            if !t.demo && (e.modifiers().control || t.panel.selection.is_some()) {
                t.pick_history_row(self.index, e.modifiers().shift);
            } else {
                t.visit_commit(self.index, e.modifiers().shift, &s.jobs);
                t.focus_history_pages();
            }
            s.focus.focus(w, cx);
            cx.notify();
        }
        if let Some(mut first) = gesture {
            // Selecting the row advances Detail even before the next paint.
            // Retain that exact post-click version for the second press.
            let t = &mut s.tabs[s.active];
            first.target.frame = t.history_frame();
            first.stage = Stage::FirstUp;
            if first.target.selected(t) {
                t.panel.commit_click = Some(first.clone());
                if first.target.part == Part::Node {
                    first.defer_relations(w, cx);
                }
            }
        }
    }

    pub(super) fn bind(self: Rc<Self>, item: Stateful<Div>, cx: &Context<Shell>) -> Stateful<Div> {
        let left = self.clone();
        let right = self.clone();
        item.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, e, w, cx| left.press(s, e, w, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                if right.active(s) {
                    s.tabs[s.active].panel.cancel_commit_click();
                    s.open_commit_menu(right.shown, Some(right.index), e.position, w, cx);
                }
            }),
        )
        .on_click(cx.listener(move |s, e, w, cx| self.click(s, e, w, cx)))
    }
}

impl Gesture {
    fn defer_relations(self, w: &mut Window, cx: &mut Context<Shell>) {
        #[cfg(windows)]
        // SAFETY: this only reads the per-user double-click interval, the
        // same setting GPUI Windows uses to count consecutive mouse presses.
        let delay = Duration::from_millis(
            unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() }.into(),
        );
        #[cfg(not(windows))]
        let delay = Duration::from_millis(500);
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |s, w, cx| {
                let Some(t) = s.tabs.get_mut(s.active) else {
                    return;
                };
                if t.panel.commit_click.as_ref() != Some(&self) {
                    return;
                }
                t.panel.cancel_commit_click();
                if self.target.selected(t)
                    && Target::allowed(t, s.actions.readonly)
                    && !t.side_composing(cx)
                    && s.focus.is_focused(w)
                    && s.history_motion_ready(cx)
                {
                    s.open_relations(self.target.oid, w, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Gesture, Menu, Part, Scope, Stage, Tab, Target};
    use crate::history::tests::history;
    use crate::open_location::companion_tests::{Sample, init};
    use gpui::{
        ClickEvent, Modifiers, MouseButton, MouseClickEvent, MouseDownEvent, MouseUpEvent,
        TouchClickEvent, point, px,
    };

    const A: &str = "0123456789ab1111111111111111111111111111";
    const B: &str = "0123456789ab2222222222222222222222222222";

    fn fixture() -> (Tab, Target) {
        let mut t = Tab::new(9, "history".into(), false);
        t.history = Arc::new(history(&[(A, &[B]), (B, &[])]));
        t.visible = vec![0, 1];
        t.selected = Some(0);
        t.focus_history_pages();
        let target = Target {
            row: 0,
            oid: A.into(),
            frame: t.history_frame(),
            part: Part::Subject,
        };
        (t, target)
    }

    fn mouse(count: usize) -> MouseClickEvent {
        MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                click_count: count,
                ..Default::default()
            },
            up: MouseUpEvent {
                button: MouseButton::Left,
                click_count: count,
                ..Default::default()
            },
        }
    }

    #[test]
    fn only_a_complete_pair_on_the_same_commit_and_part_can_branch_once() {
        let (mut tab, target) = fixture();
        for part in [Part::Subject, Part::Node] {
            let mut hit = Target {
                part,
                frame: tab.history_frame(),
                ..target.clone()
            };
            let first = mouse(1);
            let second = mouse(2);
            assert!(Gesture::press(None, hit.clone(), &second.down).is_none());
            let mut press = Gesture::press(None, hit.clone(), &first.down).unwrap();
            assert!(press.released(&hit, &ClickEvent::Mouse(first)));
            assert!(Gesture::press(Some(press.clone()), hit.clone(), &second.down).is_none());

            tab.requests[Scope::Detail as usize].next();
            tab.focus_history_pages();
            press.stage = Stage::FirstUp;
            press.target.frame = tab.history_frame();
            assert!(!hit.selected(&tab));
            hit.frame = tab.history_frame();
            assert!(hit.selected(&tab));
            let other = if part == Part::Subject {
                Part::Node
            } else {
                Part::Subject
            };
            let repeat = Gesture::press(Some(press.clone()), hit.clone(), &second.down).unwrap();
            assert_eq!(repeat.stage, Stage::SecondDown);
            assert!(repeat.released(&hit, &ClickEvent::Mouse(second.clone())));
            for wrong in [
                Target {
                    part: other,
                    ..hit.clone()
                },
                Target {
                    row: 1,
                    ..hit.clone()
                },
                Target {
                    oid: B.into(),
                    ..hit.clone()
                },
            ] {
                assert!(Gesture::press(Some(press.clone()), wrong.clone(), &second.down).is_none());
                assert!(!repeat.released(&wrong, &ClickEvent::Mouse(second.clone())));
            }
            assert!(Gesture::press(Some(press), hit.clone(), &mouse(3).down).is_none());
            assert!(Gesture::press(Some(repeat), hit, &second.down).is_none());
        }
    }

    #[test]
    fn modifiers_context_and_non_mouse_events_never_arm_or_complete_a_pair() {
        let (_, hit) = fixture();
        let first = Gesture {
            stage: Stage::FirstUp,
            target: hit.clone(),
        };
        let repeat = Gesture::press(Some(first.clone()), hit.clone(), &mouse(2).down).unwrap();
        for modifiers in [
            Modifiers {
                shift: true,
                ..Default::default()
            },
            Modifiers {
                control: true,
                ..Default::default()
            },
            Modifiers {
                alt: true,
                ..Default::default()
            },
            Modifiers {
                platform: true,
                ..Default::default()
            },
            Modifiers {
                function: true,
                ..Default::default()
            },
        ] {
            let mut ev = mouse(2);
            ev.down.modifiers = modifiers;
            assert!(Gesture::press(Some(first.clone()), hit.clone(), &ev.down).is_none());
            assert!(!repeat.released(&hit, &ClickEvent::Mouse(ev)));
            let mut ev = mouse(2);
            ev.up.modifiers = modifiers;
            assert!(!repeat.released(&hit, &ClickEvent::Mouse(ev)));
        }
        let mut ev = mouse(1);
        ev.down.first_mouse = true;
        assert!(Gesture::press(None, hit.clone(), &ev.down).is_none());
        let mut ev = mouse(2);
        ev.down.button = MouseButton::Right;
        assert!(Gesture::press(Some(first), hit.clone(), &ev.down).is_none());
        assert!(!repeat.released(&hit, &ClickEvent::Mouse(ev)));
        assert!(!repeat.released(&hit, &ClickEvent::default()));
        assert!(!repeat.released(
            &hit,
            &ClickEvent::Touch(TouchClickEvent {
                tap_count: 2,
                position: point(px(0.), px(0.)),
                long_press: false,
            })
        ));
    }

    #[test]
    fn focus_visit_query_and_refresh_are_bound_to_the_same_selection() {
        for invalidate in [
            (|t: &mut Tab| t.panel.page_focus = None) as fn(&mut Tab),
            |t| t.id += 1,
            |t| t.visited += 1,
            |t| t.requests[Scope::Load as usize].next(),
            |t| t.panel.graph_generation += 1,
            |t| t.panel.filter.next(),
            |t| t.panel.request.next(),
            |t| t.panel.filtering = true,
            |t| t.selected = Some(1),
            |t| t.visible = vec![1],
            |t| t.base = Some(1),
            |t| t.pick_history_row(1, false),
        ] {
            let (mut t, hit) = fixture();
            assert!(hit.selected(&t));
            invalidate(&mut t);
            assert!(!hit.selected(&t));
        }
        let (mut t, hit) = fixture();
        t.panel.commit_click = Some(Gesture {
            stage: Stage::FirstUp,
            target: hit,
        });
        t.panel.reset_requests();
        assert!(t.panel.commit_click.is_none());
    }

    #[test]
    fn require_writable_settled_checkout_without_menu_or_multi_selection() {
        let (mut t, _) = fixture();
        assert!(!Target::allowed(&t, false));
        let sample = Sample::new();
        t.repo = Some(init(&sample.0));
        assert!(Target::allowed(&t, false));
        assert!(!Target::allowed(&t, true));
        t.repo.as_mut().unwrap().bare = true;
        assert!(!Target::allowed(&t, false));
        t.repo.as_mut().unwrap().bare = false;
        t.demo = true;
        assert!(!Target::allowed(&t, false));
        t.demo = false;
        t.topology_pending = true;
        assert!(!Target::allowed(&t, false));
        t.topology_pending = false;
        t.panel.menu = Some(Menu::Columns);
        assert!(!Target::allowed(&t, false));
        t.panel.menu = None;
        t.pick_history_row(1, false);
        assert!(!Target::allowed(&t, false));
    }
}
