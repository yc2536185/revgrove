//! No source checkout is used here. A cached application builds the expected
//! commits first. Native git-am then has to reproduce every object ID from the
//! same pinned base in the disposable checkout before any pack can be used.
use super::{Identity, Trial, invalid};
use crate::{CancelToken, Result, archive::safe_component, is_oid, line, process, run_operation};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::PathBuf,
};

pub const MAILBOX_LIMIT: usize = 8 * 1024 * 1024;
const MAX_MAIL: usize = 2 * 1024 * 1024;
const MAX_MESSAGES: usize = 12;
const MAX_HEADERS: usize = 16 * 1024;
const MAX_MESSAGE_TEXT: usize = 64 * 1024;
const MAX_FILES: usize = 8192;
const MAX_TREE_BYTES: usize = 48 * 1024 * 1024;
const MAX_BLOB_BYTES: usize = 4 * 1024 * 1024;
const MAX_NEW_BYTES: usize = 32 * 1024 * 1024;
const MAX_PATHS_PER_MESSAGE: usize = 256;

pub struct MailReplay {
    pub id: String,
    pub author: String,
    pub email: String,
    pub author_date: String,
    pub message: String,
    pub files: Vec<PathBuf>,
}

fn utf8(raw: &[u8]) -> Result<&str> {
    std::str::from_utf8(raw).map_err(|_| invalid("邮件、元数据或文件名不是有效的 UTF-8"))
}

fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}')
}

// Validate a bounded RFC 2047 header before passing it to Git's C-string
// parser. In particular, an encoded NUL must not truncate an identity.
fn valid_b_header(data: &str) -> bool {
    let raw = data.trim_end_matches('=');
    if !data.len().is_multiple_of(4) || data.len() - raw.len() > 2 {
        return false;
    }
    let mut decoded = Vec::with_capacity(raw.len());
    let (mut bits, mut held) = (0u16, 0usize);
    for b in raw.bytes() {
        let value = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return false,
        };
        bits = (bits << 6) | u16::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            decoded.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    bits == 0 && std::str::from_utf8(&decoded).is_ok_and(|text| !text.chars().any(unsafe_char))
}

