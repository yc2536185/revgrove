//! Run with cargo bench -p revgrove-graph --bench history.
//! Build timing excludes generating Git-like OIDs and parent lists.

use revgrove_graph::{Ancestry, CompactGraph, Frame, Graph, Node, Storage};
use std::hint::black_box;
use std::time::{Duration, Instant};

const ROWS: usize = 100_000;
const PAGE: usize = 512;
const VIEW: usize = 60;
const SCROLLS: usize = 10_000;

fn oid(index: usize) -> String {
    format!("{:040x}", index + 1)
}

fn run(width: usize) {
    // A fan-out at the tip followed by interleaved branches, cross-branch
    // merges every 17 commits and a root for each branch.
    let mut commits = Vec::with_capacity(ROWS);
    commits.push((oid(0), (1..=width).map(oid).collect::<Vec<_>>()));
    for i in 1..ROWS {
        let mut parents = Vec::new();
        if i + width < ROWS {
            parents.push(oid(i + width));
            if width > 1 && i % 17 == 0 {
                parents.push(oid(i + 1));
            }
        }
        commits.push((oid(i), parents));
    }

    // Same OIDs, geometry and clipping in both modes. Include constructing
    // owned rows because the canvas consumes them after borrowing the graph.
    macro_rules! measure {
        ($name:literal, $graph:expr, $frames:ident) => {{
            let mut graph = $graph;
            let started = Instant::now();
            let mut publish = Duration::ZERO;
            for page in commits.chunks(PAGE) {
                let mut batch = graph.begin_batch();
                for (id, parents) in page {
                    batch.push(id, parents, Ancestry::All);
                }
                let ready = Instant::now();
                assert!(graph.append_batch(batch));
                publish += ready.elapsed();
            }
            let build = started.elapsed();
            assert_eq!(graph.len(), ROWS);
            assert_eq!(graph.width(), width);
            assert_eq!(graph.pending().len(), 0);
            let started = Instant::now();
            let highlighted = graph.highlight(&[0], Ancestry::All);
            let highlight = started.elapsed();
            assert!((0..ROWS).all(|i| highlighted.node(i)));
            let started = Instant::now();
            let mut sum = 0u64;
            for i in 0..SCROLLS {
                let first = i * 7919 % (ROWS - VIEW + 1);
                let view = graph.viewport(i % width, 18);
                for row in $frames!(graph, first, view) {
                    sum += row.node.column as u64;
                    for line in &row.segments {
                        sum += (line.x1 + line.x2 + line.color + usize::from(highlighted.segment(line))) as u64;
                    }
                }
            }
            black_box(sum);
            let scan = started.elapsed() / SCROLLS as u32;
            let Storage { row_and_line_bytes, reserved_bytes, .. } = graph.storage();
            println!(
                "{} rows={ROWS} width={width} build={build:?} publish={publish:?} highlight={highlight:?} \
                 prepare_{VIEW}_rows={scan:?} geometry={:.2}MiB reserved={:.2}MiB",
                $name,
                row_and_line_bytes as f64 / (1024. * 1024.),
                reserved_bytes as f64 / (1024. * 1024.)
            );
            sum
        }};
    }
    macro_rules! dense {
        ($g:ident, $first:ident, $view:ident) => {
            $g.visible($first..$first + VIEW).iter().map(|row| Frame {
                node: Node::from(row),
                segments: row
                    .segments
                    .iter()
                    .filter(|s| $view.intersects(s))
                    .copied()
                    .collect(),
            })
        };
    }
    macro_rules! compact {
        ($g:ident, $first:ident, $view:ident) => {
            $g.frames($first..$first + VIEW, $view)
        };
    }
    let reference = measure!("dense", Graph::default(), dense);
    let measured = measure!("compact", CompactGraph::default(), compact);
    assert_eq!(reference, measured);
}

fn main() {
    for width in [1, 8, 32] {
        run(width);
    }
}
