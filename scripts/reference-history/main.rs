//! Independent, read-only fixture replay for the v2026.26 SourceGit reference.
//! The runner selects revgrove-git, revgrove-graph and revgrove-diff from a separate Release build.
//! Use the supplied private clone, never a user's working directory.
use revgrove_diff::DiffDocument;
use revgrove_git::{CancelToken, DiffTarget, Git, HistoryOrder, HistoryQuery, HistoryScope, Repository};
use revgrove_graph::{Ancestry, CompactGraph, Destination};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
};
const HEAD: &str = "50d7101d461be04c6871f8fbe9a2ed53c7633689";

fn executable() -> PathBuf {
    std::env::var_os("REVGROVE_REPLAY_GIT")
        .expect("Use run.ps1")
        .into()
}

fn git(args: &[&str]) -> Vec<u8> {
    let res = Command::new(executable())
        .arg("--no-optional-locks")
        .args((args[0] != "log").then_some("--literal-pathspecs"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        res.status.success(),
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&res.stderr)
    );
    res.stdout
}
fn text(args: &[&str]) -> String {
    String::from_utf8(git(args)).unwrap()
}
type Edges = BTreeMap<String, Vec<String>>;
// Preserve every actual parent, including the ones that a first-parent walk skips.
fn original_parents() -> Edges {
    let raw = text(&["rev-list", "--parents", "HEAD"]);
    let mut result = Edges::new();
    for line in raw.lines() {
        let mut fields = line.split_ascii_whitespace().map(str::to_owned);
        assert!(
            result
                .insert(fields.next().unwrap(), fields.collect())
                .is_none()
        );
    }
    assert_eq!(result.len(), 6166);
    assert_eq!(result.values().filter(|v| v.len() > 1).count(), 356);
    result
}

type Times = BTreeMap<String, (i64, i64)>;

// Read timestamps through a separate, line-oriented Git command. The
// application consumes nine NUL fields, including arbitrary message text.
fn original_times(facts: &Edges) -> Times {
    let raw = text(&[
        "log",
        "--no-color",
        "--no-show-signature",
        "--no-notes",
        "--no-decorate",
        "--no-patch",
        "--format=%H %at %ct",
        "HEAD",
        "--",
    ]);
    let mut times = Times::new();
    for line in raw.lines() {
        let mut fields = line.split_ascii_whitespace();
        let oid = fields.next().unwrap();
        let author = fields.next().unwrap().parse::<i64>().unwrap();
        let committer = fields.next().unwrap().parse::<i64>().unwrap();
        assert!(fields.next().is_none() && facts.contains_key(oid));
        assert!(times.insert(oid.to_owned(), (author, committer)).is_none());
    }
    assert_eq!(times.len(), facts.len());
    times
}

