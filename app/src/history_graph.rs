//! Paint and hit-test the very same projected paths. No GPUI path is built
//! for a through lane. Compaction takes place below the node, separate from
//! incoming edges, so a disappearing lane cannot cut across its endpoint.
use super::*;
use revgrove_graph::{Destination, Frame, Segment};
use std::{cell::Cell, cmp::Reverse, rc::Rc};

const LIGHT: [u32; revgrove_graph::COLOR_COUNT] = [
    0x2865cd, 0x13865d, 0x8f43bb, 0xa26805, 0xc7376b, 0x067e98, 0x7d7908, 0xba5129, 0x288d40,
    0x5e50d3,
];
const DARK: [u32; revgrove_graph::COLOR_COUNT] = [
    0x63a6ff, 0x37c899, 0xcb8cff, 0xeeae50, 0xfc819d, 0x35cce9, 0xc8c655, 0xf68d5c, 0x57d975,
    0x9990ff,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Node,
    Reveal(usize),
    Edge(usize),
    Bundle(usize, usize),
}

type P = Point<f32>;

#[derive(Debug, Clone, Copy)]
enum Shape {
    Rail(P, P),
    Shift(P, P, P, P, P, P),
    Arm(P, P, P),
    Bridge(P, P, P, P, P, P),
}

fn distance2(p: P, a: P, b: P) -> f32 {
    let d = b - a;
    let v = p - a;
    let t = ((v.x * d.x + v.y * d.y) / (d.x * d.x + d.y * d.y).max(0.001)).clamp(0., 1.);
    let e = v - d * t;
    e.x * e.x + e.y * e.y
}

fn arm_distance(p: P, a: P, b: P, c: P) -> f32 {
    let mut previous = a;
    let mut best = f32::MAX;
    for i in 1..=8 {
        let t = i as f32 / 8.;
        let point = a * ((1. - t) * (1. - t)) + b * (2. * (1. - t) * t) + c * (t * t);
        best = best.min(distance2(p, previous, point));
        previous = point;
    }
    best
}

impl Shape {
    fn distance(self, p: P) -> f32 {
        match self {
            Self::Rail(a, b) => distance2(p, a, b),
            Self::Shift(a, b, c, d, e, f) => distance2(p, a, b)
                .min(arm_distance(p, b, c, d))
                .min(arm_distance(p, d, e, f)),
            Self::Arm(a, b, c) => arm_distance(p, a, b, c),
            Self::Bridge(a, b, c, d, e, f) => arm_distance(p, a, b, c)
                .min(distance2(p, c, d))
                .min(arm_distance(p, d, e, f)),
        }
    }

    fn paint(self, w: &mut Window, origin: Point<Pixels>, ink: u32, stroke: f32) {
        let loc = |p: P| origin + point(px(p.x), px(p.y));
        if let Self::Rail(a, b) = self {
            w.paint_quad(fill(
                Bounds::new(
                    loc(a) - point(px(stroke / 2.), px(0.)),
                    size(px(stroke), px(b.y - a.y)),
                ),
                rgb(ink),
            ));
            return;
        }
        let mut path = PathBuilder::stroke(px(stroke));
        match self {
            Self::Shift(a, b, c, d, e, f) => {
                path.move_to(loc(a));
                path.line_to(loc(b));
                path.curve_to(loc(d), loc(c));
                path.curve_to(loc(f), loc(e));
            }
            Self::Arm(a, b, c) => {
                path.move_to(loc(a));
                path.curve_to(loc(c), loc(b));
            }
            Self::Bridge(a, b, c, d, e, f) => {
                path.move_to(loc(a));
                path.curve_to(loc(c), loc(b));
                path.line_to(loc(d));
                path.curve_to(loc(f), loc(e));
            }
            Self::Rail(..) => unreachable!(),
        }
        if let Ok(path) = path.build() {
            w.paint_path(path, rgb(ink));
        }
    }
}

// Sort the two directions of each fan independently. A straight crossing or
// lane shift has no common endpoint with the node and is drawn first.
fn group(line: &Segment) -> usize {
    if line.x1 == line.x2 {
        0
    } else if line.y2 == 0.5 {
        2 + usize::from(line.x1 > line.x2)
    } else if line.y1 == 0.5 {
        4 + usize::from(line.x2 > line.x1)
    } else {
        1
    }
}

