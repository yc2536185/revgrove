use super::*;
use std::collections::BTreeSet;

fn push(g: &mut Graph, id: &str, parents: &[&str]) {
    let parents = parents.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    g.push(id, &parents);
}

fn check_geometry(g: &Graph) {
    let mut bottom = BTreeSet::new();
    for row in g.visible(0..usize::MAX) {
        assert!(row.column < row.width && row.width <= g.width());
        assert!(row.color < COLOR_COUNT);
        let mut top = BTreeSet::new();
        let mut next = BTreeSet::new();
        for line in &row.segments {
            assert!(line.x1 < row.width && line.x2 < row.width);
            assert!(line.color < COLOR_COUNT);
            assert!(line.y1 < line.y2);
            if line.y1 == 0. {
                assert!(top.insert((line.x1, line.color)));
            } else {
                assert_eq!((line.x1, line.y1), (row.column, 0.5));
            }
            if line.y2 == 1. {
                next.insert((line.x2, line.color));
            } else {
                assert_eq!((line.x2, line.y2), (row.column, 0.5));
            }
        }
        assert_eq!(top, bottom, "discontinuity at a row boundary");
        bottom = next;
    }
    assert_eq!(bottom, g.pending().map(|p| (p.column, p.color)).collect());
}

#[test]
fn worker_batches_resolve_prior_routes_without_rebuilding_or_recoloring() {
    let mut direct = Graph::default();
    let mut paged = Graph::default();
    let mut batch = paged.begin_batch();
    // Shared lane joins and compaction both cross page boundaries.
    for i in 0..170 {
        let id = i.to_string();
        let parents = [i + 1 + i % 3, i + 5, i + 10]
            .into_iter()
            .take(1 + i % 3)
            .filter(|p| *p < 170)
            .map(|p| p.to_string())
            .collect::<Vec<_>>();
        direct.push(&id, &parents);
        batch.push(&id, &parents, Ancestry::All);
        if i % 7 == 0 || i == 169 {
            let old = paged.visible(0..paged.len()).to_vec();
            assert!(paged.append_batch(batch));
            assert_eq!(paged.visible(0..old.len()), old);
            assert_eq!(
                paged.visible(0..paged.len()),
                direct.visible(0..direct.len())
            );
            assert_eq!(paged.width(), direct.width());
            assert!(paged.pending().eq(direct.pending()));
            for mode in [Ancestry::All, Ancestry::FirstParent] {
                let a = direct.highlight(&[0, i / 2], mode);
                let b = paged.highlight(&[0, i / 2], mode);
                for (index, row) in paged.visible(0..paged.len()).iter().enumerate() {
                    assert_eq!(a.node(index), b.node(index));
                    for line in &row.segments {
                        assert_eq!(a.segment(line), b.segment(line));
                    }
                }
            }
            batch = paged.begin_batch();
        }
    }
    check_geometry(&paged);
    assert_eq!(paged.pending().len(), 0);
}

#[test]
fn stale_or_cancelled_worker_result_cannot_rewire_the_graph() {
    let mut graph = Graph::default();
    push(&mut graph, "start", &["next"]);
    let mut abandoned = graph.begin_batch();
    abandoned.push("next", &[], Ancestry::All);
    drop(abandoned);
    assert_eq!(graph.pending().next().unwrap().oid, "next");
    let mut stale = graph.begin_batch();
    stale.push("next", &[], Ancestry::All);
    let mut other = Graph::default();
    push(&mut other, "tip", &["different"]);
    assert!(!other.append_batch(stale));
    assert_eq!(other.pending().next().unwrap().oid, "different");
    let mut stale = graph.begin_batch();
    stale.push("next", &[], Ancestry::All);
    push(&mut graph, "next", &["root"]);
    assert!(!graph.append_batch(stale));
    graph.push("root", &[]);
    assert!(graph.highlight(&[0], Ancestry::All).node(2));
    check_geometry(&graph);
}