fn replay(
    repo: &Repository,
    token: &CancelToken,
    facts: &Edges,
    times: &Times,
    order: HistoryOrder,
    first: bool,
) -> Vec<String> {
    let ord = if order == HistoryOrder::Topo {
        "--topo-order"
    } else {
        "--date-order"
    };
    let mut args = vec!["rev-list", ord];
    if first {
        args.push("--first-parent");
    }
    args.push("HEAD");
    let expected = text(&args).lines().map(str::to_owned).collect::<Vec<_>>();
    let count = expected.len();
    assert_eq!(count, if first { 2058 } else { 6166 });
    let indices = expected
        .iter()
        .enumerate()
        .map(|(row, id)| (id.as_str(), row))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(indices.len(), count);
    let query = HistoryQuery {
        scope: HistoryScope::Current,
        order,
        first_parent: first,
        search: None,
    };
    let ancestry = if first {
        Ancestry::FirstParent
    } else {
        Ancestry::All
    };
    let mut direct = CompactGraph::default();
    for id in &expected {
        direct.push_with(id, &facts[id], ancestry);
    }
    let mut graph = CompactGraph::default();
    let mut waiting = BTreeSet::new();
    // Alternate tiny fragments and wider batches. Every continuation must
    // agree with the next Git row, including the open lanes at its boundary.
    let sizes = [1, 2, 17, 127, 513, 257, 1051];
    let mut pages = 0;
    let mut cross = 0;
    let mut seams = 0;
    let mut time_pairs = 0usize;
    let mut different_times = 0usize;
    loop {
        let offset = graph.len();
        let limit = sizes[pages % sizes.len()];
        let mut batch = graph.begin_batch();
        let mut n = offset;
        let page = repo
            .history_page(&query, offset, limit, token, |c| {
                assert_eq!(expected[n], c.id, "OID at {n}");
                assert_eq!(facts[&c.id], c.parents, "true parents at {n}");
                assert_eq!(
                    times[&c.id],
                    (c.timestamp, c.committer_timestamp),
                    "timestamps at {n}"
                );
                time_pairs += 1;
                different_times += usize::from(c.timestamp != c.committer_timestamp);
                waiting.remove(&c.id);
                for p in c.parents.iter().take(if first { 1 } else { usize::MAX }) {
                    assert!(indices[p.as_str()] > n);
                    waiting.insert(p.clone());
                    if indices[p.as_str()] >= offset + limit {
                        cross += 1;
                    }
                }
                batch.push(&c.id, &c.parents, ancestry);
                n += 1;
            })
            .unwrap();
        assert_eq!(page.emitted, n - offset);
        assert_eq!(page.emitted, (count - offset).min(limit));
        assert_eq!(page.next.as_ref(), expected.get(n));
        assert!(graph.append_batch(batch));
        assert_eq!(graph.len(), n);
        assert_eq!(
            graph
                .pending()
                .map(|p| p.oid.to_string())
                .collect::<BTreeSet<_>>(),
            waiting
        );
        // Both sides of a page boundary must agree before later rows arrive.
        let range = offset.saturating_sub(2)..n.min(offset + 3);
        let left: Vec<_> = graph
            .frames(range.clone(), graph.viewport(0, usize::MAX))
            .collect();
        let right: Vec<_> = direct
            .frames(range, direct.viewport(0, usize::MAX))
            .collect();
        assert_eq!(left, right, "join at {offset}");
        seams += left.len();
        pages += 1;
        if page.next.is_none() {
            break;
        }
    }
    assert_eq!(graph.pending().count(), 0);
    let view = graph.viewport(0, usize::MAX);
    // A joining curve may share a destination with a vertical segment.
    // Check the destination OID at each seam as well as the visible color.
    let mut bottom = BTreeSet::new();
    let mut links = 0;
    let mut segments = 0;
    let mut merge_count = 0;
    for (row, (frame, whole)) in graph
        .frames(0..count, view)
        .zip(direct.frames(0..count, view))
        .enumerate()
    {
        assert_eq!(frame, whole, "paged geometry at {row}");
        let id = &expected[row];
        let parents = &facts[id];
        assert_eq!(frame.node.is_merge, parents.len() > 1);
        merge_count += usize::from(frame.node.is_merge);
        let need = parents
            .iter()
            .take(if first { 1 } else { usize::MAX })
            .map(|p| indices[p.as_str()])
            .collect::<BTreeSet<_>>();
        let mut top = BTreeSet::new();
        let mut next = BTreeSet::new();
        let mut resolved = BTreeSet::new();
        for line in &frame.segments {
            segments += 1;
            assert!(line.x1 < frame.node.width && line.x2 < frame.node.width);
            let Destination::Row(dest) = graph.destination(line).expect("invalid route") else {
                panic!("dangling edge at {row}")
            };
            if line.y1 == 0.5 {
                assert_eq!(line.x1, frame.node.column);
                assert_eq!(graph.origin(line), Some(row));
                resolved.insert(dest);
                links += 1;
            } else {
                assert_eq!(line.y1, 0.);
                assert!(top.insert((line.x1, line.color, dest)));
            }
            if line.y2 == 1. {
                next.insert((line.x2, line.color, dest));
            } else {
                assert_eq!((line.x2, line.y2, dest), (frame.node.column, 0.5, row));
            }
        }
        assert_eq!(resolved, need, "wrong target at {row} {id}");
        assert_eq!(bottom, top, "discontinuous route at {row}");
        bottom = next;
    }
    assert!(bottom.is_empty());
    assert_eq!(
        links,
        expected
            .iter()
            .map(|id| facts[id].len().min(if first { 1 } else { usize::MAX }))
            .sum::<usize>()
    );
    // Compare independent Git ancestry walks with the visible highlight mask.
    let mut highlights = 0;
    for idx in [0, 1, count / 7, count / 2, count - 1] {
        for method in [Ancestry::All, Ancestry::FirstParent] {
            if first && method == Ancestry::All {
                continue;
            }
            let mut a = vec!["rev-list"];
            if method == Ancestry::FirstParent {
                a.push("--first-parent")
            }
            a.push(&expected[idx]);
            let marked = text(&a).lines().map(str::to_owned).collect::<BTreeSet<_>>();
            let trace = graph.highlight(&[idx], method);
            for (i, id) in expected.iter().enumerate() {
                assert_eq!(
                    trace.node(i),
                    marked.contains(id),
                    "ancestry of {idx} at {i}"
                );
            }
            highlights += 1;
        }
    }
    assert_eq!(time_pairs, count);
    println!(
        "GRAPH order={order:?} first={first} commits={count} merges={merge_count} pages={pages} seam_rows={seams} lanes={} edges={links} segments={segments} cross_page_edges={cross} highlights={highlights} time_pairs={time_pairs} different_times={different_times}",
        graph.width()
    );
    expected
}