fn tip_lane(line: &Segment) -> usize {
    if line.y2 == 0.5 { line.x1 } else { line.x2 }
}

struct Geometry {
    frame: Frame,
    view: Viewport,
    starts: [usize; 6],
    counts: [usize; 6],
    hidden: [usize; 6],
    bounds: Cell<Bounds<Pixels>>,
    hovered: Cell<Option<Hit>>,
}

impl Geometry {
    fn new(mut frame: Frame, view: Viewport) -> Self {
        let mut counts = [0; 6];
        let mut hidden = [0; 6];
        let mut starts = [0; 6];
        let mut ends = 0;
        let columns = view.columns();
        // The first part is already ordered and need not be sorted again.
        let rail_count = frame.segments.partition_point(|line| line.x1 == line.x2);
        if rail_count == frame.segments.len() {
            counts[0] = rail_count;
            return Self {
                frame,
                view,
                starts,
                counts,
                hidden,
                bounds: Cell::default(),
                hovered: Cell::default(),
            };
        }
        frame.segments[rail_count..]
            .sort_unstable_by_key(|line| (group(line), Reverse(line.x1.abs_diff(line.x2))));
        frame.segments.retain(|line| {
            let g = group(line);
            // Many off-screen arms in a single fan share a cropped trunk.
            // Draw that trunk once. Clicking it reveals more lanes instead
            // of choosing one invisible parent arbitrarily.
            if g >= 2 && !columns.contains(&tip_lane(line)) {
                hidden[g] += 1;
                if hidden[g] > 1 {
                    return false;
                }
            }
            if counts[g] == 0 {
                starts[g] = ends;
            }
            counts[g] += 1;
            ends += 1;
            true
        });
        Self {
            frame,
            view,
            starts,
            counts,
            hidden,
            bounds: Cell::default(),
            hovered: Cell::default(),
        }
    }

    fn x(&self, lane: usize) -> f32 {
        let range = self.view.columns();
        let delta = (lane as f32 - range.start as f32).clamp(-2., range.len() as f32 + 1.);
        11. + delta * PITCH
    }

    fn project(&self, i: usize, height: f32) -> Shape {
        let line = &self.frame.segments[i];
        let a = point(self.x(line.x1), line.y1 * height);
        let b = point(self.x(line.x2), line.y2 * height);
        let g = group(line);
        if g == 0 {
            return Shape::Rail(a, b);
        }
        if g == 1 {
            // Delay the bend until the node above the target lane is clear.
            let c = point(a.x, height * 0.72);
            let e = point(b.x, height * 0.82);
            return Shape::Shift(a, point(a.x, height * 0.47), c, (c + e) * 0.5, e, b);
        }
        let (start, end) = if line.y2 == 0.5 { (b, a) } else { (a, b) };
        let run = end.x - start.x;
        let rise = end.y - start.y;
        if run.abs() < PITCH * 1.5 {
            return Shape::Arm(start, point(end.x, start.y + rise * 0.33), end);
        }
        // The longest branches are closest to the node's horizontal axis.
        // Shorter ones peel off sooner and pass outside the longer arcs.
        let level = if self.counts[g] == 1 {
            0.40
        } else {
            0.18 + 0.54 * (i - self.starts[g]) as f32 / (self.counts[g] - 1) as f32
        };
        let y = start.y + rise * level;
        let shoulder = PITCH * 0.72 * run.signum();
        Shape::Bridge(
            start,
            point(start.x + shoulder * 0.52, y),
            point(start.x + shoulder, y),
            point(end.x - shoulder, y),
            point(end.x, y),
            end,
        )
    }