#[test]
fn first_parent_batches_keep_merge_markers_without_phantom_lanes() {
    let mut graph = Graph::default();
    graph.push_with(
        "head",
        &["branch".into(), "topic".into()],
        Ancestry::FirstParent,
    );
    assert!(graph.row(0).unwrap().is_merge);
    assert_eq!(graph.pending().len(), 1);
    let mut page = graph.begin_batch();
    page.push(
        "branch",
        &["root".into(), "other".into()],
        Ancestry::FirstParent,
    );
    page.push("root", &[], Ancestry::FirstParent);
    assert!(graph.append_batch(page));
    assert_eq!(graph.pending().len(), 0);
    assert_eq!(graph.width(), 1);
    assert!(graph.row(1).unwrap().is_merge);
    assert!(graph.highlight(&[0], Ancestry::All).node(2));
    check_geometry(&graph);
}

#[test]
fn horizontal_window_keeps_crossings_and_clamps_both_edges() {
    let mut graph = Graph::default();
    assert_eq!(graph.viewport(7, 12).columns(), 0..0);
    let parents = (0..100).map(|i| i.to_string()).collect::<Vec<_>>();
    graph.push("tip", &parents);
    let viewport = graph.viewport(42, 10);
    assert_eq!(viewport.columns(), 42..52);
    assert_eq!(viewport.reveal(43), viewport);
    assert_eq!(viewport.reveal(70).columns(), 65..75);
    assert_eq!(viewport.reveal(99).columns(), 90..100);
    assert_eq!(viewport.pan(isize::MIN).columns(), 0..10);
    assert_eq!(viewport.pan(isize::MAX).columns(), 90..100);
    assert!(viewport.intersects(&graph.row(0).unwrap().segments[99]));
    assert!(!viewport.intersects(&graph.row(0).unwrap().segments[41]));
    graph.push("0", &[]);
    let to_left = graph.row(1).unwrap().segments[42];
    assert!(viewport.intersects(&to_left));
    assert!(!graph.viewport(0, 0).intersects(&to_left));
    assert_eq!(graph.viewport(1000, 1000).columns(), 0..100);
}

#[test]
fn empty_graph_isolated_root_and_clipping() {
    let mut g = Graph::default();
    assert!(g.is_empty());
    assert_eq!(g.width(), 0);
    assert!(g.visible(0..100).is_empty());
    g.push("root", &[]);
    assert_eq!(g.width(), 1);
    assert_eq!(g.row(0).unwrap().column, 0);
    assert!(g.row(0).unwrap().segments.is_empty());
    assert!(g.row(1).is_none());
    assert_eq!(g.visible(0..usize::MAX).len(), 1);
    assert!(g.visible(usize::MAX..usize::MAX).is_empty());
    assert!(!g.highlight(&[], Ancestry::All).node(0));
    check_geometry(&g);
}

#[test]
fn roots_compact_the_remaining_lanes_without_recoloring() {
    let mut g = Graph::default();
    push(&mut g, "merge", &["a", "b", "c"]);
    let colors: Vec<_> = g.pending().map(|p| p.color).collect();
    assert_eq!(colors, [0, 1, 2]);
    assert!(g.row(0).unwrap().is_merge);
    g.push("b", &[]);
    assert_eq!(g.row(1).unwrap().column, 1);
    assert_eq!(g.row(1).unwrap().width, 3);
    let shift = &g.row(1).unwrap().segments[2];
    assert_eq!((shift.x1, shift.x2, shift.color), (2, 1, colors[2]));
    g.push("c", &[]);
    assert_eq!(g.row(2).unwrap().color, colors[2]);
    g.push("a", &[]);
    assert_eq!(g.row(3).unwrap().width, 1);
    assert_eq!(g.pending().len(), 0);
    check_geometry(&g);
}

