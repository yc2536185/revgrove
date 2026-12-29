//! On-demand commit metadata, first-parent line counts and raw signature format.
//! No signature verifier, external diff or text conversion helper is requested.
use crate::{CancelToken, CommitSignature, Error, ErrorKind, Repository, Result, capture, is_oid};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub date: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NumStat {
    pub files: usize,
    pub added: u64,
    pub removed: u64,
    pub binary: usize,
    pub renamed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitDetails {
    pub oid: String,
    pub tree: String,
    pub parents: Vec<String>,
    pub author: Person,
    pub committer: Person,
    pub encoding: String,
    pub message: String,
    pub stats: NumStat,
    pub signature: CommitSignature,
}

fn number(input: &[u8]) -> Result<u64> {
    std::str::from_utf8(input)
        .ok()
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| Error::invalid("numstat count"))
}
fn numstat(data: &[u8], c: &CancelToken) -> Result<NumStat> {
    let mut stats = NumStat::default();
    let mut records = data.split(|b| *b == 0);
    while let Some(row) = records.next() {
        c.check()?;
        let row = row.strip_prefix(b"\n").unwrap_or(row);
        if row.is_empty() {
            continue;
        }
        let mut fields = row.splitn(3, |b| *b == b'\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(Error::invalid("numstat row"));
        };
        // A rename carries two NUL-terminated path fields following the
        // empty third column. Neither path is a new numstat record.
        if path.is_empty() {
            for _ in 0..2 {
                if records.next().is_none_or(|path| path.is_empty()) {
                    return Err(Error::invalid("numstat rename"));
                }
            }
            stats.renamed += 1;
        }
        stats.files += 1;
        if added == b"-" && removed == b"-" {
            stats.binary += 1
        } else {
            stats.added = stats
                .added
                .checked_add(number(added)?)
                .ok_or_else(|| Error::invalid("numstat additions"))?;
            stats.removed = stats
                .removed
                .checked_add(number(removed)?)
                .ok_or_else(|| Error::invalid("numstat deletions"))?;
        }
    }
    Ok(stats)
}
fn parse(data: &[u8], oid: &str, c: &CancelToken) -> Result<CommitDetails> {
    let mut fields = data.splitn(12, |b| *b == 0);
    let mut read = || -> Result<String> {
        let bytes = fields
            .next()
            .ok_or_else(|| Error::invalid("commit details"))?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    };
    let id = read()?;
    let tree = read()?;
    let parents = read()?
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if !id.eq_ignore_ascii_case(oid) || !is_oid(&tree) || parents.iter().any(|p| !is_oid(p)) {
        return Err(Error::invalid("commit detail identity"));
    }
    let author = Person {
        name: read()?,
        email: read()?,
        date: read()?,
    };
    let committer = Person {
        name: read()?,
        email: read()?,
        date: read()?,
    };
    let encoding = read()?;
    let message = read()?;
    let stats = numstat(
        fields
            .next()
            .ok_or_else(|| Error::invalid("commit stats"))?,
        c,
    )?;
    Ok(CommitDetails {
        oid: id,
        tree,
        parents,
        author,
        committer,
        encoding,
        message,
        stats,
        signature: CommitSignature::Unavailable,
    })
}
impl Repository {
    pub fn commit_details(&self, oid: &str, cancel: &CancelToken) -> Result<CommitDetails> {
        if !is_oid(oid) {
            return Err(Error::new(ErrorKind::InvalidInput, "需要完整的提交 ID"));
        }
        let mut cmd = self.command("log");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").args([
            "-1",
            "--no-walk",
            "--root",
            "--no-show-signature",
            "--no-notes",
            "--no-ext-diff",
            "--no-textconv",
            "--no-decorate",
            "--no-color",
            "--no-relative",
            "--encoding=UTF-8",
            "--diff-merges=first-parent",
            "--find-renames",
            "--numstat",
            "-z",
            "--format=%H%x00%T%x00%P%x00%an%x00%ae%x00%aI%x00%cn%x00%ce%x00%cI%x00%e%x00%B%x00",
            oid,
            "--",
        ]);
        let mut details = parse(&capture(&mut cmd, cancel, &[0])?, oid, cancel)?;
        details.signature = self.signature_format(&details.oid, cancel)?;
        Ok(details)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_binary_and_path_pairs_including_literal_tabs_and_newlines() {
        let source = b"\0\n2\t4\tone\t1\nname\0-\t-\timage\0\n1\t0\t\0old\0new\nhere\0";
        assert_eq!(
            numstat(source, &CancelToken::new()).unwrap(),
            NumStat {
                files: 3,
                added: 3,
                removed: 4,
                binary: 1,
                renamed: 1
            }
        );
        for bad in [
            b"1\t0\t\0old\0".as_ref(),
            b"1\t-\tfile\0",
            b"2\t3\0",
            b"18446744073709551615\t0\tx\0\n1\t0\ty",
        ] {
            assert!(numstat(bad, &CancelToken::new()).is_err());
        }
    }
}
