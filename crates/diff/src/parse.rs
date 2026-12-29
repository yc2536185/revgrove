use crate::{DiffDocument, Hunk, IssueKind, LineInfo, LineKind, ParseIssue, without_eol};

pub(super) fn parse(raw: Vec<u8>, display_only: bool) -> DiffDocument {
    let mut doc = DiffDocument {
        binary: raw.contains(&0),
        display_only,
        ..Default::default()
    };
    let mut active: Option<Body> = None;
    let mut binary_payload = false;
    let mut offset = 0;

    for part in raw.split_inclusive(|&b| b == b'\n') {
        let line = without_eol(part);
        let index = doc.lines.len();
        let mut info = LineInfo {
            start: offset,
            kind: LineKind::Other,
            new_side_eof: false,
            old: 0,
            new: 0,
        };
        offset += part.len();

        if let Some(body) = &mut active {
            // A marker consumes no source lines, including after the last
            // counted line. Git localizes the text following the prefix.
            let marker = line.starts_with(b"\\ ")
                && match doc.kind(index - 1) {
                    Some(LineKind::Addition) => body.new_left == 0,
                    Some(LineKind::Deletion) => body.old_left == 0,
                    // A filtered common line can have a different ending
                    // on the left, even if no old-only deletions follow.
                    // An unfiltered EOF still requires both counts to end.
                    Some(LineKind::Context) if body.new_left == 0 => {
                        info.new_side_eof = display_only;
                        body.old_left == 0 || display_only
                    }
                    _ => false,
                };
            if marker || body.consume(line, &mut info) {
                if marker {
                    info.kind = LineKind::NoNewline;
                }
                match info.kind {
                    LineKind::Addition => doc.additions += 1,
                    LineKind::Deletion => doc.deletions += 1,
                    _ => {}
                }
                doc.lines.push(info);
                continue;
            }
            body.finish(index, &mut doc);
            active = None;
        }

        let file = line.starts_with(b"diff ");
        if file {
            binary_payload = false;
        }
        if binary_payload || line == b"GIT binary patch" {
            binary_payload = true;
            doc.binary = true;
            info.kind = LineKind::Binary;
        } else if line.starts_with(b"Binary files ") {
            doc.binary = true;
            info.kind = LineKind::Binary;
        } else if line.starts_with(b"@@") {
            if let Some(body) = Body::parse(line, index) {
                active = Some(body);
                info.kind = LineKind::Hunk;
            } else {
                let kind = if line.starts_with(b"@@@") {
                    IssueKind::CombinedDiff
                } else {
                    IssueKind::InvalidHunk
                };
                doc.issues.push(ParseIssue { index, kind });
            }
        } else if file || is_header(line) {
            info.kind = LineKind::Header;
        } else if line.starts_with(b"\\ ") {
            doc.issues.push(ParseIssue {
                index,
                kind: IssueKind::UnexpectedMarker,
            });
        } else if matches!(line.first(), Some(b'+' | b'-' | b' ')) {
            doc.issues.push(ParseIssue {
                index,
                kind: IssueKind::UnexpectedLine,
            });
        }
        doc.lines.push(info);
    }
    if let Some(mut body) = active {
        body.finish(doc.len(), &mut doc);
    }
    if doc.issues.is_empty() && !doc.hunks.is_empty() {
        doc.locations = crate::reading::Locations::build(&doc.lines);
    }
    doc.raw = raw;
    doc
}

fn is_header(line: &[u8]) -> bool {
    const HEADERS: &[&[u8]] = &[
        b"--- ",
        b"+++ ",
        b"index ",
        b"old mode ",
        b"new mode ",
        b"new file mode ",
        b"deleted file mode ",
        b"rename from ",
        b"rename to ",
        b"copy from ",
        b"copy to ",
        b"similarity index ",
        b"dissimilarity index ",
    ];
    HEADERS.iter().any(|prefix| line.starts_with(prefix))
}

struct Body {
    hunk: Hunk,
    old_left: u32,
    new_left: u32,
}

impl Body {
    fn parse(line: &[u8], header: usize) -> Option<Self> {
        let mut fields = line.strip_prefix(b"@@ -")?.splitn(3, |&b| b == b' ');
        let (old_start, old_count) = range(fields.next()?)?;
        let (new_start, new_count) = range(fields.next()?.strip_prefix(b"+")?)?;
        let suffix = fields.next()?.strip_prefix(b"@@")?;
        if !suffix.is_empty() && !suffix[0].is_ascii_whitespace() {
            return None;
        }
        if old_count == 0 && new_count == 0 {
            return None;
        }
        Some(Self {
            hunk: Hunk {
                header,
                end: header + 1,
                old_start,
                old_count,
                new_start,
                new_count,
            },
            old_left: old_count,
            new_left: new_count,
        })
    }

    fn consume(&mut self, line: &[u8], info: &mut LineInfo) -> bool {
        let (old, new, kind) = match line.first() {
            Some(b' ') if self.old_left > 0 && self.new_left > 0 => (true, true, LineKind::Context),
            Some(b'-') if self.old_left > 0 => (true, false, LineKind::Deletion),
            Some(b'+') if self.new_left > 0 => (false, true, LineKind::Addition),
            _ => return false,
        };
        if old {
            info.old = self.hunk.old_start + (self.hunk.old_count - self.old_left);
            self.old_left -= 1;
        }
        if new {
            info.new = self.hunk.new_start + (self.hunk.new_count - self.new_left);
            self.new_left -= 1;
        }
        info.kind = kind;
        true
    }

    fn finish(&mut self, end: usize, doc: &mut DiffDocument) {
        if self.old_left != 0 || self.new_left != 0 {
            doc.issues.push(ParseIssue {
                index: self.hunk.header,
                kind: IssueKind::IncompleteHunk,
            });
        }
        self.hunk.end = end;
        doc.hunks.push(self.hunk);
    }
}

fn range(field: &[u8]) -> Option<(u32, u32)> {
    let mut values = field.splitn(2, |&b| b == b',');
    let start = number(values.next()?)?;
    let count = match values.next() {
        Some(bytes) => number(bytes)?,
        None => 1,
    };
    if count != 0 {
        if start == 0 {
            return None;
        }
        start.checked_add(count - 1)?;
    }
    Some((start, count))
}

fn number(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    bytes.iter().try_fold(0u32, |n, &b| {
        n.checked_mul(10)?.checked_add(u32::from(b - b'0'))
    })
}