    fn pick(&self, cursor: Point<Pixels>) -> Option<Hit> {
        let b = self.bounds.get();
        if !b.contains(&cursor) || b.size.height <= px(0.) {
            return None;
        }
        let p = point(
            f32::from(cursor.x - b.left()),
            f32::from(cursor.y - b.top()),
        );
        let h = f32::from(b.size.height);
        let lane = self.frame.node.column;
        if self.view.columns().contains(&lane) {
            let center = point(self.x(lane), h * 0.5);
            if distance2(p, center, center) <= 7.5 * 7.5 {
                return Some(Hit::Node);
            }
        } else {
            let x = if lane < self.view.columns().start {
                p.x
            } else {
                f32::from(b.size.width) - p.x
            };
            if x < 9. && (h * 0.5 - p.y).abs() < 8. {
                return Some(Hit::Reveal(lane));
            }
        }
        let mut best = 4.25 * 4.25;
        let mut hit = None;
        for (i, line) in self.frame.segments.iter().enumerate() {
            let d = self.project(i, h).distance(p);
            if d <= best {
                let g = group(line);
                best = d;
                hit = if self.hidden[g] > 1 && i == self.starts[g] {
                    Some(Hit::Bundle(i, self.hidden[g]))
                } else {
                    Some(Hit::Edge(i))
                };
            }
        }
        hit
    }

    fn paint(&self, w: &mut Window, bounds: Bounds<Pixels>, style: Style) {
        self.bounds.set(bounds);
        let cursor = w.mouse_position();
        let hover = if style.allow_hints {
            self.pick(cursor)
        } else {
            None
        };
        self.hovered.set(hover);
        let h = f32::from(bounds.size.height);
        let Style {
            head,
            selected,
            allow_hints,
            mask,
            index,
            p,
        } = style;
        let background = if selected {
            p.sel
        } else if allow_hints && bounds.contains(&cursor) {
            p.hover
        } else {
            p.bg
        };
        let palette = if p.bg > 0x888888 { LIGHT } else { DARK };
        let ink = |i: usize| {
            let line = &self.frame.segments[i];
            if mask.as_ref().is_some_and(|m| !m.segment(line)) {
                p.line
            } else {
                palette[line.color]
            }
        };
        let first_arm = self.counts[0] + self.counts[1];
        for i in 0..first_arm {
            self.project(i, h).paint(w, bounds.origin, ink(i), 2.);
        }
        // Knock out the through lines before drawing the arms as a group.
        // Adjacent arms never erase one another.
        for i in first_arm..self.frame.segments.len() {
            let path = self.project(i, h);
            if matches!(path, Shape::Bridge(..)) {
                path.paint(w, bounds.origin, background, 4.8);
            }
        }
        for i in first_arm..self.frame.segments.len() {
            self.project(i, h).paint(w, bounds.origin, ink(i), 2.);
        }
        if let Some(Hit::Edge(i) | Hit::Bundle(i, _)) = hover {
            let line = &self.frame.segments[i];
            self.project(i, h)
                .paint(w, bounds.origin, palette[line.color], 3.4);
        }
        let node = self.frame.node;
        let color = if mask.as_ref().is_some_and(|m| !m.node(index)) {
            p.dim
        } else {
            palette[node.color]
        };
        let y = bounds.center().y;
        if !self.view.columns().contains(&node.column) {
            let right = node.column >= self.view.columns().end;
            let x = if right {
                bounds.right() - px(2.)
            } else {
                bounds.left() + px(2.)
            };
            let from = if right { x - px(4.) } else { x + px(4.) };
            let mut path = PathBuilder::stroke(px(if hover.is_some() { 3. } else { 2. }));
            path.move_to(point(from, y - px(4.)));
            path.line_to(point(x, y));
            path.line_to(point(from, y + px(4.)));
            if let Ok(path) = path.build() {
                w.paint_path(path, rgb(color));
            }
            return;
        }
        let center = point(bounds.left() + px(self.x(node.column)), y);
        let dot = |w: &mut Window, radius: f32, ink| {
            let r = px(radius);
            w.paint_quad(
                fill(
                    Bounds::new(center - point(r, r), size(r * 2., r * 2.)),
                    rgb(ink),
                )
                .corner_radii(r),
            );
        };
        let active = hover == Some(Hit::Node);
        let radius = if head {
            6.
        } else if node.is_merge || selected {
            5.
        } else {
            4.
        };
        if active || selected {
            dot(w, radius + 2., if active { p.accent } else { p.text });
            dot(w, radius + 1., background);
        } else {
            dot(w, radius + 1., background);
        }
        dot(w, radius, color);
        if head || node.is_merge {
            dot(w, radius - 2., background);
        }
        if head {
            dot(w, if node.is_merge { 1.25 } else { 2.25 }, color);
        }
        if selected {
            probe::selected_node(index, center, px(radius), w);
        }
    }
}