fn valid_words(mut field: &str) -> bool {
    while let Some((_, suffix)) = field.split_once("=?") {
        let mut parts = suffix.splitn(3, '?');
        let (Some(charset), Some(coding), Some(tail)) = (parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let Some((data, rest)) = tail.split_once("?=") else {
            return false;
        };
        if !charset.eq_ignore_ascii_case("utf-8") || data.is_empty() || !data.is_ascii() {
            return false;
        }
        if coding.eq_ignore_ascii_case("q") {
            let mut bytes = Vec::new();
            let mut input = data.as_bytes().iter().copied();
            while let Some(b) = input.next() {
                match b {
                    b'=' => {
                        let Some(hi) = input.next().and_then(|b| char::from(b).to_digit(16)) else {
                            return false;
                        };
                        let Some(lo) = input.next().and_then(|b| char::from(b).to_digit(16)) else {
                            return false;
                        };
                        bytes.push((16 * hi + lo) as u8);
                    }
                    b'?' => return false,
                    b if b.is_ascii_graphic() => bytes.push(b),
                    _ => return false,
                }
            }
            if !std::str::from_utf8(&bytes).is_ok_and(|s| !s.chars().any(unsafe_char)) {
                return false;
            }
        } else if coding.eq_ignore_ascii_case("b") {
            if !valid_b_header(data) {
                return false;
            }
        } else {
            return false;
        }
        field = rest;
    }
    true
}

fn path(bytes: &[u8], changed: bool) -> Result<String> {
    let name = utf8(bytes)?;
    if name.len() > 1024
        || name.chars().any(unsafe_char)
        || name.split('/').any(|part| {
            !safe_component(part)
                || matches!(
                    part.to_ascii_lowercase().as_str(),
                    "git~1" | ".git~1" | ".gitmodules"
                )
                || (changed && part.eq_ignore_ascii_case(".gitattributes"))
        })
    {
        return Err(invalid("邮件目录包含不安全路径、管理文件或不可显示的名称"));
    }
    Ok(name.to_owned())
}

fn headers(raw: &str) -> Result<()> {
    let (head, body) = raw
        .split_once("\n\n")
        .ok_or_else(|| invalid("邮件需要标准 LF 头和正文分隔"))?;
    if head.len() > MAX_HEADERS || head.contains('\r') || head.lines().count() > 128 {
        return Err(invalid("邮件头超出 16 KiB 或格式不受支持"));
    }
    let mut fields = BTreeMap::<String, String>::new();
    let mut last = String::new();
    for line in head.lines().skip(1) {
        if line.len() > 4096 || line.chars().any(|c| c != '\t' && unsafe_char(c)) {
            return Err(invalid("邮件头含不可见控制字符或超长字段"));
        }
        if line.starts_with([' ', '\t']) {
            let prev = fields
                .get_mut(&last)
                .ok_or_else(|| invalid("邮件续行缺少字段名"))?;
            prev.push(' ');
            prev.push_str(line.trim());
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("无效的邮件头字段"))?;
        last = name.to_ascii_lowercase();
        if !matches!(
            last.as_str(),
            "from"
                | "date"
                | "subject"
                | "mime-version"
                | "content-type"
                | "content-transfer-encoding"
                | "message-id"
                | "in-reply-to"
                | "references"
        ) || fields
            .insert(last.clone(), value.trim().to_owned())
            .is_some()
        {
            return Err(invalid(
                "仅接受未签名的标准 Git 邮件头，不支持重复字段、附件或额外指令",
            ));
        }
    }
    if ["from", "date", "subject"]
        .iter()
        .any(|key| fields.get(*key).is_none_or(|v| v.is_empty()))
        || fields
            .get("subject")
            .is_none_or(|s| !s.starts_with("[PATCH") || !s.contains(']'))
    {
        return Err(invalid("缺少 From、Date 或 [PATCH] 主题"));
    }
    for (key, value) in fields {
        let lower = value.to_ascii_lowercase();
        match key.as_str() {
            "content-type"
                if !matches!(
                    lower.replace([' ', '\t'], "").as_str(),
                    "text/plain"
                        | "text/plain;charset=utf-8"
                        | "text/plain;charset=\"utf-8\""
                        | "text/plain;charset=us-ascii"
                ) =>
            {
                return Err(invalid("仅支持 UTF-8 或 ASCII 纯文本邮件"));
            }
            "content-transfer-encoding" if !matches!(lower.as_str(), "7bit" | "8bit") => {
                return Err(invalid("仅支持 7bit / 8bit 邮件正文"));
            }
            "mime-version" if lower != "1.0" => return Err(invalid("MIME 版本不受支持")),
            _ => {}
        }
        if !valid_words(&value) {
            return Err(invalid("邮件头编码必须是完整的 UTF-8 编码词"));
        }
    }
    let preamble = body
        .split_once("\n---\n")
        .map_or(body, |(message, _)| message);
    if preamble.lines().any(|s| {
        s.split_once(':').is_some_and(|(label, _)| {
            matches!(
                label.trim().to_ascii_lowercase().as_str(),
                "from" | "date" | "subject"
            )
        })
    }) || body.contains("-----BEGIN PGP")
        || body.contains("-----BEGIN SSH SIGNATURE")
    {
        return Err(invalid("邮件包含嵌入身份或签名，不能安全还原"));
    }
    Ok(())
}

fn envelopes(bytes: &[u8]) -> Result<Vec<&[u8]>> {
    if bytes.is_empty()
        || bytes.len() > MAILBOX_LIMIT
        || bytes.contains(&0)
        || !bytes.ends_with(b"\n")
    {
        return Err(invalid("邮件需完整、无 NUL，且不超过 8 MiB"));
    }
    let text = utf8(bytes)?;
    let mut offsets = Vec::new();
    let mut pos = 0;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if i >= 120_000 || line.len() > 64 * 1024 {
            return Err(invalid("邮件超过 12 万行或单行超过 64 KiB"));
        }
        if let Some(rest) = line.strip_prefix("From ") {
            if offsets.len() >= MAX_MESSAGES
                || !rest
                    .strip_suffix(" Mon Sep 17 00:00:00 2001\n")
                    .is_some_and(is_oid)
            {
                return Err(invalid("邮件分隔行无效或超过 12 封"));
            }
            offsets.push(pos);
        }
        pos += line.len();
    }
    if offsets.first() != Some(&0) {
        return Err(invalid(
            "请选择 git format-patch 生成的 .patch 或 .mbox 文件",
        ));
    }
    offsets.push(pos);
    offsets
        .windows(2)
        .map(|w| {
            let mail = &text[w[0]..w[1]];
            if mail.len() > MAX_MAIL {
                return Err(invalid("每封邮件最多 2 MiB"));
            }
            headers(mail)?;
            Ok(mail.as_bytes())
        })
        .collect()
}