#[test]
fn joined_route_highlights_only_below_the_join() {
    let mut g = Graph::default();
    push(&mut g, "tip", &["left", "right"]);
    push(&mut g, "left", &["base", "right"]);
    push(&mut g, "right", &["base"]);
    g.push("base", &[]);
    let before = g.visible(0..4).to_vec();
    let both = g.highlight(&[1], Ancestry::All);
    let first = g.highlight(&[1], Ancestry::FirstParent);
    assert_eq!(
        (0..4).map(|i| both.node(i)).collect::<Vec<_>>(),
        [false, true, true, true]
    );
    assert_eq!(
        (0..4).map(|i| first.node(i)).collect::<Vec<_>>(),
        [false, true, false, true]
    );
    let left = g.row(1).unwrap();
    for s in &left.segments {
        assert_eq!(both.segment(s), s.y1 == 0.5);
        assert_eq!(first.segment(s), s.y1 == 0.5 && s.x2 == 0);
    }
    let right = g.row(2).unwrap();
    assert!(right.segments.iter().all(|s| both.segment(s)));
    assert!(
        right
            .segments
            .iter()
            .all(|s| first.segment(s) == (s.x1 == 0))
    );
    assert_eq!(g.row(3).unwrap().segments.len(), 2);
    assert_eq!(g.visible(0..4), before);
    check_geometry(&g);
}

#[test]
fn pages_never_rewrite_the_prefix_even_with_criss_cross_merges() {
    let history = [
        ("a", vec!["b", "c", "d"]),
        ("b", vec!["e", "d"]),
        ("c", vec!["f", "e"]),
        ("d", vec!["f", "e"]),
        ("e", vec!["g"]),
        ("f", vec!["g"]),
        ("g", vec![]),
        ("unrelated", vec!["truncated"]),
    ]
    .map(|(id, names)| (id, names.into_iter().map(String::from).collect::<Vec<_>>()));
    let commits = |range: Range<usize>| {
        history[range]
            .iter()
            .map(|(id, parents)| (*id, parents.as_slice()))
    };
    let mut full = Graph::default();
    full.extend(commits(0..history.len()));
    for boundary in 0..=history.len() {
        let mut paged = Graph::default();
        paged.extend(commits(0..boundary));
        check_geometry(&paged);
        let saved = paged.visible(0..boundary).to_vec();
        let previous = paged.highlight(&[0], Ancestry::All);
        paged.extend(commits(boundary..history.len()));
        assert_eq!(paged.visible(0..boundary), saved);
        assert_eq!(paged.visible(0..paged.len()), full.visible(0..full.len()));
        assert_eq!(paged.width(), full.width());
        assert!(!previous.node(boundary));
        let updated = paged.highlight(&[0], Ancestry::All);
        assert!((0..7).all(|i| updated.node(i)));
        assert!(!updated.node(7));
        assert_eq!(paged.pending().len(), 1);
        assert_eq!(paged.pending().next().unwrap().oid, "truncated");
        check_geometry(&paged);
    }
}

#[test]
fn wide_octopus_uses_all_colors_and_resolves_every_lane() {
    let mut g = Graph::default();
    let parents: Vec<_> = (0..512).map(|id| format!("{id:064x}")).collect();
    g.push("octopus", &parents);
    assert_eq!(g.width(), parents.len());
    let mut counts = [0; COLOR_COUNT];
    for lane in g.pending() {
        counts[lane.color] += 1;
        assert_eq!(lane.oid, parents[lane.column]);
    }
    assert!(counts.iter().all(|n| *n == 51 || *n == 52));
    for parent in parents.iter().rev() {
        g.push(parent, &[]);
    }
    let selected = g.highlight(&[0], Ancestry::FirstParent);
    assert!(selected.node(512));
    assert!((1..512).all(|i| !selected.node(i)));
    assert_eq!(g.pending().len(), 0);
    check_geometry(&g);
}

