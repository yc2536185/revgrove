//! Read physical commit headers. Asking log for %G? or %GS would execute
//! a signature verifier selected by Git configuration, even during preview.
use crate::{CancelToken, Error, ErrorKind, Repository, Result, is_oid, run_operation};
use std::ops::Range;
mod ssh;
pub use ssh::SshVerification;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitSignature {
    Unsigned,
    OpenPgp,
    X509,
    Ssh,
    Unknown,
    Multiple,
    Unavailable,
}

struct Header {
    format: CommitSignature,
    field: Range<usize>,
    sha256: bool,
}

fn parse(raw: &[u8]) -> Header {
    use CommitSignature::*;
    let mut header = Header {
        format: Unsigned,
        field: 0..0,
        sha256: false,
    };
    let mut offset = 0;
    let mut continuation = false;
    for line in raw.split_inclusive(|&b| b == b'\n') {
        let start = offset;
        offset += line.len();
        if line == b"\n" {
            return header;
        }
        if line.starts_with(b" ") {
            if continuation {
                header.field.end = offset;
            }
            continue;
        }
        continuation = false;
        let Some(value) = line
            .strip_prefix(b"gpgsig ")
            .or_else(|| line.strip_prefix(b"gpgsig-sha256 "))
        else {
            continue;
        };
        if header.format != Unsigned {
            header.format = Multiple;
            return header;
        }
        header.format = match value {
            b"-----BEGIN SSH SIGNATURE-----\n" => Ssh,
            b"-----BEGIN PGP SIGNATURE-----\n" | b"-----BEGIN PGP MESSAGE-----\n" => OpenPgp,
            b"-----BEGIN SIGNED MESSAGE-----\n" => X509,
            _ => Unknown,
        };
        header.sha256 = line.starts_with(b"gpgsig-sha256 ");
        header.field = start..offset;
        continuation = true;
    }
    header.format = Unavailable;
    header
}

impl Repository {
    fn signature_object(&self, oid: &str, cancel: &CancelToken) -> Result<Vec<u8>> {
        if !is_oid(oid) {
            return Err(Error::new(ErrorKind::InvalidInput, "需要完整的提交 ID"));
        }
        let oid = oid.to_ascii_lowercase();
        let mut cmd = self.command("cat-file");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .arg("--batch");
        let mut data = run_operation(&mut cmd, Some(format!("{oid}\n").as_bytes()), cancel)?;
        let end = data
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| Error::invalid("signature object"))?;
        let expected = std::str::from_utf8(&data[..end])
            .ok()
            .and_then(|line| line.strip_prefix(&format!("{oid} commit ")))
            .and_then(|digits| digits.parse::<usize>().ok());
        if data.pop() != Some(b'\n')
            || data
                .len()
                .checked_sub(end + 1)
                .is_none_or(|n| Some(n) != expected)
        {
            return Err(Error::invalid("signature object identity"));
        }
        data.drain(..=end);
        Ok(data)
    }

    pub(crate) fn signature_format(
        &self,
        oid: &str,
        cancel: &CancelToken,
    ) -> Result<CommitSignature> {
        match self.signature_object(oid, cancel) {
            Ok(raw) => {
                let format = parse(&raw).format;
                cancel.check()?;
                Ok(format)
            }
            Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
            Err(_) => Ok(CommitSignature::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CommitSignature::*, parse};

    #[test]
    fn only_top_level_commit_signature_fields_count() {
        let raw=b"tree fake\nmergetag object fake\n gpgsig -----BEGIN SSH SIGNATURE-----\n -----BEGIN PGP SIGNATURE-----\n\nmessage\ngpgsig -----BEGIN SSH SIGNATURE-----\n";
        assert_eq!(parse(raw).format, Unsigned);
        assert_eq!(parse(b"tree fake\n\ngpgsig not a header").format, Unsigned);
        assert_eq!(parse(b"broken\n").format, Unavailable);
        assert_eq!(parse(b"gpgsig invalid\n\nmessage").format, Unknown);
        assert_eq!(
            parse(b"gpgsig -----BEGIN PGP SIGNATURE-----\n\n").format,
            OpenPgp
        );
        assert_eq!(
            parse(b"gpgsig -----BEGIN SIGNED MESSAGE-----\n\n").format,
            X509
        );
        assert_eq!(
            parse(b"gpgsig foo\n more\ngpgsig-sha256 bar\n\n").format,
            Multiple
        );
        let header=parse(b"tree fake\ngpgsig-sha256 -----BEGIN SSH SIGNATURE-----\n bytes\n more\nencoding UTF-8\n\nmessage\n");
        assert!(header.sha256);
        assert_eq!(header.format, Ssh);
        assert_eq!(header.field, 10..67);
    }
}