struct Message {
    author: Identity,
    date: String,
    message: String,
    patch: Vec<u8>,
}

#[derive(PartialEq, Eq)]
struct Blob {
    id: String,
    size: usize,
    mode: String,
}
type Tree = BTreeMap<String, Blob>;

struct Claimed {
    name: String,
    before: String,
    after: String,
}

impl Claimed {
    fn matches(id: &str, blob: Option<&Blob>) -> bool {
        blob.map_or_else(
            || id.bytes().all(|b| b == b'0'),
            |blob| blob.id.starts_with(id),
        )
    }
}

impl Trial {
    fn input(&self, args: &[&str], data: &[u8], cancel: &CancelToken) -> Result<Vec<u8>> {
        let mut cmd = self.lab.local()?;
        cmd.args(args);
        run_operation(&mut cmd, Some(data), cancel)
    }

    fn mail_message(&self, bytes: &[u8], i: usize, cancel: &CancelToken) -> Result<Message> {
        let msg = format!("message-{i}");
        let diff = format!("patch-{i}");
        let summary = self.input(
            &[
                "mailinfo",
                "-b",
                "--encoding=UTF-8",
                "--no-scissors",
                &msg,
                &diff,
            ],
            bytes,
            cancel,
        )?;
        let summary = utf8(&summary)?;
        if summary.lines().filter(|line| !line.is_empty()).count() != 4
            || summary.contains(['\0', '\r'])
        {
            return Err(invalid("邮件作者或主题不能无损解码"));
        }
        let field = |key: &str| -> Result<&str> {
            let mut values = summary.lines().filter_map(|s| s.strip_prefix(key));
            let value = values
                .next()
                .ok_or_else(|| invalid("Git 未找到完整的邮件作者、日期或主题"))?;
            if values.next().is_some()
                || value.is_empty()
                || value.chars().any(unsafe_char)
                || value.contains("=?")
            {
                return Err(invalid("邮件元数据重复、为空或无法准确解码"));
            }
            Ok(value)
        };
        let name = field("Author: ")?;
        let email = field("Email: ")?;
        let date = field("Date: ")?;
        let parts = date.split_ascii_whitespace().collect::<Vec<_>>();
        if parts.len() != 6
            || !parts[0].ends_with(',')
            || parts[3].len() != 4
            || parts[4].len() != 8
            || parts[5].len() != 5
            || !parts[5].starts_with(['+', '-'])
            || !parts[5][1..].bytes().all(|c| c.is_ascii_digit())
        {
            return Err(invalid("需要带明确时区的 Git 邮件日期"));
        }
        let subject = field("Subject: ")?;
        let mut who = self.lab.local()?;
        who.env("GIT_AUTHOR_NAME", name)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_AUTHOR_DATE", date)
            .args(["var", "GIT_AUTHOR_IDENT"]);
        let raw = run_operation(&mut who, None, cancel)?;
        let author = Identity::parse(utf8(raw.trim_ascii_end())?)?;
        if author.name() != name || author.email() != email {
            return Err(invalid("邮件作者不能无损还原"));
        }
        let body = fs::read(self.lab.path.join(msg))?;
        let body = utf8(&body)?.trim_end_matches('\n');
        let message = if body.is_empty() {
            format!("{subject}\n")
        } else {
            format!("{subject}\n\n{body}\n")
        };
        if message.len() > MAX_MESSAGE_TEXT
            || message
                .chars()
                .any(|c| !matches!(c, '\n' | '\t') && unsafe_char(c))
            || self.input(&["stripspace"], message.as_bytes(), cancel)? != message.as_bytes()
        {
            return Err(invalid("完整提交说明超过 64 KiB 或不能无损还原"));
        }
        let patch = fs::read(self.lab.path.join(diff))?;
        if patch.is_empty() || patch.len() > MAX_MAIL {
            return Err(invalid("邮件缺少可应用的差异"));
        }
        Ok(Message {
            author,
            date: date.to_owned(),
            message,
            patch,
        })
    }