#[test]
fn independent_ancestry_walk_agrees_with_routes_and_outgoing_edges() {
    // Deterministic DAG with unrelated tips, shared ancestors and deep joins.
    const N: usize = 137;
    let mut graph = Graph::default();
    let mut dag = Vec::new();
    for i in 0..N {
        let mut ids = vec![i + 1 + i % 5, i + 8 + i % 7, i + 20];
        ids.truncate(1 + i % 3);
        ids.retain(|&j| j < N);
        let parents = ids.iter().map(usize::to_string).collect::<Vec<_>>();
        graph.push(&i.to_string(), &parents);
        dag.push(ids);
    }
    assert_eq!(graph.pending().len(), 0);
    check_geometry(&graph);
    for mode in [Ancestry::All, Ancestry::FirstParent] {
        for start in 0..N {
            let mut expected = [false; N];
            expected[start] = true;
            expected[13] = true;
            let highlight = graph.highlight(&[start, 13, 13, usize::MAX], mode);
            for (i, ids) in dag.iter().enumerate() {
                assert_eq!(highlight.node(i), expected[i]);
                let row = graph.row(i).unwrap();
                let mut outgoing = row.segments.iter().filter(|s| s.y1 == 0.5);
                for (j, &parent) in ids.iter().enumerate() {
                    let marked = expected[i] && (j == 0 || mode == Ancestry::All);
                    assert_eq!(highlight.segment(outgoing.next().unwrap()), marked);
                    expected[parent] |= marked;
                }
                assert!(outgoing.next().is_none());
            }
        }
    }
}

fn check_frames(dense: &Graph, compact: &CompactGraph, start: usize, view: Viewport) {
    assert_eq!(dense.width(), compact.width());
    assert!(dense.pending().eq(compact.pending()));
    let end = start.saturating_add(63);
    let rows = dense.visible(start..end);
    let frames = compact.frames(start..end, view);
    assert_eq!(rows.len(), frames.len());
    let a = dense.highlight(&[start, start / 2], Ancestry::All);
    let b = compact.highlight(&[start, start / 2], Ancestry::All);
    for (i, (row, frame)) in rows.iter().zip(frames).enumerate() {
        assert_eq!(frame.node, Node::from(row));
        assert_eq!(compact.row(i + start), Some(frame.node));
        assert_eq!(a.node(i + start), b.node(i + start));
        let as_set = |lines: &[Segment], mask: &Highlight| {
            let mut lines = lines
                .iter()
                .filter(|line| view.intersects(line))
                .map(|line| {
                    (
                        line.x1,
                        line.x2,
                        line.y1.to_bits(),
                        line.y2.to_bits(),
                        line.color,
                        line.route,
                        mask.segment(line),
                    )
                })
                .collect::<Vec<_>>();
            lines.sort_unstable();
            lines
        };
        assert!(frame.segments.iter().all(|line| view.intersects(line)));
        assert_eq!(as_set(&frame.segments, &b), as_set(&row.segments, &a));
    }
}

#[test]
fn compact_frames_match_dense_geometry_across_partial_views_and_page_boundaries() {
    for ancestry in [Ancestry::All, Ancestry::FirstParent] {
        let mut dense = Graph::default();
        let mut compact = CompactGraph::default();
        let mut batch = compact.begin_batch();
        let mut previous = 0;
        for i in 0..701 {
            let targets: Vec<_> = if i == 0 {
                (1..=512).chain([2, 1]).collect()
            } else if i < 512 {
                vec![i + 512, i + 13, i + 15, i + 24]
            } else {
                vec![i + 2, i + 4]
            };
            let parents = targets.iter().map(ToString::to_string).collect::<Vec<_>>();
            dense.push_with(&i.to_string(), &parents, ancestry);
            batch.push(&i.to_string(), &parents, ancestry);
            if i % 37 == 0 || i == 700 {
                let old_view = compact.viewport(i / 4, 24);
                let old = compact.frames(0..previous, old_view).collect::<Vec<_>>();
                assert!(compact.append_batch(batch));
                assert!(compact.frames(0..previous, old_view).eq(old));
                assert_eq!(dense.len(), compact.len());
                for (offset, capacity) in [(0, usize::MAX), (200, 20), (i * 3, 6), (0, 0)] {
                    let view = compact.viewport(offset, capacity);
                    check_frames(&dense, &compact, previous, view);
                    check_frames(&dense, &compact, i / 3, view);
                }
                previous = compact.len();
                batch = compact.begin_batch();
            }
        }
        check_frames(&dense, &compact, usize::MAX, compact.viewport(0, 8));
    }
}

