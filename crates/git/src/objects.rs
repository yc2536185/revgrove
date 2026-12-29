use std::io::{BufRead, Read, Write};

use crate::{CancelToken, Error, ErrorKind, Repository, Result, is_oid, process};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitObject {
    pub id: String,
    /// Git's object type, for example "blob" or "commit".
    pub kind: String,
    pub data: Vec<u8>,
}

impl Repository {
    /// Read many objects with one cat-file process. A missing expression
    /// produces None in its original position. Body bytes are never decoded.
    pub fn objects(
        &self,
        expressions: &[&str],
        cancel: &CancelToken,
    ) -> Result<Vec<Option<GitObject>>> {
        cancel.check()?;
        if expressions.is_empty() {
            return Ok(Vec::new());
        }
        for expr in expressions {
            if expr.is_empty() || expr.len() > 32768 || expr.contains(['\n', '\r', '\0']) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "Invalid cat-file expression",
                ));
            }
        }
        let mut cmd = self.command("cat-file");
        cmd.arg("--batch");
        process::run(&mut cmd, cancel, &[0], true, |reader, input| {
            let mut stdin = input.ok_or_else(|| Error::invalid("cat-file stdin"))?;
            let mut result = Vec::with_capacity(expressions.len());
            let mut remaining = process::MAX_CAPTURE;
            let mut header = String::new();
            for expr in expressions {
                cancel.check()?;
                writeln!(stdin, "{expr}")?;
                stdin.flush()?;
                header.clear();
                reader.read_line(&mut header)?;
                if header.ends_with(" missing\n") {
                    result.push(None);
                    continue;
                }
                let fields: Vec<_> = header.trim_end().split(' ').collect();
                let [id, kind, size] = fields.as_slice() else {
                    return Err(Error::invalid("cat-file header"));
                };
                if !is_oid(id) {
                    return Err(Error::invalid("cat-file ID"));
                }
                let n = size
                    .parse::<usize>()
                    .map_err(|_| Error::invalid("cat-file object size"))?;
                remaining = remaining.checked_sub(n).ok_or_else(|| {
                    Error::new(ErrorKind::OutputLimit, "Git object batch exceeds 64 MiB")
                })?;
                let mut data = vec![0; n];
                reader.read_exact(&mut data)?;
                let mut newline = [0];
                reader.read_exact(&mut newline)?;
                if newline != *b"\n" {
                    return Err(Error::invalid("cat-file terminator"));
                }
                result.push(Some(GitObject {
                    id: (*id).to_owned(),
                    kind: (*kind).to_owned(),
                    data,
                }));
            }
            Ok(result)
        })
    }
}