    fn mail_tree(&self, tree: &str, cancel: &CancelToken) -> Result<Tree> {
        self.require(&[tree])?;
        let mut cmd = self.lab.local()?;
        cmd.args(["ls-tree", "-r", "-l", "-z", "--full-tree", tree, "--"]);
        let bytes = process::run(&mut cmd, cancel, &[0], false, |reader, _| {
            let mut raw = Vec::new();
            reader.take(4 * 1024 * 1024 + 1).read_to_end(&mut raw)?;
            if raw.len() > 4 * 1024 * 1024 {
                return Err(invalid("沙盒树清单超过 4 MiB"));
            }
            Ok(raw)
        })?;
        let mut entries = Tree::new();
        let mut total = 0usize;
        let mut names = BTreeSet::new();
        for row in bytes.split(|&b| b == 0).filter(|row| !row.is_empty()) {
            cancel.check()?;
            let (info, name) = utf8(row)?
                .split_once('\t')
                .ok_or_else(|| invalid("无法核实邮件树路径"))?;
            let fields = info.split_ascii_whitespace().collect::<Vec<_>>();
            let [mode, "blob", id, size] = fields.as_slice() else {
                return Err(invalid("邮件预演不支持子模块或特殊对象"));
            };
            if !matches!(*mode, "100644" | "100755") || !is_oid(id) {
                return Err(invalid("邮件预演仅支持普通文件"));
            }
            let size = size
                .parse::<usize>()
                .map_err(|_| invalid("无法读取邮件文件大小"))?;
            total = total.saturating_add(size);
            if size > MAX_BLOB_BYTES || total > MAX_TREE_BYTES || entries.len() >= MAX_FILES {
                return Err(invalid(
                    "预演树超过 8192 个文件、单文件 4 MiB 或总计 48 MiB",
                ));
            }
            let name = path(name.as_bytes(), false)?;
            if !names.insert(name.to_lowercase()) {
                return Err(invalid("存在大小写冲突的文件路径"));
            }
            entries.insert(
                name,
                Blob {
                    id: (*id).into(),
                    size,
                    mode: (*mode).into(),
                },
            );
        }
        Ok(entries)
    }

