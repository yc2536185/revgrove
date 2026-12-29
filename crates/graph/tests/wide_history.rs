//! Standalone CPU probe. Input IDs are generated before timing. No Git, DB,
//! UI or network operations. Run the ignored test with --nocapture.
use revgrove_graph::{Ancestry, CompactGraph, Destination};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const ROWS: usize = 20_000;
const PAGE: usize = 2048;
type Input = Vec<(String, Vec<String>)>;

fn oid(i: usize) -> String {
    format!(
        "{:016x}{i:024x}",
        (i as u64 + 7).wrapping_mul(0x9e3779b97f4a7c15)
    )
}
fn sample(width: usize, merge: usize) -> Input {
    // Keep width stable until all lanes reach one common base. Avoid a
    // different workload consisting entirely of explicit closing diagonals.
    (0..ROWS)
        .map(|i| {
            let mut parents = vec![];
            if i + 1 < ROWS {
                parents.push(oid((i + width).min(ROWS - 1)));
                if merge > 0
                    && width > 1
                    && i >= width
                    && i + width + 1 < ROWS
                    && i.is_multiple_of(merge)
                {
                    parents.push(oid(i + 1));
                }
            }
            (oid(i), parents)
        })
        .collect()
}

fn build(input: &Input, paged: bool) -> (CompactGraph, Duration, Duration) {
    let mut g = CompactGraph::default();
    let mut publish = Duration::ZERO;
    let start = Instant::now();
    if paged {
        for rows in input.chunks(PAGE) {
            let mut page = g.begin_batch();
            for (id, parents) in rows {
                page.push(id, parents, Ancestry::All)
            }
            let at = Instant::now();
            assert!(g.append_batch(page));
            publish += at.elapsed();
        }
    } else {
        for (id, parents) in input {
            g.push(id, parents)
        }
    }
    let elapsed = start.elapsed();
    assert_eq!(g.len(), ROWS);
    assert_eq!(g.pending().len(), 0);
    (g, elapsed, publish)
}

fn geometry(g: &CompactGraph) -> u64 {
    let mut h = DefaultHasher::new();
    let highlight = g.highlight(&[0, 1, 941], Ancestry::All);
    for start in (0..ROWS).step_by(79) {
        let v = g.viewport((start * 13) % g.width(), 19);
        for row in g.frames(start..start + 43, v) {
            (
                row.node.column,
                row.node.color,
                row.node.width,
                row.node.is_merge,
            )
                .hash(&mut h);
            for seg in row.segments {
                (
                    seg.x1,
                    seg.y1.to_bits(),
                    seg.x2,
                    seg.y2.to_bits(),
                    seg.color,
                    highlight.segment(&seg),
                )
                    .hash(&mut h);
                g.origin(&seg).hash(&mut h);
                let Some(Destination::Row(id)) = g.destination(&seg) else {
                    panic!("unresolved route")
                };
                id.hash(&mut h);
            }
        }
    }
    h.finish()
}

fn cancel_probe(input: &Input) -> (Duration, Duration) {
    let mut prefix = CompactGraph::default();
    for (id, parents) in &input[..3072] {
        prefix.push(id, parents)
    }
    let prior = prefix.pending().len();
    let mut page = prefix.begin_batch();
    let ready = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    // Mirror history stream cancellation checks at commit boundaries. The
    // worker contains no Git process, so this measures graph work only.
    let times = std::thread::scope(|s| {
        let worker = s.spawn(|| {
            for (n, (id, parents)) in input[3072..].iter().enumerate() {
                if n == 2048 {
                    ready.store(true, Ordering::Release)
                }
                page.push(id, parents, Ancestry::All);
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
            // A fast worker can finish first if it runs on a single busy core.
            while !stop.load(Ordering::Acquire) {
                std::thread::yield_now()
            }
            let at = Instant::now();
            drop(page);
            (at, Instant::now())
        });
        while !ready.load(Ordering::Acquire) {
            std::thread::yield_now()
        }
        let sent = Instant::now();
        stop.store(true, Ordering::Release);
        let (seen, released) = worker.join().unwrap();
        (
            seen.saturating_duration_since(sent),
            released.saturating_duration_since(sent),
        )
    });
    assert_eq!(prefix.len(), 3072);
    assert_eq!(prefix.pending().len(), prior);
    times
}

#[test]
#[ignore = "explicit release timing probe"]
fn wide_history_cost() {
    let repeats = std::env::var("REVGROVE_GRAPH_REPEAT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(3)
        .clamp(1, 9);
    let median = |data: &mut Vec<Duration>| {
        data.sort_unstable();
        data[data.len() / 2].as_secs_f64() * 1e6
    };
    for (width, merge) in [
        (1, 0),
        (8, 97),
        (42, 97),
        (128, 97),
        (512, 97),
        (2048, 97),
        (512, 2),
    ] {
        let input = sample(width, merge);
        let mut direct = Vec::new();
        let mut paged = Vec::new();
        let mut publish = Vec::new();
        let mut seen = Vec::new();
        let mut released = Vec::new();
        let mut bytes = 0;
        let mut check = None;
        for i in 0..repeats {
            for page in [i % 2 == 1, i % 2 == 0] {
                let (g, t, p) = build(black_box(&input), page);
                assert_eq!(g.width(), width);
                if page {
                    paged.push(t);
                    publish.push(p)
                } else {
                    direct.push(t)
                }
                if i == 0 {
                    bytes = g.storage().reserved_bytes;
                    let hash = geometry(&g);
                    if let Some(expected) = check {
                        assert_eq!(hash, expected)
                    }
                    check = Some(hash)
                }
            }
            let (a, b) = cancel_probe(&input);
            seen.push(a);
            released.push(b);
        }
        println!(
            "graph-cost rows={ROWS} width={width} merge={merge} repeat={repeats} direct_us={:.2} paged_us={:.2} publish_us={:.2} cancel_us={:.2} release_us={:.2} reserved={bytes} geometry={:016x}",
            median(&mut direct),
            median(&mut paged),
            median(&mut publish),
            median(&mut seen),
            median(&mut released),
            check.unwrap()
        );
    }
}