#[test]
fn compact_shared_routes_resolve_pending_then_loaded_destinations() {
    let mut graph = CompactGraph::default();
    graph.push("merge", &["left".into(), "right".into()]);
    let line = graph
        .frames(0..1, graph.viewport(0, 2))
        .next()
        .unwrap()
        .segments[1];
    let mut stale = graph.begin_batch();
    stale.push("right", &[], Ancestry::All);
    assert_eq!(graph.origin(&line), Some(0));
    for i in 0..16 {
        let mut page = graph.begin_batch();
        let from = if i == 0 {
            "left".to_string()
        } else {
            i.to_string()
        };
        page.push(&from, &[(i + 1).to_string(), "right".into()], Ancestry::All);
        assert!(graph.append_batch(page));
        assert_eq!(
            graph.destination(&line),
            Some(Destination::Pending("right"))
        );
    }
    assert!(!graph.append_batch(stale));
    graph.push("right", &["16".into()]);
    assert_eq!(graph.destination(&line), Some(Destination::Row(17)));
    let shared = graph.frames(17..18, graph.viewport(0, 2)).next().unwrap();
    let shared = shared
        .segments
        .iter()
        .find(|s| s.x1 == 1 && s.y1 == 0.)
        .unwrap();
    assert_eq!(graph.origin(shared), None);
    graph.push("16", &[]);
    assert!(graph.pending().next().is_none());
    assert!(graph.highlight(&[0], Ancestry::All).node(18));
    let mut dense = Graph::default();
    assert!(!dense.append_batch(CompactGraph::default().begin_batch()));
    assert!(!CompactGraph::default().append_batch(dense.begin_batch()));
}

#[test]
fn compact_vertical_storage_grows_with_turns_not_rows_times_width() {
    let mut graph = CompactGraph::default();
    let mut dense = Graph::default();
    let parents = (0..64).map(|i| i.to_string()).collect::<Vec<_>>();
    graph.push("merge", &parents);
    dense.push("merge", &parents);
    for i in 0..2_000 {
        let mut page = graph.begin_batch();
        let parents = [(i + 64).to_string()];
        page.push(&i.to_string(), &parents, Ancestry::All);
        assert!(graph.append_batch(page));
        dense.push(&i.to_string(), &parents);
    }
    let stats = graph.storage();
    assert!(stats.row_and_line_bytes < dense.storage().row_and_line_bytes / 10);
    assert_eq!(stats.curves_and_explicit_lines, 63);
    assert_eq!(stats.vertical_runs, 2_064);
    check_frames(&dense, &graph, 1_950, graph.viewport(20, 40));
}

fn verify_wide(dense: &Graph, compact: &CompactGraph) {
    assert_eq!(compact.len(), dense.len());
    assert_eq!(compact.width(), dense.width());
    assert!(dense.pending().eq(compact.pending()));
    let mut origins = vec![None; dense.routes.len()];
    for (i, row) in dense.rows.iter().enumerate() {
        for r in row.parents.clone() {
            origins[r] = Some(i);
        }
    }
    let mut expected_destinations = vec![None; dense.routes.len()];
    for lane in &dense.lanes {
        expected_destinations[lane.route] = Some(Destination::Pending(&lane.target));
    }
    for (i, route) in dense.routes.iter().enumerate().rev() {
        match *route {
            End::Pending => {}
            End::Node(index) => expected_destinations[i] = Some(Destination::Row(index)),
            End::Join(next) => expected_destinations[i] = expected_destinations[next],
        }
    }
    let view = compact.viewport(0, usize::MAX);
    let mut frames = compact.frames(0..dense.len(), view);
    let selections = [0, 17, 159, dense.len() / 2];
    let masks = [Ancestry::All, Ancestry::FirstParent].map(|mode| {
        (
            dense.highlight(&selections, mode),
            compact.highlight(&selections, mode),
        )
    });
    for (i, row) in dense.rows.iter().enumerate() {
        let got = frames.next().unwrap();
        assert_eq!(got.node, Node::from(row));
        let mut expected = row.segments.clone();
        // Compact rendering always emits straight segments by column first
        // and curves in source order. Compare the complete ordered vectors.
        expected.sort_by_key(|l| if l.x1 == l.x2 { l.x1 } else { usize::MAX });
        assert_eq!(got.segments, expected, "row {i}");
        for (a, b) in &masks {
            assert_eq!(a.node(i), b.node(i));
        }
        for line in &got.segments {
            assert_eq!(compact.origin(line), origins[line.route]);
            assert_eq!(compact.destination(line), expected_destinations[line.route]);
            for (a, b) in &masks {
                assert_eq!(a.segment(line), b.segment(line));
            }
        }
    }
    assert!(frames.next().is_none());
    for start in (0..dense.len()).step_by(59) {
        check_frames(
            dense,
            compact,
            start,
            compact.viewport(start % compact.width(), 13),
        );
    }
}