    fn claims(&self, patch: &[u8], cancel: &CancelToken) -> Result<Vec<Claimed>> {
        let raw = utf8(patch)?;
        let mut index = Vec::new();
        let mut count = 0usize;
        let mut hunks = 0;
        for row in raw.lines() {
            if row.starts_with("@@ ") {
                hunks += 1;
                if hunks > 4096 {
                    return Err(invalid("单封邮件的差异块超过 4096 处"));
                }
            }
            if row.starts_with("diff --git ") {
                count += 1;
            }
            if count > MAX_PATHS_PER_MESSAGE {
                return Err(invalid("每封邮件最多修改 256 个文件"));
            }
            if row.starts_with("GIT binary patch")
                || row.starts_with("Binary files ")
                || row.starts_with("rename ")
                || row.starts_with("copy ")
                || row.starts_with("old mode ")
                || row.starts_with("new mode ")
                || row.starts_with("new file mode ") && !row.ends_with(" 100644")
                || row.starts_with("deleted file mode ") && !row.ends_with(" 100644")
            {
                return Err(invalid(
                    "导入仅支持普通文本改动，不支持二进制、重命名、链接或模式转换",
                ));
            }
            if let Some(data) = row.strip_prefix("index ") {
                let pair = data
                    .split_ascii_whitespace()
                    .next()
                    .and_then(|s| s.split_once(".."))
                    .ok_or_else(|| invalid("缺少文件版本标识"))?;
                for oid in [pair.0, pair.1] {
                    if !(7..=self.width).contains(&oid.len())
                        || !oid.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err(invalid("文件版本标识长度或编码无效"));
                    }
                }
                index.push(pair);
            }
        }
        if count == 0 || count != index.len() {
            return Err(invalid("文件清单与补丁版本标识不一致"));
        }
        let stats = self.input(&["apply", "--numstat", "-z", "-"], patch, cancel)?;
        let records = stats
            .split(|&b| b == 0)
            .filter(|r| !r.is_empty())
            .collect::<Vec<_>>();
        if records.len() != count {
            return Err(invalid("邮件路径数量与补丁不一致"));
        }
        let mut names = BTreeSet::new();
        records
            .into_iter()
            .zip(index)
            .map(|(record, (before, after))| {
                let mut fields = record.splitn(3, |&b| b == b'\t');
                for n in [fields.next(), fields.next()] {
                    if !n.is_some_and(|n| !n.is_empty() && n.iter().all(u8::is_ascii_digit)) {
                        return Err(invalid("不支持二进制或歧义路径"));
                    }
                }
                let name = path(fields.next().ok_or_else(|| invalid("缺少变更路径"))?, true)?;
                if !names.insert(name.to_lowercase()) {
                    return Err(invalid("单封邮件中存在重复路径"));
                }
                Ok(Claimed {
                    name,
                    before: before.into(),
                    after: after.into(),
                })
            })
            .collect()
    }

    pub fn rehearse_mail(
        &self,
        base: &str,
        bytes: &[u8],
        committer: &Identity,
        cancel: &CancelToken,
    ) -> Result<Vec<MailReplay>> {
        self.require(&[base])?;
        let mails = envelopes(bytes)?;
        let mut parent = base.to_owned();
        let mut tree = self.mail_tree(base, cancel)?;
        let mut replay = Vec::new();
        let mut added = 0usize;
        self.lab.run(&["read-tree", base], cancel)?;
        let mut paths = Vec::new();
        for name in tree.keys() {
            paths.extend_from_slice(name.as_bytes());
            paths.push(0);
        }
        if !paths.is_empty() {
            let attrs = self.input(
                &[
                    "check-attr",
                    "--cached",
                    "--stdin",
                    "-z",
                    "filter",
                    "working-tree-encoding",
                    "ident",
                ],
                &paths,
                cancel,
            )?;
            let parts = attrs.split(|&b| b == 0).collect::<Vec<_>>();
            if parts.len() != tree.len() * 9 + 1
                || parts
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .any(|r| !matches!(r[2], b"unset" | b"unspecified"))
            {
                return Err(invalid(
                    "基点包含自定义筛选、编码或标识替换，不能安全检出沙盒",
                ));
            }
        }
        for (i, mail) in mails.into_iter().enumerate() {
            cancel.check()?;
            let m = self.mail_message(mail, i, cancel)?;
            let claims = self.claims(&m.patch, cancel)?;
            if claims
                .iter()
                .any(|c| !Claimed::matches(&c.before, tree.get(&c.name)))
            {
                return Err(invalid(format!(
                    "第 {} 封邮件的原文件与目标分支不同，未导入",
                    i + 1
                )));
            }
            self.input(
                &["apply", "--cached", "--whitespace=nowarn", "-"],
                &m.patch,
                cancel,
            )?;
            let id = line(&self.lab.run(&["write-tree"], cancel)?)?.to_owned();
            let next = self.mail_tree(&id, cancel)?;
            let changes = tree
                .keys()
                .chain(next.keys())
                .filter(|p| tree.get(*p) != next.get(*p))
                .collect::<BTreeSet<_>>();
            if changes.len() != claims.len()
                || claims.iter().any(|c| {
                    !changes.contains(&c.name) || !Claimed::matches(&c.after, next.get(&c.name))
                })
            {
                return Err(invalid("邮件声称的文件版本与演算结果不一致"));
            }
            for p in changes {
                added = added.saturating_add(next.get(p).map_or(0, |blob| blob.size));
            }
            if added > MAX_NEW_BYTES {
                return Err(invalid("邮件系列产生的文件内容累计超过 32 MiB"));
            }
            let oid = self.commit(&id, &parent, &m.author, committer, &m.message, cancel)?;
            parent = oid.clone();
            tree = next;
            replay.push(MailReplay {
                id: oid,
                author: m.author.name,
                email: m.author.email,
                author_date: m.date,
                message: m.message,
                files: claims.into_iter().map(|c| PathBuf::from(c.name)).collect(),
            });
        }
        cancel.check()?;
        // None of the above touched a working tree. Only after verifying all
        // paths, blob sizes and transitions may Git materialize a private copy.
        // One-tree read replaces the private index. --reset requires a
        // working tree, which deliberately does not exist at this point.
        self.lab.run(&["read-tree", base], cancel)?;
        fs::create_dir(self.lab.path.join("checkout"))?;
        let mut checkout = self.lab.mail_checkout()?;
        checkout.args(["checkout-index", "--all"]);
        run_operation(&mut checkout, None, cancel)?;
        let mut am = self.lab.mail_checkout()?;
        committer.env(&mut am, "COMMITTER");
        am.args([
            "am",
            "--quiet",
            "--patch-format=mbox",
            "--keep-cr",
            "--keep-non-patch",
            "--no-message-id",
            "--no-scissors",
            "--no-3way",
            "--no-gpg-sign",
            "--no-rerere-autoupdate",
            "--whitespace=nowarn",
        ]);
        run_operation(&mut am, Some(bytes), cancel)?;
        let actual = self
            .lab
            .run(&["rev-list", "--reverse", &format!("{base}..HEAD")], cancel)?;
        if !utf8(&actual)?
            .lines()
            .eq(replay.iter().map(|r| r.id.as_str()))
        {
            return Err(invalid(
                "git am 与逐封核对的提交链、作者、日期、完整说明或文件树不一致，未写入原仓库",
            ));
        }
        let mut status = self.lab.mail_checkout()?;
        status.args(["status", "--porcelain=v1", "-z", "--untracked-files=all"]);
        if !run_operation(&mut status, None, cancel)?.is_empty() {
            return Err(invalid("模拟导入后沙盒不干净，已取消"));
        }
        Ok(replay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> String {
        format!(
            "From {} Mon Sep 17 00:00:00 2001\nFrom: Test <test@example.invalid>\nDate: Mon, 1 Jan 2001 18:00:00 +0800\nSubject: [PATCH] =?UTF-8?q?=E4=B8=AD=E6=96=87?=\nMIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\n\n---\nbody\n",
            "a".repeat(40)
        )
    }

    #[test]
    fn raw_headers_and_message_count_are_bounded_before_running_git() {
        let source = message();
        assert_eq!(
            envelopes(source.repeat(MAX_MESSAGES).as_bytes())
                .unwrap()
                .len(),
            MAX_MESSAGES
        );
        for input in [
            source.repeat(MAX_MESSAGES + 1),
            source.replace("body", &"x".repeat(65537)),
            source.replace("body", &"line\n".repeat(120001)),
            source.replace("body", &"x".repeat(64).repeat(32769)),
            source.replace("text/plain", "multipart/mixed"),
            source.replace("8bit", "base64"),
            source.replace("Subject:", "From: another@example.invalid\nSubject:"),
            source.replace("8bit", "8bit\nContent-Disposition: attachment"),
            source.replace("body", "-----BEGIN PGP SIGNATURE-----"),
            source.replace("=?UTF-8?q?", "=?GBK?q?"),
            source.replace("=E4", "=00"),
            source.replace("=E4", "=21"),
            source.replace("=E4", "=ZZ"),
            source.replace("body", "From sender Mon Sep 17 00:00:00 2001"),
        ] {
            assert!(envelopes(input.as_bytes()).is_err());
        }
        assert!(valid_words("=?UTF-8?B?5Lit5paH?= =?UTF-8?B?YQ==?="));
        assert!(!valid_words("=?UTF-8?B?invalid===?="));
        for encoded in [
            "AA==", "Cg==", "wA==", "QQA=", "YQ=A", "YQ=A=", "YQ==a", "AB==",
        ] {
            assert!(!valid_words(&format!("=?UTF-8?B?{encoded}?=")));
        }
        assert!(envelopes(&vec![b'A'; MAILBOX_LIMIT + 1]).is_err());
    }

    #[test]
    fn uninterpretable_paths_are_never_materialized() {
        for input in [
            b"../x".as_slice(),
            b"/x",
            b".git/config",
            b"a/.gitmodules",
            b".gitattributes",
            b"dir/git~1/config",
            b"x:stream",
            b"CON.txt",
            b"..\\a",
            b"file\xff",
            b"line\nbreak",
        ] {
            assert!(path(input, true).is_err());
        }
    }
}
