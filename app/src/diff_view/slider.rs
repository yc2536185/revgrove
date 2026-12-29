//! A horizontal drag belongs to one file, visit and measured scroll range.
use super::*;
use std::{cell::Cell, rc::Rc};

mod geometry;
use geometry::{Grip, Thumb};

pub(super) struct Press {
    owner: worker::Key,
    visit: u64,
    grip: Grip,
    _activation: Option<Subscription>,
}

impl DiffState {
    fn thumb(&self) -> Option<Thumb> {
        if self.wrap
            || self.panel == Panel::Jump
            || self
                .ready
                .as_ref()
                .is_none_or(|v| v.plan.wrap.is_some() || v.rows.is_empty())
        {
            return None;
        }
        Thumb::new(self.horizontal_span())
    }
}

impl Tab {
    pub(super) fn press_thumb(
        &mut self,
        left: f32,
        width: f32,
        x: f32,
        activation: Option<Subscription>,
    ) {
        if self.diff.reader_dragging() {
            return;
        }
        let Some(grip) = self
            .diff
            .thumb()
            .and_then(|thumb| thumb.press(left, width, x, self.offset))
        else {
            return;
        };
        self.offset = grip.offset(x);
        self.diff.slider = Some(Box::new(Press {
            owner: self.key(Scope::File),
            visit: self.visited,
            grip,
            _activation: activation,
        }));
    }

    pub(super) fn check_thumb(&mut self) {
        if let Some(press) = &self.diff.slider
            && (press.owner != self.key(Scope::File)
                || press.visit != self.visited
                || Some(press.grip.thumb) != self.diff.thumb())
        {
            self.diff.slider = None;
        }
    }
}

impl Shell {
    pub(super) fn move_diff_thumb(&mut self, x: Pixels, release: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        tab.check_thumb();
        let Some(press) = &tab.diff.slider else {
            return;
        };
        tab.offset = press.grip.offset(x.into());
        if release {
            tab.diff.slider = None;
        }
        cx.notify();
    }

    pub(super) fn diff_slider(&self, p: Colors, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let tab = &self.tabs[self.active];
        let thumb = tab.diff.thumb()?;
        let owner = tab.key(Scope::File);
        let visit = tab.visited;
        let active = tab.diff.slider.is_some();
        let place = Rc::new(Cell::new(None));
        let measure = place.clone();
        let shell = cx.weak_entity();
        // Hit-test the actual bar, not a list or a toolbar with different
        // gutters. Keep dragging when the pointer leaves the 12 px strip.
        let track = canvas(
            move |bounds, _, _| measure.set(Some(bounds)),
            move |_, _, w, _| {
                if !active {
                    return;
                }
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture {
                        let _ = shell.update(cx, |s, cx| {
                            if !e.dragging() {
                                if let Some(t) = s.tabs.get_mut(s.active)
                                    && t.diff.slider.take().is_some()
                                {
                                    cx.notify();
                                }
                            } else {
                                s.move_diff_thumb(e.position.x, false, cx);
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0();
        let knob = crate::probe::instrument(div().id("diff-thumb"), &"diff-thumb".into())
            .absolute()
            .left(relative(thumb.left(tab.offset)))
            .top(px(2.))
            .w(relative(thumb.length))
            .h(px(8.))
            .rounded(px(4.))
            .bg(rgb(if active { p.accent } else { p.dim }))
            .when(active, |d| {
                crate::probe::instrument(d, &"diff-thumb-pressed".into())
            });
        Some(
            crate::probe::instrument(
                div().id(("diff-horizontal", tab.id as usize)),
                &"diff-horizontal".into(),
            )
            .relative()
            .w(px(tab.diff.width))
            .h(px(12.))
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .cursor_pointer()
            .child(knob)
            .child(track)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    let Some(bounds) = place.get() else { return };
                    let Some(t) = s.tabs.get_mut(s.active).filter(|t| {
                        t.key(Scope::File) == owner
                            && t.visited == visit
                            && t.diff.thumb() == Some(thumb)
                    }) else {
                        return;
                    };
                    let watcher = cx.observe_window_activation(w, move |s, w, cx| {
                        if !w.is_window_active()
                            && let Some(t) = s.tabs.iter_mut().find(|t| t.id == owner.0)
                        {
                            t.diff.slider = None;
                            cx.notify();
                        }
                    });
                    t.press_thumb(
                        bounds.left().into(),
                        bounds.size.width.into(),
                        e.position.x.into(),
                        Some(watcher),
                    );
                    cx.stop_propagation();
                    cx.notify();
                }),
            ),
        )
    }
}