struct Style {
    head: bool,
    selected: bool,
    allow_hints: bool,
    mask: Option<Highlight>,
    index: usize,
    p: Colors,
}

pub(super) struct RowTarget {
    geo: Geometry,
    tab: u64,
    generation: u64,
    index: usize,
    commit: Arc<Commit>,
}

impl RowTarget {
    fn owner<'a>(&self, shell: &'a Shell) -> Option<&'a Tab> {
        shell.tabs.get(shell.active).filter(|t| {
            t.id == self.tab
                && t.panel.graph_generation == self.generation
                && t.viewport() == self.geo.view
                && t.visible.get(self.index) == Some(&self.index)
                && t.history
                    .commits
                    .get(self.index)
                    .is_some_and(|c| Arc::ptr_eq(c, &self.commit))
        })
    }

    fn destination<'a>(&self, t: &'a Tab, i: usize) -> Option<Destination<'a>> {
        let graph = &t.history.graph;
        let line = &self.geo.frame.segments[i];
        if line.y2 == 0.5 {
            graph.origin(line).map(Destination::Row)
        } else {
            graph.destination(line)
        }
    }

    pub(super) fn hits_node(&self, s: &Shell, cursor: Point<Pixels>) -> bool {
        self.owner(s).is_some() && self.geo.pick(cursor) == Some(Hit::Node)
    }

    fn label(&self, s: &Shell, cursor: Point<Pixels>) -> Option<String> {
        let t = self.owner(s)?;
        match self.geo.pick(cursor)? {
            Hit::Node => {
                let mut label = format!(
                    "{}  {}  ·  {} 个父提交\n{}\n单击查看关系和比较端点",
                    short(&self.commit.id),
                    self.commit.author,
                    self.commit.parents.len(),
                    self.commit.subject,
                );
                if !s.actions.readonly
                    && !t.demo
                    && t.repo.as_ref().is_some_and(|r| !r.bare)
                    && let Some(prefix) = self.commit.id.get(..12)
                {
                    label.push_str(&format!(
                        "\n双击节点或提交摘要，创建并切换到 head-{prefix}\n有未提交改动时仅创建分支"
                    ));
                }
                Some(label)
            }
            Hit::Reveal(_) => Some("定位被遮挡的提交节点".into()),
            Hit::Bundle(_, count) => Some(format!("{count} 条分支延伸到图外，点击横向浏览")),
            Hit::Edge(i) => match self.destination(t, i) {
                Some(Destination::Row(row)) => {
                    let target = t.history.commits.get(row)?;
                    let label = if row < self.index {
                        "子提交"
                    } else {
                        "父提交"
                    };
                    Some(format!(
                        "跳转到{label}  {}  ·  {}",
                        short(&target.id),
                        target.subject
                    ))
                }
                Some(Destination::Pending(oid)) => {
                    Some(format!("从未载入的父提交 {} 开始浏览", short(oid)))
                }
                None => Some("多条子分支在此汇合，点击查看子提交".into()),
            },
        }
    }

    // The parent row owns the single click listener. A graph hit consumes
    // that click even when a redraw invalidated the original lane view.
    pub(super) fn click(
        &self,
        s: &mut Shell,
        event: &ClickEvent,
        defer_relations: bool,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> bool {
        if event.modifiers().shift || event.modifiers().control || event.is_right_click() {
            return false;
        }
        let Some(hit) = self.geo.pick(event.position()) else {
            return false;
        };
        let Some(t) = self.owner(s) else { return true };
        if t.panel.selection.is_some() {
            return false;
        }
        match hit {
            Hit::Reveal(lane) => {
                let start = t.viewport().reveal(lane).columns().start;
                let t = &mut s.tabs[s.active];
                t.panel.set_first_column(start);
                t.report_history("graph-reveal");
            }
            Hit::Bundle(i, _) => {
                let delta = (self.geo.view.columns().len() as isize - 1).max(1);
                let right = group(&self.geo.frame.segments[i]) % 2 == 1;
                let start = t
                    .viewport()
                    .pan(if right { delta } else { -delta })
                    .columns()
                    .start;
                let t = &mut s.tabs[s.active];
                t.panel.set_first_column(start);
                t.report_history("graph-bundle");
            }
            Hit::Edge(i) => match self.destination(t, i) {
                Some(Destination::Row(row)) => {
                    let t = &mut s.tabs[s.active];
                    t.visit_commit(row, false, &s.jobs);
                    t.list_scroll.scroll_to_item(row, ScrollStrategy::Center);
                    t.report_history("graph-line");
                }
                Some(Destination::Pending(oid)) if !t.demo => {
                    let oid = oid.to_owned();
                    s.jump(&oid, w, cx);
                }
                None if !t.demo => s.open_relations(self.commit.id.clone(), w, cx),
                _ => return false,
            },
            Hit::Node => {
                let t = &mut s.tabs[s.active];
                t.visit_commit(self.index, false, &s.jobs);
                t.focus_history_pages();
                t.report_history("graph-node");
                if !t.demo && !defer_relations && event.click_count() == 1 {
                    s.open_relations(self.commit.id.clone(), w, cx);
                }
            }
        }
        s.focus.focus(w, cx);
        cx.stop_propagation();
        cx.notify();
        true
    }
}

