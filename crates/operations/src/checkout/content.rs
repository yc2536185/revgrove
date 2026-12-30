//! Compare worktree bytes with the reviewed blob or its exact checkout
//! conversion. Never store objects or run a clean filter to authorize a write.
use super::{CheckoutStage, NETWORK_WORKERS, Operations, invalid, unc_checkout};
use crate::protected_path::CheckedPath;
use revgrove_git::{FileIdentity, Result, journal::parallel_reads, run_operation};
use std::{fs::File, io::Read};

const HASH_FILES: usize = 8192;
const MIN_PARALLEL_FILES: usize = 64;
const BATCH_FILES: usize = 2048;
const BATCH_BYTES: u64 = 16 * 1024 * 1024;

impl Operations<'_> {
    /// For a bounded group of network files try Git's exact checkout form
    /// first. This saves a full hash-object pass for CRLF repositories.
    /// This proof is only used for an immediate clean switch. A preview
    /// must retain its separate, raw byte fingerprints.
    pub(crate) fn try_checkout_text(&self, files: &[(&CheckedPath, &str)]) -> Result<bool> {
        if !unc_checkout(&self.repo.root) || files.len() < MIN_PARALLEL_FILES {
            return Ok(false);
        }
        self.try_text_batch(files)
    }

    fn try_text_batch(&self, files: &[(&CheckedPath, &str)]) -> Result<bool> {
        let mut remaining = BATCH_BYTES;
        if files.len() > BATCH_FILES
            || files.iter().any(|(file, _)| {
                let name = file.relative.as_os_str().as_encoded_bytes();
                if file.bytes > remaining || name.first().is_none_or(u8::is_ascii_whitespace) {
                    return true;
                }
                remaining -= file.bytes;
                false
            })
        {
            return Ok(false);
        }
        self.checkout_progress(CheckoutStage::Conversion, 0, files.len());
        self.check_cancellation()?;
        let mut cmd = self.filtered_blobs();
        let data = self.read_batch(&mut cmd, files)?;
        let Some(values) = parse_text_batch(files, &data)? else {
            // NUL-containing blobs need unfiltered hashes or single-object
            // conversion. Never try to interpret binary payload as headers.
            return Ok(false);
        };
        if values
            .iter()
            .any(|(file, text)| file.bytes != text.len() as u64)
        {
            // E.g. core.autocrlf was changed after an LF checkout.
            return Ok(false);
        }
        self.checkout_count(|c| c.converted_files += files.len());
        self.compare_group(&values, NETWORK_WORKERS)?;
        self.checkout_progress(CheckoutStage::Conversion, files.len(), files.len());
        Ok(true)
    }

    fn compare_group(&self, values: &[(&CheckedPath, &[u8])], lanes: usize) -> Result<()> {
        if lanes > 1 && values.len() >= 32 {
            let (left, right) = values.split_at(values.len() / 2);
            parallel_reads(
                || self.compare_group(left, lanes / 2),
                || self.compare_group(right, lanes / 2),
            )?;
        } else {
            for &(file, bytes) in values {
                self.compare_checkout_bytes(file, bytes)?;
            }
        }
        Ok(())
    }

    pub(crate) fn checkout_hashes(&self, files: &[CheckedPath]) -> Result<Vec<u8>> {
        let present = files.iter().filter(|f| f.file_id.is_some()).count();
        if present == 0 {
            return Ok(Vec::new());
        }
        self.checkout_progress(CheckoutStage::Hashing, 0, present);
        // --stdin-paths expects one path per line and interprets initial
        // double quotes as C quoting. Keep the argv path for unusual names.
        let unusual = files.iter().any(|f| {
            let name = f.relative.as_os_str().as_encoded_bytes();
            name.starts_with(b"\"") || name.contains(&b'\n') || name.contains(&b'\r')
        });
        self.checkout_count(|c| {
            c.hashed_files += present;
            c.hashed_bytes += files.iter().map(|f| f.bytes).sum::<u64>();
        });
        if unusual {
            return self.raw_file_ids(files);
        }
        // Overlap SMB reads only for UNC checkouts. Keep the serial path
        // for local disks, tiny batches and quoted filenames.
        let workers = if unc_checkout(&self.repo.root) {
            NETWORK_WORKERS
        } else {
            1
        };
        let mut hashes = Vec::new();
        let mut input = Vec::new();
        let mut batch = 0;
        let mut done = 0;
        for file in files.iter().filter(|f| f.file_id.is_some()) {
            input.extend(file.relative.as_os_str().as_encoded_bytes());
            input.push(b'\n');
            batch += 1;
            if batch < HASH_FILES && done + batch < present {
                continue;
            }
            hashes.extend(self.hash_checkout_batch(&input, batch, workers)?);
            done += batch;
            self.checkout_progress(CheckoutStage::Hashing, done, present);
            input.clear();
            batch = 0;
        }
        Ok(hashes)
    }

    fn hash_checkout_batch(&self, input: &[u8], count: usize, workers: usize) -> Result<Vec<u8>> {
        self.check_cancellation()?;
        if workers > 1 && count >= MIN_PARALLEL_FILES {
            let half = count / 2;
            let offset = input
                .split_inclusive(|b| *b == b'\n')
                .take(half)
                .map(<[u8]>::len)
                .sum();
            let (a, b) = input.split_at(offset);
            // Always join and concatenate in path order. A failed child must
            // invalidate the whole checkout, never just its own slice.
            let (mut left, right) = parallel_reads(
                || self.hash_checkout_batch(a, half, workers / 2),
                || self.hash_checkout_batch(b, count - half, workers / 2),
            )?;
            left.extend(right);
            return Ok(left);
        }
        let mut cmd = self.repo.command("hash-object");
        cmd.args(["--no-filters", "--stdin-paths"]);
        let data = run_operation(&mut cmd, Some(input), self.cancel)?;
        if !data.ends_with(b"\n") || data.iter().filter(|&&b| b == b'\n').count() != count {
            return Err(invalid("未能核对全部检出文件的字节内容"));
        }
        Ok(data)
    }

    pub(crate) fn verify_conversions(&self, files: &[(&CheckedPath, &str)]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        self.checkout_progress(CheckoutStage::Conversion, 0, files.len());
        self.checkout_count(|c| c.converted_files += files.len());
        let mut start = 0;
        while start < files.len() {
            let mut size = 0;
            let mut end = start;
            for &(file, _) in files[start..].iter().take(BATCH_FILES) {
                // --batch splits the object name and path on whitespace.
                if file
                    .relative
                    .as_os_str()
                    .as_encoded_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_whitespace)
                    || file.bytes > BATCH_BYTES - size
                {
                    break;
                }
                size += file.bytes;
                end += 1;
            }
            end = end.max(start + 1);
            self.check_batch(&files[start..end])?;
            self.checkout_progress(CheckoutStage::Conversion, end, files.len());
            start = end;
        }
        Ok(())
    }

    fn filtered_blobs(&self) -> std::process::Command {
        let mut cmd = self.repo.command("cat-file");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .arg("--filters");
        cmd
    }

    fn check_batch(&self, files: &[(&CheckedPath, &str)]) -> Result<()> {
        let mut cmd = self.filtered_blobs();
        if let [(file, id)] = files {
            self.checkout_count(|c| c.conversion_batches += 1);
            cmd.arg(format!("--path={}", file.relative.display()))
                .arg(id);
            let data = run_operation(&mut cmd, None, self.cancel)?;
            return self.compare_checkout_bytes(file, &data);
        }
        let data = self.read_batch(&mut cmd, files)?;
        let Some(values) = parse_text_batch(files, &data)? else {
            let (a, b) = files.split_at(files.len() / 2);
            self.check_batch(a)?;
            return self.check_batch(b);
        };
        let lanes = if unc_checkout(&self.repo.root) {
            NETWORK_WORKERS
        } else {
            1
        };
        self.compare_group(&values, lanes)
    }

    fn read_batch(
        &self,
        cmd: &mut std::process::Command,
        files: &[(&CheckedPath, &str)],
    ) -> Result<Vec<u8>> {
        let mut input = Vec::new();
        for &(file, id) in files {
            input.extend(id.as_bytes());
            input.push(b' ');
            input.extend(file.relative.as_os_str().as_encoded_bytes());
            input.push(0);
        }
        cmd.args(["--batch", "-Z", "--buffer"]);
        self.checkout_count(|c| c.conversion_batches += 1);
        run_operation(cmd, Some(&input), self.cancel)
    }

    fn compare_checkout_bytes(&self, file: &CheckedPath, expected: &[u8]) -> Result<()> {
        self.check_cancellation()?;
        let mismatch = || {
            invalid(format!(
                "内容与核对版本不一致，保留现有文件 {}",
                file.relative.display()
            ))
        };
        if expected.len() as u64 != file.bytes {
            return Err(mismatch());
        }
        let mut actual = File::open(self.repo.root.join(&file.relative))?;
        if Some(FileIdentity::opened_file(&actual)?) != file.file_id {
            return Err(invalid("读取期间文件已被替换，请刷新"));
        }
        let mut remaining = expected;
        let mut buf = [0u8; 32 * 1024];
        loop {
            self.check_cancellation()?;
            let bytes = actual.read(&mut buf)?;
            if bytes == 0 {
                break;
            }
            self.checkout_count(|c| c.compared_bytes += bytes as u64);
            remaining = remaining.strip_prefix(&buf[..bytes]).ok_or_else(mismatch)?;
        }
        if !remaining.is_empty() {
            return Err(mismatch());
        }
        Ok(())
    }
}

