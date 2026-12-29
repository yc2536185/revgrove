//! Worker-built lanes share the list's actual viewport for drawing and navigation.
use super::*;

const LANES: [MapKind; 3] = [MapKind::Deletion, MapKind::Addition, MapKind::Match];

impl Shell {
    fn seek_diff_map(&mut self, pos: Point<Pixels>, snap: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let (Some(doc), Some(view)) = (&tab.patch, &tab.diff.ready) else {
            return;
        };
        let Some(map) = &view.overview else {
            return;
        };
        let bounds = tab.diff_scroll.0.borrow().base_handle.bounds();
        let height = f32::from(bounds.size.height);
        if height <= 0. {
            return;
        }
        let ratio = f32::from(pos.y - bounds.top()) / height;
        let lane = ((f32::from(pos.x - bounds.right()) - 11.) / (MAP_WIDTH / 3.)) as usize;
        if lane >= 2 && !tab.is_live_search(&view.plan) {
            return;
        }
        let Some(target) = map.target(ratio, snap.then_some((LANES[lane.min(2)], 2. / height)))
        else {
            return;
        };
        let cursor = view.rows.indices(doc, target).and_then(|ids| {
            let right = ids[1].is_some_and(|i| {
                ids[0].is_none()
                    || lane == 1
                    || (lane == 2
                        && view
                            .results
                            .as_ref()
                            .is_some_and(|hits| hits.contains_line(i)))
            });
            let index = ids[usize::from(right)]?;
            let line = view.metrics.line(doc, index)?;
            let part = view.rows.fragment(target, right, line.text.len())?;
            Some(TextPoint {
                index,
                byte: part.bytes.start,
            })
        });
        if snap {
            let rows = map.rows();
            tab.clear_reading_selection();
            tab.diff.map_drag = true;
            trace(self.startup, &format!("diff-map row={target} rows={rows}"));
        }
        tab.diff.cursor = cursor;
        tab.diff_scroll
            .scroll_to_item_strict(target, ScrollStrategy::Center);
    }

    pub(super) fn change_map(
        &self,
        map: Arc<ChangeMap>,
        p: Colors,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let handle = self.tabs[self.active]
            .displayed_scroll()
            .0
            .borrow()
            .base_handle
            .clone();
        let wheel = handle.clone();
        let tab = &self.tabs[self.active];
        let row_height = tab.diff.row_height();
        let show_matches = tab
            .diff
            .ready
            .as_ref()
            .is_some_and(|v| tab.is_live_search(&v.plan));
        crate::probe::instrument(div().id("diff-map"), &"diff-map".into())
            .relative()
            .w(px(MAP_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(p.panel))
            .cursor_pointer()
            .tooltip(tip(
                "变化地图 · 红色删除、绿色新增、黄色搜索。单击或拖动定位。",
                p,
            ))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        let height = f32::from(bounds.size.height);
                        if height <= 0. || map.slots() == 0 {
                            return;
                        }
                        let lane = MAP_WIDTH / 3.;
                        for (i, kind) in LANES.into_iter().enumerate() {
                            if kind == MapKind::Match && !show_matches {
                                continue;
                            }
                            let color = match kind {
                                MapKind::Deletion => p.red,
                                MapKind::Addition => p.green,
                                MapKind::Match => 0xeaa42d,
                            };
                            let scale = height / map.slots() as f32;
                            let mut stripe: Option<(f32, f32)> = None;
                            let mut draw = |top: f32, end: f32| {
                                let rect = Bounds::new(
                                    point(
                                        bounds.left() + px(i as f32 * lane + 1.),
                                        bounds.top() + px(top),
                                    ),
                                    size(px(lane - 1.), px(end - top)),
                                );
                                w.paint_quad(fill(rect, rgb(color)));
                            };
                            for band in map.bands(kind) {
                                let top = (band.start as f32 * scale)
                                    .floor()
                                    .min((height - 2.).max(0.));
                                let end =
                                    (band.end as f32 * scale).ceil().max(top + 2.).min(height);
                                match stripe {
                                    Some((from, to)) if top <= to => {
                                        stripe = Some((from, end.max(to)))
                                    }
                                    Some((from, to)) => {
                                        draw(from, to);
                                        stripe = Some((top, end));
                                    }
                                    None => stripe = Some((top, end)),
                                }
                            }
                            if let Some((top, end)) = stripe {
                                draw(top, end);
                            }
                        }
                        let length = height + f32::from(handle.max_offset().y);
                        if length > height {
                            let factor =
                                (-f32::from(handle.offset().y) / (length - height)).clamp(0., 1.);
                            let extent = (height * height / length).max(4.).min(height);
                            let top = (height - extent) * factor;
                            let rect = Bounds::new(
                                point(bounds.left(), bounds.top() + px(top)),
                                size(px(MAP_WIDTH), px(extent)),
                            );
                            let ink: Hsla = rgb(p.accent).into();
                            w.paint_quad(fill(rect, ink.opacity(0.2)));
                            for y in [top, top + extent - 1.] {
                                w.paint_quad(fill(
                                    Bounds::new(
                                        point(bounds.left(), bounds.top() + px(y)),
                                        size(px(MAP_WIDTH), px(1.)),
                                    ),
                                    ink,
                                ));
                            }
                        }
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, e: &MouseDownEvent, w, cx| {
                    if s.tabs[s.active].diff.panel == Panel::Jump {
                        cx.stop_propagation();
                        return;
                    }
                    s.seek_diff_map(e.position, true);
                    s.focus.focus(w, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|s, e: &MouseMoveEvent, _, cx| {
                if e.dragging() && s.tabs[s.active].diff.map_drag {
                    s.seek_diff_map(e.position, false);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.tabs[s.active].diff.map_drag = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, _| s.tabs[s.active].diff.map_drag = false),
            )
            .on_scroll(cx.listener(move |_, e: &ScrollEvent, _, cx| {
                let delta = e.delta.pixel_delta(px(row_height));
                let offset = wheel.offset();
                let y = (offset.y + delta.y).clamp(-wheel.max_offset().y, px(0.));
                wheel.set_offset(point(offset.x, y));
                cx.stop_propagation();
                cx.notify();
            }))
    }
}