impl Tab {
    fn scroll_graph(
        &mut self,
        shown: HistoryFrame,
        event: &ScrollEvent,
        now: Instant,
    ) -> Option<bool> {
        if !shown.same_list(self.history_frame()) || self.show_local || self.panel.picker.is_some()
        {
            return None;
        }
        // A single paint can receive many deltas. Always start at the column
        // reached by the last event, including any intervening arrow click.
        let view = self.viewport();
        let previous = self.panel.pan_remainder.take();
        if event.touch_phase == TouchPhase::Cancelled
            || view.columns().len() == self.history.graph.width()
        {
            return None;
        }
        let previous = previous
            .filter(|(frame, _)| event.touch_phase != TouchPhase::Started && frame.same_list(shown))
            .map(|(_, remainder)| remainder);
        let delta = event.delta.pixel_delta(px(PITCH));
        let (next, remaining) = pan::scroll(
            view,
            previous,
            (delta.x.into(), delta.y.into()),
            event.delta.precise(),
            event.modifiers.shift,
            now,
        )?;
        if event.touch_phase != TouchPhase::Ended {
            self.panel.pan_remainder = remaining.map(|rest| (shown, rest));
        }
        self.panel.first_column = next.columns().start;
        Some(next != view)
    }
}

// GPUI's uniform list remaps pure X to Y before its parent gets the event.
// Paint one non-occluding scroll listener last so it can claim horizontal
// input first, without per-row listeners.
pub(super) fn scroll_surface(shown: HistoryFrame, wide: bool, cx: &Context<Shell>) -> Div {
    div()
        .absolute()
        .inset_0()
        .on_scroll(cx.listener(move |s, event: &ScrollEvent, w, cx| {
            if s.overview || !s.can_open() {
                return;
            }
            s.note_history_scroll(shown, w, cx);
            let Some(t) = s.tabs.get_mut(s.active) else {
                return;
            };
            if wide
                && !s.settings.history_columns.hide_graph
                && let Some(moved) = t.scroll_graph(shown, event, Instant::now())
            {
                cx.stop_propagation();
                if moved {
                    t.report_history("graph-scroll");
                    cx.notify();
                }
            }
        }))
}

