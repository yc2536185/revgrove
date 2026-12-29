//! Hash worktree files without filters. Only mismatches need Git's exact
//! checkout conversion. Never store objects or run a clean filter to decide
//! whether local bytes can be overwritten.
use super::{CheckoutStage, Operations, invalid};
use crate::protected_path::CheckedPath;
use revgrove_git::{FileIdentity, Result, run_operation};
use std::{fs::File, io::Read};

const HASH_FILES: usize = 8192;
const BATCH_FILES: usize = 2048;
const BATCH_BYTES: u64 = 16 * 1024 * 1024;

impl Operations<'_> {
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
            let mut cmd = self.repo.command("hash-object");
            cmd.args(["--no-filters", "--stdin-paths"]);
            let data = run_operation(&mut cmd, Some(&input), self.cancel)?;
            if !data.ends_with(b"\n") || data.iter().filter(|&&b| b == b'\n').count() != batch {
                return Err(invalid("未能核对全部检出文件的字节内容"));
            }
            hashes.extend(data);
            done += batch;
            self.checkout_progress(CheckoutStage::Hashing, done, present);
            input.clear();
            batch = 0;
        }
        Ok(hashes)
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

    fn check_batch(&self, files: &[(&CheckedPath, &str)]) -> Result<()> {
        let mut cmd = self.repo.command("cat-file");
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .arg("--filters");
        self.checkout_count(|c| c.conversion_batches += 1);
        if let [(file, id)] = files {
            cmd.arg(format!("--path={}", file.relative.display()))
                .arg(id);
            let data = run_operation(&mut cmd, None, self.cancel)?;
            return self.compare_checkout_bytes(file, &data);
        }
        let mut input = Vec::new();
        for &(file, id) in files {
            input.extend(id.as_bytes());
            input.push(b' ');
            input.extend(file.relative.as_os_str().as_encoded_bytes());
            input.push(0);
        }
        cmd.args(["--batch", "-Z", "--buffer"]);
        let data = run_operation(&mut cmd, Some(&input), self.cancel)?;
        // Git reports the *unconverted* blob size. Only use NUL framing
        // when there is exactly one header and one payload per request.
        // An embedded NUL in a forced-text blob makes the stream ambiguous.
        // Bisect read-only requests; a single --path result has no framing.
        if data.iter().filter(|&&b| b == 0).count() != 2 * files.len() {
            let (a, b) = files.split_at(files.len() / 2);
            self.check_batch(a)?;
            return self.check_batch(b);
        }
        let mut fields = data.split(|&b| b == 0);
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
            self.compare_checkout_bytes(file, expected)?;
        }
        if fields.next() != Some(b"".as_slice()) {
            return Err(invalid("检出转换记录不完整"));
        }
        Ok(())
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
