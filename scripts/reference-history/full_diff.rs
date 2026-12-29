//! Optional, read-only v2026.26 replay. Link this file to the same Release
//! revgrove_diff as main.rs. Do not enumerate other refs or accept path arguments.
use revgrove_diff::{DiffDocument, LineKind};
use std::{
    collections::BTreeSet,
    env,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
};

const HEAD: &str = "50d7101d461be04c6871f8fbe9a2ed53c7633689";
const COMMITS: usize = 6166;
const MERGES: usize = 356;
const MIB: usize = 1024 * 1024;
const FORMAT: &str = "--pretty=format:%x00SG000%H%x00";
const LABELS: [&str; 14] = [
    "nonempty",
    "bytes",
    "files",
    "renames",
    "added",
    "removed",
    "binary",
    "unchanged_binary",
    "binary_markers",
    "hunks",
    "unified",
    "split",
    "paired",
    "eof_notes",
];
type Counts = [usize; LABELS.len()];

fn git() -> Command {
    let git = PathBuf::from(env::var_os("REVGROVE_REPLAY_GIT").expect("Use run.ps1 -FullDiff"));
    assert!(git.is_absolute());
    let mut cmd = Command::new(git);
    cmd.args([
        "--no-pager",
        "--no-optional-locks",
        "--literal-pathspecs",
        "--no-replace-objects",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.longpaths=true",
    ])
    .stdin(Stdio::null());
    cmd
}