type TextBatch<'a> = Vec<(&'a CheckedPath, &'a [u8])>;

fn parse_text_batch<'a>(
    files: &[(&'a CheckedPath, &str)],
    data: &'a [u8],
) -> Result<Option<TextBatch<'a>>> {
    // Git reports the *unconverted* blob size. NUL framing is only safe
    // with exactly one header and one payload per request, in input order.
    if data.iter().filter(|&&b| b == 0).count() != 2 * files.len() {
        return Ok(None);
    }
    let mut fields = data.split(|&b| b == 0);
    let mut values = Vec::with_capacity(files.len());
    for &(file, id) in files {
        let size = fields
            .next()
            .and_then(|header| header.strip_prefix(id.as_bytes()))
            .and_then(|tail| tail.strip_prefix(b" blob "))
            .and_then(|size| std::str::from_utf8(size).ok())
            .and_then(|size| size.parse::<usize>().ok())
            .ok_or_else(|| invalid("无法核对检出转换记录"))?;
        let expected = fields.next().ok_or_else(|| invalid("检出转换记录不完整"))?;
        if expected.len() < size || expected.len() > size.saturating_mul(2) {
            return Err(invalid("文件转换超出换行规则范围"));
        }
        values.push((file, expected));
    }
    if fields.next() != Some(b"".as_slice()) {
        return Err(invalid("检出转换记录不完整"));
    }
    Ok(Some(values))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_requires_the_right_oid_order_and_unambiguous_payloads() {
        let parent = std::env::current_dir().unwrap();
        let file = CheckedPath {
            relative: "中文 路径".into(),
            parent_id: FileIdentity::read(&parent).unwrap(),
            parent,
            bytes: 3,
            readonly: false,
            file_id: None,
        };
        let files = [(&file, "abc"), (&file, "def")];
        let parsed = parse_text_batch(&files, b"abc blob 2\0x\r\n\0def blob 0\0\0")
            .unwrap()
            .unwrap();
        assert_eq!(parsed[0].1, b"x\r\n");
        assert_eq!(parsed[1].1, b"");
        assert!(parse_text_batch(&files, b"def blob 2\0x\r\n\0abc blob 0\0\0").is_err());
        assert!(
            parse_text_batch(&files, b"abc blob 2\0x\0\0def blob 0\0\0")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_text_batch(&files, b"abc blob 2\0x\r\n\0def blob 0\0")
                .unwrap()
                .is_none()
        );
        assert!(parse_text_batch(&files, b"abc blob 99\0x\r\n\0def blob 0\0\0").is_err());
    }
}