#[derive(Default)]
struct Counts {
    patches: usize,
    files: usize,
    binary: usize,
    merges: usize,
    renames: usize,
    deleted: usize,
    bytes: usize,
    hunks: usize,
    rows: usize,
    split: usize,
    added: usize,
    removed: usize,
    selected: usize,
}

fn verify_text(doc: &DiffDocument) {
    assert!(doc.issues().is_empty(), "{:?}", doc.issues());
    let mut off = 0;
    for i in 0..doc.len() {
        let bytes = doc.raw_line(i).unwrap();
        assert_eq!(&doc.raw()[off..off + bytes.len()], bytes);
        off += bytes.len();
        let split = doc.split_index(i).unwrap();
        assert!(
            doc.split_indices(split).unwrap().contains(&Some(i)),
            "missing split row {i}/{split}"
        );
    }
    assert_eq!(off, doc.raw().len());
    for row in 0..doc.split_len() {
        let pair = doc.split_indices(row).unwrap();
        assert_ne!(pair, [None, None]);
        for i in pair.into_iter().flatten() {
            assert_eq!(doc.split_index(i), Some(row));
        }
    }
}

fn changes(repo: &Repository, token: &CancelToken, order: &[String], parents: &Edges) {
    // Sample the full time range, both end points, and less common patch shapes.
    let mut chosen = BTreeSet::new();
    for n in 0..32 {
        chosen.insert(order[n * (order.len() - 1) / 31].clone());
    }
    chosen.extend(
        order
            .iter()
            .filter(|id| parents[*id].len() > 1)
            .take(8)
            .cloned(),
    );
    for flags in [
        vec!["--diff-filter=R", "-M", "HEAD"],
        vec!["--diff-filter=D", "HEAD"],
        vec!["HEAD", "--", "*.png"],
        vec!["HEAD", "--", "src/Views/DiffView.axaml.cs"],
    ] {
        let mut args = vec!["log", "--no-merges", "--format=%H", "--max-count=4"];
        args.extend(flags);
        chosen.extend(text(&args).lines().map(str::to_owned));
    }
    let empty = text(&["hash-object", "-t", "tree", "--stdin"]);
    let mut counts = Counts::default();
    for oid in chosen {
        let target = DiffTarget::Commit(oid.clone());
        let p = &parents[&oid];
        counts.merges += usize::from(p.len() > 1);
        let base = if let Some(id) = p.first() {
            id.as_str()
        } else {
            empty.trim()
        };
        // The product compares a commit with diff-tree. Derive the same
        // patch independently using an explicit pair of endpoints in git diff.
        let stack = [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "-M",
            "--full-index",
            "--submodule=short",
            "-U3",
            base,
            oid.as_str(),
            "--",
        ];
        let expected = git(&stack);
        let patch = repo.diff(&target, None, token).unwrap();
        assert!(
            expected == patch,
            "patch mismatch for {oid} raw {}/{}",
            expected.len(),
            patch.len()
        );
        let doc = DiffDocument::parse(patch);
        verify_text(&doc);
        assert!(expected == doc.raw());
        let stats = git(&[
            "diff",
            "-M",
            "--no-textconv",
            "--no-ext-diff",
            "--numstat",
            "-z",
            base,
            &oid,
            "--",
        ]);
        let mut cursor = stats.split(|b| *b == 0);
        let (mut adds, mut dels, mut bins, mut rows) = (0, 0, 0, 0);
        while let Some(field) = cursor.next() {
            if field.is_empty() {
                break;
            }
            let mut pieces = field.splitn(3, |b| *b == b'\t');
            let add = std::str::from_utf8(pieces.next().unwrap()).unwrap();
            let del = std::str::from_utf8(pieces.next().unwrap()).unwrap();
            if pieces.next().unwrap().is_empty() {
                assert!(!cursor.next().unwrap().is_empty());
                assert!(!cursor.next().unwrap().is_empty());
            }
            if add == "-" {
                assert_eq!(del, "-");
                bins += 1;
            } else {
                adds += add.parse::<usize>().unwrap();
                dels += del.parse::<usize>().unwrap();
            }
            rows += 1;
        }
        assert_eq!(
            (doc.additions(), doc.deletions()),
            (adds, dels),
            "numstat on {oid}"
        );
        assert_eq!(doc.is_binary(), bins > 0, "binary marker {oid}");
        let files = repo.changes(&target, token).unwrap();
        assert_eq!(files.len(), rows);
        let status = git(&["diff", "--name-status", "-z", "-M", base, &oid, "--"]);
        let mut shape = status.split(|b| *b == 0);
        for action in &files {
            let kind = shape.next().unwrap()[0] as char;
            let get = |s: &[u8]| PathBuf::from(std::str::from_utf8(s).unwrap());
            assert_eq!(action.index, kind);
            let prior = if matches!(kind, 'R' | 'C') {
                Some(get(shape.next().unwrap()))
            } else {
                None
            };
            assert_eq!(action.old_path, prior);
            assert_eq!(action.path, get(shape.next().unwrap()));
            counts.renames += usize::from(kind == 'R');
            counts.deleted += usize::from(kind == 'D');
        }
        assert_eq!(shape.next(), Some([].as_slice()));
        assert!(shape.next().is_none());
        let mut sampled = BTreeSet::new();
        for change in [
            files.first(),
            files.iter().find(|c| c.index == 'R'),
            files.iter().find(|c| c.index == 'D'),
        ]
        .into_iter()
        .flatten()
        {
            if !sampled.insert(&change.path) {
                continue;
            }
            let mut a = stack.to_vec();
            if let Some(name) = &change.old_path {
                a.push(name.to_str().unwrap())
            }
            a.push(change.path.to_str().unwrap());
            let selected = repo.diff_change(&target, change, token).unwrap();
            assert!(
                git(&a) == selected,
                "selected diff differs {oid} {:?}",
                change.path
            );
            verify_text(&DiffDocument::parse(selected));
            counts.selected += 1;
        }
        println!(
            "PATCH {oid} parents={} files={} binary={} bytes={} hunks={} lines={} split={} added={} deleted={}",
            p.len(),
            rows,
            bins,
            expected.len(),
            doc.hunks().len(),
            doc.len(),
            doc.split_len(),
            adds,
            dels
        );
        counts.patches += 1;
        counts.files += rows;
        counts.binary += bins;
        counts.bytes += expected.len();
        counts.hunks += doc.hunks().len();
        counts.rows += doc.len();
        counts.split += doc.split_len();
        counts.added += adds;
        counts.removed += dels;
    }
    let Counts {
        patches,
        files,
        binary,
        merges,
        renames,
        deleted,
        bytes,
        hunks,
        rows,
        split,
        added,
        removed,
        selected,
    } = counts;
    assert!(patches >= 40 && binary > 0 && merges >= 8 && renames > 0 && deleted > 0);
    println!(
        "DIFF commits={patches} files={files} binary={binary} merges={merges} renames={renames} deletions={deleted} bytes={bytes} hunks={hunks} unified={rows} split={split} added={added} removed={removed} selected={selected}"
    );
}

fn main() {
    let tok = CancelToken::new();
    let repo = Git::new(executable()).open(Path::new("."), &tok).unwrap();
    assert_eq!(repo.head.as_deref(), Some(HEAD));
    assert!(text(&["status", "--porcelain=v1"]).is_empty());
    let facts = original_parents();
    let times = original_times(&facts);
    let all = replay(&repo, &tok, &facts, &times, HistoryOrder::Date, false);
    replay(&repo, &tok, &facts, &times, HistoryOrder::Topo, false);
    replay(&repo, &tok, &facts, &times, HistoryOrder::Topo, true);
    changes(&repo, &tok, &all, &facts);
    assert_eq!(text(&["rev-parse", "HEAD"]).trim(), HEAD);
    assert!(text(&["status", "--porcelain=v1"]).is_empty());
    println!("PASS v2026.26 graph / original parents / Git patch bytes / split rows");
}