fn oid(value: &[u8]) -> bool {
    value.len() == 40
        && value
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

// The parent list is also the input to every diff-tree invocation. Giving
// Git a file on stdin avoids a full pipe in either direction on Windows.
fn parents(file: &Path) -> Vec<String> {
    let source = git()
        .args(["rev-list", "--parents", "--max-count=6167", HEAD, "--"])
        .output()
        .unwrap();
    assert!(source.status.success(), "rev-list failed");
    let text = std::str::from_utf8(&source.stdout).unwrap();
    let mut ids = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pairs = String::new();
    let (mut roots, mut merges) = (0, 0);
    for line in text.lines() {
        let mut fields = line.split_ascii_whitespace();
        let id = fields.next().expect("missing commit");
        assert!(
            oid(id.as_bytes()) && seen.insert(id),
            "invalid or duplicate commit {id}"
        );
        ids.push(id.to_owned());
        pairs.push_str(id);
        let mut count = 0;
        for parent in fields {
            assert!(oid(parent.as_bytes()), "bad parent {id}");
            if count == 0 {
                pairs.push(' ');
                pairs.push_str(parent);
            }
            count += 1;
        }
        pairs.push('\n');
        roots += usize::from(count == 0);
        merges += usize::from(count > 1);
    }
    assert_eq!(
        (ids.len(), roots, merges),
        (COMMITS, 1, MERGES),
        "reference history"
    );
    assert_eq!(ids[0], HEAD);
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(file)
        .unwrap()
        .write_all(pairs.as_bytes())
        .unwrap();
    ids
}

#[derive(Clone, Copy)]
struct Profile {
    name: &'static str,
    context: usize,
    ignore_cr: bool,
}

struct Walk {
    child: Child,
    data: BufReader<ChildStdout>,
    kind: &'static str,
    combined_stat: bool,
}

impl Walk {
    fn start(profile: Profile, kind: &'static str, pairs: Option<&Path>) -> Self {
        let mut cmd = git();
        cmd.arg("-c")
            .arg(format!("diff.context={}", profile.context));
        if let Some(path) = pairs {
            cmd.args(["diff-tree", "--stdin", "--always"])
                .stdin(File::open(path).unwrap());
        } else {
            cmd.args([
                "log",
                "--max-count=6167",
                "--diff-merges=first-parent",
                "--no-show-signature",
                "--no-notes",
                "--no-decorate",
            ]);
        }
        cmd.args([
            "--root",
            "-r",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--find-renames",
            FORMAT,
        ]);
        if profile.ignore_cr {
            cmd.arg("--ignore-cr-at-eol");
        }
        // Unlike log, diff-tree --stdin does not honor diff.context for
        // numstat. Pass the context explicitly so Git uses the same hunk
        // boundaries. This also enables patch output; separate it below.
        let combined_stat = kind == "numstat" && pairs.is_some();
        match kind {
            "patch" => {
                cmd.args([
                    "--patch",
                    "--full-index",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    "--submodule=short",
                ])
                .arg(format!("--unified={}", profile.context));
            }
            "numstat" => {
                cmd.args(["--numstat", "-z"]);
                if combined_stat {
                    cmd.arg(format!("--unified={}", profile.context));
                }
            }
            "raw" => {
                cmd.args(["--raw", "--no-abbrev", "-z"]);
            }
            _ => unreachable!(),
        }
        if pairs.is_none() {
            cmd.args([HEAD, "--"]);
        }
        let mut child = cmd.stdout(Stdio::piped()).spawn().unwrap();
        let data = BufReader::new(child.stdout.take().unwrap());
        let mut stream = Self {
            child,
            data,
            kind,
            combined_stat,
        };
        let mut prefix = [0; 47];
        stream
            .data
            .read_exact(&mut prefix)
            .unwrap_or_else(|e| panic!("{HEAD} {kind}: {e}"));
        assert!(
            prefix.as_slice() == format!("\0SG000{HEAD}\0").as_bytes(),
            "{HEAD} bad first {kind} marker"
        );
        stream
    }

    // Git terminates adjacent format: records with LF (patch) or NUL (-z).
    // Consume the next marker here. Check *every* full ID in traversal order,
    // including empty patches. Do not mistake a pathname for a frame.
    fn frame(&mut self, id: &str, next: Option<&String>) -> Vec<u8> {
        let patch = self.kind == "patch";
        let sep = if patch { b'\n' } else { 0 };
        let cap = if patch {
            128 * MIB
        } else if self.combined_stat {
            144 * MIB
        } else {
            16 * MIB
        };
        let mut reader = (&mut self.data).take((cap + 51) as u64);
        let mut buf = Vec::new();
        loop {
            let start = buf.len();
            let n = reader
                .read_until(0, &mut buf)
                .unwrap_or_else(|e| panic!("{id} {}: {e}", self.kind));
            assert!(
                reader.limit() > 0,
                "{id} {} exceeded frame bound",
                self.kind
            );
            if n == 0 {
                assert!(next.is_none(), "{id} {} ended early", self.kind);
                break;
            }
            if start >= 2
                && buf[start - 2..start] == [sep, 0]
                && n == 46
                && buf[start..].starts_with(b"SG000")
            {
                assert!(
                    next.is_some_and(|k| k.as_bytes() == &buf[start + 5..start + 45])
                        && buf.last() == Some(&0),
                    "{id} {} missing or reordered successor",
                    self.kind
                );
                buf.truncate(start - 2);
                break;
            }
        }
        if !buf.is_empty() {
            assert_eq!(buf.remove(0), b'\n', "{id} {} header separator", self.kind);
        }
        assert!(buf.len() <= cap, "{id} {} oversized", self.kind);
        // Whitespace suppression can remove every path. Git then writes
        // just the NUL separating two empty sections (e.g. 45127ba6).
        if self.combined_stat && buf == [0] {
            buf.clear();
        } else if self.combined_stat && !buf.is_empty() {
            // A raw path cannot contain NUL. In a rename record the two
            // names are both nonempty. Only the boundary has two NULs.
            let at = buf
                .windows(2)
                .position(|p| p == b"\0\0")
                .unwrap_or_else(|| panic!("{id} missing stat/patch boundary"));
            assert!(
                buf[at + 2..].starts_with(b"diff --git ") && buf.len() - at - 2 <= 128 * MIB,
                "{id} unexpected supplemental patch"
            );
            buf.truncate(at + 1);
            assert!(buf.len() <= 16 * MIB, "{id} numstat oversized");
        }
        buf
    }

    fn finish(&mut self) {
        assert!(
            self.child.wait().unwrap().success(),
            "Git {} failed",
            self.kind
        );
    }
}

impl Drop for Walk {
    fn drop(&mut self) {
        // A failed assertion must not strand the other producer on a pipe.
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[derive(Default)]
struct Meta {
    files: usize,
    renames: usize,
    added: usize,
    removed: usize,
    binary: usize,
    identical: usize,
}

fn metadata(id: &str, stats: &[u8], raw: &[u8]) -> Meta {
    let mut nums = stats.split(|&b| b == 0);
    let mut blobs = raw.split(|&b| b == 0);
    let mut result = Meta::default();
    let number = |s: &[u8]| {
        std::str::from_utf8(s)
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| panic!("{id} invalid numstat"))
    };
    loop {
        let fields = nums
            .next()
            .unwrap_or_else(|| panic!("{id} truncated numstat"));
        let row = blobs.next().unwrap_or_else(|| panic!("{id} truncated raw"));
        if fields.is_empty() || row.is_empty() {
            assert!(
                fields.is_empty()
                    && row.is_empty()
                    && nums.next().is_none()
                    && blobs.next().is_none(),
                "{id} raw/numstat file count"
            );
            break;
        }
        let cols: Vec<_> = fields.splitn(3, |&b| b == b'\t').collect();
        let [added, removed, name] = cols.as_slice() else {
            panic!("{id} bad numstat row")
        };
        let cols: Vec<_> = row.splitn(5, |&b| b == b' ').collect();
        let [old_mode, _, left, right, status] = cols.as_slice() else {
            panic!("{id} bad raw row")
        };
        assert!(
            old_mode.starts_with(b":")
                && oid(left)
                && oid(right)
                && matches!(
                    status.first(),
                    Some(b'A' | b'D' | b'M' | b'R' | b'C' | b'T')
                ),
            "{id} raw object IDs/status"
        );
        let rename = matches!(status[0], b'R' | b'C');
        assert_eq!(name.is_empty(), rename, "{id} rename field");
        for i in 0..=usize::from(rename) {
            let path = if rename { nums.next() } else { Some(*name) };
            assert!(
                path.is_some_and(|p| !p.is_empty()) && path == blobs.next(),
                "{id} path {} side {i}",
                result.files
            );
        }
        result.files += 1;
        result.renames += usize::from(status[0] == b'R');
        if *added == b"-" || *removed == b"-" {
            assert!(*added == b"-" && *removed == b"-", "{id} binary numstat");
            result.binary += 1;
            if left == right {
                assert!(
                    left.iter().any(|&b| b != b'0') && matches!(*status, b"R100" | b"C100" | b"M"),
                    "{id} unexpected identical binary objects"
                );
                result.identical += 1;
            }
        } else {
            result.added += number(added);
            result.removed += number(removed);
        }
    }
    result
}

fn verify(id: &str, doc: &DiffDocument, expected: &[u8], meta: &Meta) -> Counts {
    use LineKind::{Addition, Context, Deletion, Hunk, NoNewline};
    assert!(doc.raw() == expected, "{id} parser changed Git bytes");
    assert!(
        doc.issues().is_empty(),
        "{id} parse issue {:?}",
        doc.issues().first()
    );
    let (mut files, mut binary, mut eof, mut lines) = (0, 0, 0, 0);
    for (i, raw) in expected.split_inclusive(|&b| b == b'\n').enumerate() {
        assert!(doc.raw_line(i) == Some(raw), "{id} raw line {i}");
        lines += 1;
        files += usize::from(raw.starts_with(b"diff --git "));
        let marker = raw.starts_with(b"Binary files ") || raw.starts_with(b"GIT binary patch");
        binary += usize::from(marker);
        assert_eq!(
            doc.kind(i) == Some(LineKind::Binary),
            marker,
            "{id} binary marker {i}"
        );
        assert_eq!(
            doc.kind(i) == Some(NoNewline),
            raw.starts_with(b"\\ "),
            "{id} EOF note {i}"
        );
        eof += usize::from(doc.kind(i) == Some(NoNewline));
        let pair = doc.split_index(i).and_then(|row| doc.split_indices(row));
        assert!(
            pair.is_some_and(|p| p.contains(&Some(i))),
            "{id} missing split line {i}"
        );
    }
    assert_eq!(
        (lines, files, binary + meta.identical),
        (doc.len(), meta.files, meta.binary),
        "{id} lines/files/binary"
    );
    assert_eq!(doc.is_binary(), binary != 0, "{id} binary flag");
    assert_eq!(
        (doc.additions(), doc.deletions()),
        (meta.added, meta.removed),
        "{id} numstat"
    );
    let mut end = 0;
    for h in doc.hunks() {
        assert!(
            end <= h.header
                && h.header < h.end
                && h.end <= doc.len()
                && doc.kind(h.header) == Some(Hunk),
            "{id} hunk {}",
            h.header
        );
        let (mut a, mut b) = (h.old_start, h.new_start);
        for i in h.header + 1..h.end {
            let line = doc
                .line(i)
                .unwrap_or_else(|| panic!("{id} missing line {i}"));
            let want = match line.kind {
                Addition => (None, Some(b)),
                Deletion => (Some(a), None),
                Context => (Some(a), Some(b)),
                NoNewline => (None, None),
                other => panic!("{id} unexpected {other:?} at {i}"),
            };
            assert_eq!(
                (line.old_lineno, line.new_lineno),
                want,
                "{id} source lines {i}"
            );
            a += u32::from(want.0.is_some());
            b += u32::from(want.1.is_some());
        }
        assert_eq!(
            (a - h.old_start, b - h.new_start),
            (h.old_count, h.new_count),
            "{id} hunk lengths"
        );
        end = h.end;
    }
    let mut paired = 0;
    for row in 0..doc.split_len() {
        let sides = doc
            .split_indices(row)
            .unwrap_or_else(|| panic!("{id} missing row {row}"));
        for index in sides.into_iter().flatten() {
            assert_eq!(doc.split_index(index), Some(row), "{id} split return {row}");
        }
        match sides.map(|i| i.and_then(|v| doc.kind(v))) {
            [Some(Deletion), Some(Addition)] => paired += 1,
            [Some(Deletion | NoNewline), None]
            | [None, Some(Addition | NoNewline)]
            | [Some(NoNewline), Some(NoNewline)] => {}
            [Some(kind), Some(_)] if sides[0] == sides[1] && !kind.is_change() => {}
            _ => panic!("{id} wrong split columns {row}"),
        }
    }
    [
        usize::from(!expected.is_empty()),
        expected.len(),
        files,
        meta.renames,
        meta.added,
        meta.removed,
        meta.binary,
        meta.identical,
        binary,
        doc.hunks().len(),
        lines,
        doc.split_len(),
        paired,
        eof,
    ]
}

fn replay(profile: Profile, ids: &[String], pairs: &Path) {
    let mut stats = Vec::with_capacity(ids.len());
    let mut log = Walk::start(profile, "numstat", None);
    let mut explicit = Walk::start(profile, "numstat", Some(pairs));
    let mut bytes = 0;
    for (i, id) in ids.iter().enumerate() {
        let row = log.frame(id, ids.get(i + 1));
        assert!(
            row == explicit.frame(id, ids.get(i + 1)),
            "{id} numstat bytes differ"
        );
        bytes += row.len();
        assert!(bytes <= 64 * MIB, "{id} excessive numstat input");
        stats.push(row);
    }
    log.finish();
    explicit.finish();
    let mut raw = Walk::start(profile, "raw", Some(pairs));
    let mut facts = Vec::with_capacity(ids.len());
    for (i, (id, entry)) in ids.iter().zip(stats).enumerate() {
        facts.push(metadata(id, &entry, &raw.frame(id, ids.get(i + 1))));
    }
    raw.finish();
    let unchanged: usize = facts.iter().map(|f| f.identical).sum();
    assert_eq!(unchanged, 130, "{} unchanged binary entries", profile.name);
    let mut log = Walk::start(profile, "patch", None);
    let mut explicit = Walk::start(profile, "patch", Some(pairs));
    let mut total = [0usize; LABELS.len()];
    for (i, (id, meta)) in ids.iter().zip(facts).enumerate() {
        let patch = log.frame(id, ids.get(i + 1));
        let expected = explicit.frame(id, ids.get(i + 1));
        assert!(patch == expected, "{id} first-parent patches differ");
        let doc = if profile.ignore_cr {
            DiffDocument::parse_for_display(patch)
        } else {
            DiffDocument::parse(patch)
        };
        let counts = verify(id, &doc, &expected, &meta);
        print!("PATCH {} {id}", profile.name);
        for (sum, n) in total.iter_mut().zip(counts) {
            *sum += n;
            print!(" {n}");
        }
        println!();
    }
    log.finish();
    explicit.finish();
    print!(
        "FULL profile={} commits={} merges={MERGES}",
        profile.name,
        ids.len()
    );
    for (field, n) in LABELS.iter().zip(total) {
        print!(" {field}={n}");
    }
    println!();
}

fn main() {
    let cwd = env::current_dir().unwrap().canonicalize().unwrap();
    let driver = env::current_exe().unwrap();
    let run = driver.parent().unwrap();
    assert_eq!(
        cwd,
        run.join("source").canonicalize().unwrap(),
        "expected the runner's private clone"
    );
    assert!(!cwd.join(".git/objects/info/alternates").exists());
    let head = git()
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success() && std::str::from_utf8(&head.stdout).unwrap().trim() == HEAD);
    let pairs = run.join("full-diff-parents.txt");
    let ids = parents(&pairs);
    for (name, context, ignore_cr) in [("u3", 3, false), ("u0", 0, false), ("u5-cr", 5, true)] {
        eprintln!("Checking v2026.26 {name}");
        replay(
            Profile {
                name,
                context,
                ignore_cr,
            },
            &ids,
            &pairs,
        );
    }
    println!("PASS v2026.26 all commits / first-parent patches / raw blobs / numstat / split rows");
}