pub(super) fn graph(
    t: &Tab,
    index: usize,
    view: Viewport,
    frame: Frame,
    p: Colors,
    allow_hints: bool,
    cx: &Context<Shell>,
) -> (impl IntoElement, Rc<RowTarget>) {
    let commit = t.history.commits[index].clone();
    let style = Style {
        head: t.repo.as_ref().and_then(|r| r.head.as_ref()) == Some(&commit.id),
        selected: t.row_selected(index),
        allow_hints,
        mask: t.high.clone(),
        index,
        p,
    };
    let target = Rc::new(RowTarget {
        geo: Geometry::new(frame, view),
        tab: t.id,
        generation: t.panel.graph_generation,
        index,
        commit,
    });
    let paint = target.clone();
    let hover = target.clone();
    let click = target.clone();
    let shell = cx.weak_entity();
    let id: ElementId = ("graph-row", index).into();
    let drawing = probe::instrument(div().id(id.clone()), &id)
        .relative()
        .w(t.panel.graph_width(view))
        .h_full()
        .flex_shrink_0()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    w.with_content_mask(Some(ContentMask { bounds }), |w| {
                        paint.geo.paint(w, bounds, style)
                    })
                },
            )
            .size_full(),
        )
        .on_mouse_move(cx.listener(move |_, ev: &MouseMoveEvent, _, cx| {
            let next = hover.geo.pick(ev.position);
            if hover.geo.hovered.replace(next) != next {
                cx.notify();
            }
        }))
        .on_hover(cx.listener(|_, _, _, cx| cx.notify()))
        .when(allow_hints, |d| {
            d.tooltip(move |w, cx| {
                let label = shell
                    .upgrade()
                    .and_then(|shell| target.label(shell.read(cx), w.mouse_position()))
                    .unwrap_or_else(|| {
                        "点击节点查看关系，点击连线跳转。按住 Shift 滚轮横向浏览".to_owned()
                    });
                tip(label, p)(w, cx)
            })
        });
    (drawing, click)
}

#[cfg(test)]
mod tests {
    use super::PITCH;
    use super::{
        Arc, Bounds, Columns, Destination, Geometry, Graph, Hit, Instant, ScrollDelta, ScrollEvent,
        Shape, Tab, TouchPhase, point, px, size,
    };