#[test]
fn wide_layout_matches_dense_every_row_route_and_click_through_page_changes() {
    for ancestry in [Ancestry::All, Ancestry::FirstParent] {
        let mut dense = Graph::default();
        let mut compact = CompactGraph::default();
        let mut paged = CompactGraph::default();
        let mut batch = paged.begin_batch();
        let mut old = 0;
        const END: usize = 1093;
        const LANES: usize = 173;
        for i in 0..=END {
            let mut edges = Vec::new();
            if i < END && (i < LANES || i % 163 != 0) {
                edges.push((i + LANES).min(END));
                if i > LANES && i % 29 == 0 {
                    edges[0] = END
                }
                if i % 11 == 0 {
                    edges.push(i + 1)
                }
                if i % 37 == 0 {
                    edges.push(edges[0])
                }
                if i > LANES && i % 73 == 0 {
                    edges.extend([i + 1, (i + 97).min(END), END]);
                }
            }
            let oid = i.to_string();
            let parents = edges.iter().map(ToString::to_string).collect::<Vec<_>>();
            dense.push_with(&oid, &parents, ancestry);
            compact.push_with(&oid, &parents, ancestry);
            batch.push(&oid, &parents, ancestry);
            if matches!(
                i,
                126 | 127 | 128 | 129 | 164 | 166 | 171 | 172 | 173 | 449 | 911 | END
            ) {
                let view = paged.viewport(96, 24);
                let previous = paged.frames(0..old, view).collect::<Vec<_>>();
                assert!(paged.append_batch(batch));
                assert!(paged.frames(0..old, view).eq(previous));
                assert_eq!(paged.width(), compact.width());
                assert!(
                    paged
                        .frames(old..i + 1, view)
                        .eq(compact.frames(old..i + 1, view))
                );
                check_frames(&dense, &paged, old, paged.viewport(0, usize::MAX));
                old = i + 1;
                batch = paged.begin_batch();
            }
        }
        assert!(compact.width() >= wide::THRESHOLD);
        verify_wide(&dense, &compact);
        verify_wide(&dense, &paged);
    }
}

#[test]
fn wide_join_and_collapse_survive_abandoned_stale_and_empty_batches() {
    let mut dense = Graph::default();
    let mut graph = CompactGraph::default();
    for i in 0..200 {
        let oid = format!("n{i}");
        let parents = [format!("p{i}")];
        dense.push(&oid, &parents);
        graph.push(&oid, &parents);
    }
    let mut cancelled = graph.begin_batch();
    cancelled.push("p1", &["ignore".into()], Ancestry::All);
    drop(cancelled);
    verify_wide(&dense, &graph);
    let mut stale = graph.begin_batch();
    stale.push("p2", &["ignore".into()], Ancestry::All);
    for (id, parents) in [
        ("p8", vec!["shared", "p30"]),
        ("p11", vec!["shared", "fresh"]),
        ("p10", vec!["next", "shared"]),
        ("shared", vec!["trunk"]),
        ("next", vec![]),
        ("p180", vec!["trunk", "fresh", "p20"]),
    ] {
        let input = parents.into_iter().map(String::from).collect::<Vec<_>>();
        dense.push(id, &input);
        let mut batch = graph.begin_batch();
        batch.push(id, &input, Ancestry::All);
        assert!(graph.append_batch(batch));
        verify_wide(&dense, &graph);
    }
    assert!(!graph.append_batch(stale));
    let empty = graph.begin_batch();
    assert!(graph.append_batch(empty));
    verify_wide(&dense, &graph);
}