    fn octopus(n: usize) -> Graph {
        let mut graph = Graph::default();
        let parents = (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        graph.push("head", &parents);
        graph
    }

    fn swipe(x: f32, phase: TouchPhase) -> ScrollEvent {
        ScrollEvent {
            delta: ScrollDelta::Pixels(point(px(x), px(0.))),
            touch_phase: phase,
            ..Default::default()
        }
    }

    #[test]
    fn same_frame_scroll_uses_live_columns_and_respects_touch_phases() {
        use TouchPhase::*;
        let mut t = Tab::default();
        Arc::get_mut(&mut t.history).unwrap().graph = octopus(64);
        let shown = t.history_frame();
        let now = Instant::now();
        for (dx, phase, result) in [
            (-13., Started, Some(false)),
            (-1., Started, Some(false)),
            (-13., Moved, Some(true)),
            (-27., Moved, Some(true)),
            (-1., Ended, Some(true)),
            (-13., Started, Some(false)),
            (0., Ended, None),
            (-1., Moved, Some(false)),
            (-13., Cancelled, None),
            (-13., Moved, Some(false)),
        ] {
            assert_eq!(t.scroll_graph(shown, &swipe(dx, phase), now), result);
        }
        assert_eq!(t.viewport().columns(), 3..9);
        assert_eq!(t.history_frame(), shown);
    }

    #[test]
    fn pending_scroll_cannot_follow_a_filter_tab_resize_or_manual_pan() {
        let mut t = Tab::default();
        Arc::get_mut(&mut t.history).unwrap().graph = octopus(64);
        let now = Instant::now();
        let drag =
            |t: &mut Tab, x| t.scroll_graph(t.history_frame(), &swipe(x, TouchPhase::Moved), now);
        let old = t.history_frame();
        assert_eq!(drag(&mut t, -13.), Some(false));
        t.visited += 1;
        assert_eq!(drag(&mut t, -1.), Some(false));
        assert_eq!(
            t.scroll_graph(old, &swipe(-14., TouchPhase::Moved), now),
            None
        );
        t.panel.filter.next();
        assert_eq!(drag(&mut t, -13.), Some(false));
        t.fit_history(500., Columns::default());
        assert_eq!(drag(&mut t, -1.), Some(false));
        t.panel.set_first_column(4);
        assert_eq!(drag(&mut t, -13.), Some(false));
        assert_eq!(t.viewport().columns(), 4..13);
    }

    fn project(graph: &Graph, row: usize, column: usize, count: usize, h: f32) -> Geometry {
        let view = graph.viewport(column, count);
        let frame = graph.frames(row..row + 1, view).next().unwrap();
        let g = Geometry::new(frame, view);
        g.bounds.set(Bounds::new(
            point(px(0.), px(0.)),
            size(px(10. + count as f32 * PITCH), px(h)),
        ));
        g
    }

    #[test]
    fn distinct_fan_channels_and_hover_targets_at_all_densities() {
        let graph = octopus(5);
        for h in [24., 28., 34.] {
            let g = project(&graph, 0, 0, 5, h);
            assert_eq!(g.pick(point(px(11.), px(h * 0.5))), Some(Hit::Node));
            let mut channels = Vec::new();
            for i in 0..5 {
                if let Shape::Bridge(_, _, c, d, _, _) = g.project(i, h) {
                    channels.push(c.y);
                    assert!(c.x < d.x && c.y > h * 0.5 && c.y < h);
                }
            }
            assert_eq!(channels.len(), 3);
            assert!(channels.windows(2).all(|ys| ys[1] - ys[0] > 1.9));
            for lane in 0..5 {
                let Some(Hit::Edge(i)) = g.pick(point(px(g.x(lane)), px(h - 1.))) else {
                    panic!("lane {lane} should have its own clickable endpoint");
                };
                assert_eq!(
                    graph.destination(&g.frame.segments[i]),
                    Some(Destination::Pending(&lane.to_string()))
                );
            }
        }
    }

    #[test]
    fn hidden_endpoints_are_bundled_without_picking_a_random_parent() {
        let graph = octopus(512);
        let g = project(&graph, 0, 0, 6, 28.);
        assert_eq!(g.hidden[5], 506);
        assert_eq!(g.frame.segments.len(), 7);
        assert!(matches!(
            g.pick(point(px(82.), px(16.5))),
            Some(Hit::Bundle(_, 506))
        ));
        let panned = project(&graph, 0, 50, 6, 28.);
        assert_eq!(panned.pick(point(px(4.), px(14.))), Some(Hit::Reveal(0)));
        for lane in 50..56 {
            let Some(Hit::Edge(i)) = panned.pick(point(px(panned.x(lane)), px(27.))) else {
                panic!("panning should unfold lane {lane}");
            };
            assert_eq!(panned.frame.segments[i].x2, lane);
        }
        assert_eq!(panned.pick(point(px(2.), px(29.))), None);
    }

    #[test]
    fn lane_compaction_stays_clear_of_the_node() {
        let mut graph = octopus(3);
        graph.push("0", &[]);
        let g = project(&graph, 1, 0, 3, 24.);
        for i in 0..g.frame.segments.len() {
            let shape = g.project(i, 24.);
            if matches!(shape, Shape::Shift(..)) {
                assert!(shape.distance(point(11., 12.)) > 8. * 8.);
            }
        }
    }

    #[test]
    fn manual_width_reserves_subject_room_and_reveals_previous_selection() {
        let mut t = Tab::default();
        let graph = &mut Arc::get_mut(&mut t.history).unwrap().graph;
        *graph = octopus(64);
        graph.push("16", &[]);
        t.selected = Some(1);
        t.fit_history(1250., Columns::default());
        assert_eq!(t.viewport().columns(), 0..24);
        let wide = Columns {
            graph_lanes: usize::MAX,
            ..Default::default()
        };
        t.fit_history(750., wide);
        assert!(f32::from(t.panel.graph_width(t.viewport())) <= 750. * 0.57);
        t.fit_history(
            500.,
            Columns {
                graph_lanes: 2,
                ..Default::default()
            },
        );
        assert_eq!(t.viewport().columns().len(), 6);
        assert!(t.viewport().columns().contains(&16));
        t.fit_history(500., Columns::default());
        assert_eq!(t.viewport().columns().len(), 9);
        assert!(t.viewport().columns().contains(&16));
    }
}
