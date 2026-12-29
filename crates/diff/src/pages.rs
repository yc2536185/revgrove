//! Byte pages for large source files and binary inspection. No page can
//! be interpreted as a patch, stage selection or generated file content.

use std::{fmt::Write, ops::Range};

pub const PAGE_BYTES: u64 = 32 * 1024;
pub const GUARD: u64 = 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Format {
    #[default]
    Utf8,
    Gb18030,
    Utf16Le,
    Utf16Be,
    Hex,
}

impl Format {
    /// UTF-32LE shares the first two bytes. Leave its longer signature
    /// alone, and never infer an encoding just from a file extension.
    pub fn utf16_bom(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [0xff, 0xfe, 0, 0, ..] => None,
            [0xff, 0xfe, ..] => Some(Self::Utf16Le),
            [0xfe, 0xff, ..] => Some(Self::Utf16Be),
            _ => None,
        }
    }

    pub fn is_utf16(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    fn code_unit(self, data: &[u8]) -> Option<u16> {
        let pair = data.get(..2)?.try_into().ok()?;
        match self {
            Self::Utf16Le => Some(u16::from_le_bytes(pair)),
            Self::Utf16Be => Some(u16::from_be_bytes(pair)),
            _ => None,
        }
    }

    fn scalar(self, data: &[u8]) -> (char, usize) {
        let Some(first) = self.code_unit(data) else {
            return (char::REPLACEMENT_CHARACTER, 1);
        };
        if let 0xd800..=0xdbff = first
            && let Some(second @ 0xdc00..=0xdfff) = self.code_unit(&data[2..])
        {
            let point = 0x10000 + (u32::from(first - 0xd800) << 10) + u32::from(second - 0xdc00);
            return (
                char::from_u32(point).unwrap_or(char::REPLACEMENT_CHARACTER),
                4,
            );
        }
        (
            char::from_u32(u32::from(first)).unwrap_or(char::REPLACEMENT_CHARACTER),
            2,
        )
    }

    /// The window starts at an even file offset. Shift a nominal cut to
    /// the end of a code unit, valid surrogate pair or CRLF if necessary.
    pub fn utf16_cut(self, bytes: &[u8], at: usize) -> usize {
        let at = (at.saturating_add(at % 2)).min(bytes.len());
        if !self.is_utf16() || at < 2 || at >= bytes.len() {
            return at;
        }
        let left = self.code_unit(&bytes[at - 2..]);
        let right = self.code_unit(&bytes[at..]);
        match (left, right) {
            (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff)) | (Some(13), Some(10)) => at + 2,
            _ => at,
        }
    }

    /// Exact byte pattern for the chosen display encoding. Text is never
    /// searched using the bytes of a lossy replacement.
    pub fn needle(self, text: &str) -> Result<Vec<u8>, &'static str> {
        if text.len() > 16384 {
            return Err("搜索内容过长");
        }
        let bytes = match self {
            Self::Utf8 => text.as_bytes().to_owned(),
            Self::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Self::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            Self::Gb18030 => {
                let (value, _, errors) = encoding_rs::GB18030.encode(text);
                if errors {
                    return Err("搜索内容不能用 GB18030 表达");
                }
                value.into_owned()
            }
            Self::Hex => {
                let mut out = vec![];
                for word in text.split_whitespace() {
                    let value = word
                        .strip_prefix("0x")
                        .or_else(|| word.strip_prefix("0X"))
                        .unwrap_or(word);
                    if value.is_empty()
                        || !value.len().is_multiple_of(2)
                        || !value.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err("请输入十六进制字节，例如 FF 00 A1");
                    }
                    for start in (0..value.len()).step_by(2) {
                        out.push(
                            u8::from_str_radix(&value[start..start + 2], 16)
                                .map_err(|_| "十六进制字节无效")?,
                        );
                    }
                }
                out
            }
        };
        if bytes.is_empty() || bytes.len() > 4096 {
            return Err("搜索内容需为 1 至 4096 字节");
        }
        Ok(bytes)
    }

    /// Convert verified source bytes, never a rendered row with its address,
    /// visual wrapping, expanded tabs or placeholder characters.
    pub fn copy_text(self, start: u64, bytes: &[u8]) -> Result<String, &'static str> {
        const LOSSY: &str = "选区不是完整的有效文本，请切到十六进制查看";
        if bytes.is_empty() || bytes.len() > (PAGE_BYTES + GUARD) as usize {
            return Err("复制范围为空或超过单页上限");
        }
        let text = match self {
            Self::Hex => {
                let mut hex = String::with_capacity(bytes.len() * 3);
                for (i, byte) in bytes.iter().enumerate() {
                    if i != 0 {
                        hex.push(' ');
                    }
                    let _ = write!(hex, "{byte:02X}");
                }
                hex
            }
            Self::Utf8 => std::str::from_utf8(bytes).map_err(|_| LOSSY)?.to_owned(),
            Self::Gb18030 => encoding_rs::GB18030
                .decode_without_bom_handling_and_without_replacement(bytes)
                .ok_or(LOSSY)?
                .into_owned(),
            Self::Utf16Le | Self::Utf16Be => {
                if !start.is_multiple_of(2) || !bytes.len().is_multiple_of(2) {
                    return Err(LOSSY);
                }
                let units = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| self.code_unit(pair).unwrap());
                let skip = usize::from(start == 0 && self.code_unit(bytes) == Some(0xfeff));
                char::decode_utf16(units.skip(skip))
                    .collect::<Result<String, _>>()
                    .map_err(|_| LOSSY)?
            }
        };
        if text.is_empty() || text.contains('\0') {
            return Err("选区为空或含有 NUL，请切到十六进制复制");
        }
        Ok(text)
    }
}

pub fn nominal(size: u64, number: u64) -> Range<u64> {
    let start = number.saturating_mul(PAGE_BYTES).min(size);
    start..start.saturating_add(PAGE_BYTES).min(size)
}

fn utf8_size(data: &[u8]) -> usize {
    let width = match data[0] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return 1,
    };
    if data
        .get(..width)
        .is_some_and(|bytes| std::str::from_utf8(bytes).is_ok())
    {
        width
    } else {
        1
    }
}

/// Given GUARD bytes of look-behind and look-ahead, advance a nominal cut
/// to the end of the scalar or CRLF pair containing it. Both neighbouring
/// pages use the same cut, with ownership assigned to the first byte.
pub fn utf8_cut(data: &[u8], at: usize) -> usize {
    if at == 0 || at >= data.len() {
        return at.min(data.len());
    }
    if data[at - 1] == b'\r' && data[at] == b'\n' {
        return at + 1;
    }
    if data[at] & 0xc0 != 0x80 {
        return at;
    }
    for from in at.saturating_sub(3)..at {
        let end = from + utf8_size(&data[from..]);
        if end > at {
            return end;
        }
    }
    at
}

fn gb_size(bytes: &[u8]) -> usize {
    match bytes {
        [0x81..=0xfe, b'0'..=b'9', 0x81..=0xfe, b'0'..=b'9', ..] => 4,
        [0x81..=0xfe, 0x40..=0x7e | 0x80..=0xfe, ..] => 2,
        _ => 1,
    }
}

/// A GBK trail can also be a lead, so inspecting just four neighbouring
/// bytes cannot determine the encoding phase. Retain a one-byte shift per
/// page while advancing from the last known boundary. Cap metadata at 4 MiB.
#[derive(Default, Debug)]
pub struct GbBoundaries {
    shifts: Vec<u8>,
    consumed: u64,
    tail: Vec<u8>,
}

impl GbBoundaries {
    pub fn consumed(&self) -> u64 {
        self.consumed
    }
    pub fn offset(&self, page: u64) -> Option<u64> {
        if page == 0 {
            return Some(0);
        }
        let i = usize::try_from(page - 1).ok()?;
        let shift = u64::from(*self.shifts.get(i)?);
        page.checked_mul(PAGE_BYTES)?.checked_add(shift)
    }
    pub fn extend(&mut self, chunk: &[u8], last: bool) -> Result<(), &'static str> {
        let start = self.consumed - self.tail.len() as u64;
        let mut data = std::mem::take(&mut self.tail);
        data.extend_from_slice(chunk);
        let mut pos = 0;
        let mut next = (self.shifts.len() as u64 + 1) * PAGE_BYTES;
        while pos < data.len() && (last || data.len() - pos >= GUARD as usize) {
            let rest = &data[pos..];
            pos += if rest.starts_with(b"\r\n") {
                2
            } else {
                gb_size(rest)
            };
            let raw = start + pos as u64;
            if raw >= next {
                if self.shifts.len() >= 4 * 1024 * 1024 {
                    return Err("GB18030 页索引超出 4 MiB 上限，请切换十六进制");
                }
                self.shifts.push((raw - next) as u8);
                next += PAGE_BYTES;
            }
        }
        self.tail.extend_from_slice(&data[pos..]);
        self.consumed += chunk.len() as u64;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct BytePage {
    pub format: Format,
    pub start: u64,
    bytes: Box<[u8]>,
    cuts: Vec<u32>,
    eof: bool,
}

#[derive(Debug)]
pub struct PageRow {
    pub range: Range<u64>,
    pub text: String,
    /// UTF-8 display range of a hit intersecting this row.
    pub highlights: Vec<Range<usize>>,
    /// The suffix distinguishes a visual break from a physical line ending.
    pub ending: &'static str,
}

fn unit(data: &[u8], format: Format) -> usize {
    match format {
        Format::Utf16Le | Format::Utf16Be => format.scalar(data).1,
        Format::Gb18030 => gb_size(data),
        _ => utf8_size(data),
    }
}

impl BytePage {
    /// Split a bounded, already aligned slice. Only store cut positions;
    /// presentation strings and highlights are built for visible rows.
    pub fn new(
        format: Format,
        start: u64,
        bytes: Vec<u8>,
        eof: bool,
        width: usize,
    ) -> Option<Self> {
        if bytes.len() > PAGE_BYTES as usize + GUARD as usize
            || (format.is_utf16() && !start.is_multiple_of(2) && !bytes.is_empty())
            || start.checked_add(bytes.len() as u64).is_none()
        {
            return None;
        }
        let mut page = Self {
            format,
            start,
            bytes: bytes.into_boxed_slice(),
            cuts: Vec::new(),
            eof,
        };
        page.reflow(width);
        Some(page)
    }

    /// Recompute only row boundaries when a pane is resized or a side is
    /// hidden. Byte addresses, search results and page ownership stay exact.
    pub fn reflow(&mut self, width: usize) {
        let format = self.format;
        let bytes = self.bytes.as_ref();
        let cuts = &mut self.cuts;
        cuts.clear();
        cuts.push(0);
        let mut pos = 0;
        let mut column = 0;
        let width = width.clamp(4, 512);
        if format == Format::Hex {
            while pos < bytes.len() {
                pos = (pos + width.min(32)).min(bytes.len());
                cuts.push(pos as u32);
            }
        } else {
            while pos < bytes.len() {
                let part = &bytes[pos..];
                let (length, character) = if format.is_utf16() {
                    let (ch, n) = format.scalar(part);
                    (n, ch)
                } else {
                    (unit(part, format), char::from(part[0]))
                };
                let crlf = character == '\r'
                    && if format.is_utf16() {
                        format.code_unit(&part[length..]) == Some(10)
                    } else {
                        part.starts_with(b"\r\n")
                    };
                if crlf || character == '\n' {
                    pos += if crlf { length * 2 } else { length };
                    cuts.push(pos as u32);
                    column = 0;
                    continue;
                }
                let width_of = match character {
                    '\u{feff}' if self.start == 0 && pos == 0 => 0,
                    '\t' => 4,
                    '\0'..='\u{7f}' => 1,
                    _ => 2,
                };
                if column + width_of > width {
                    cuts.push(pos as u32);
                    column = 0;
                }
                column += width_of;
                pos += length;
            }
            if cuts.last().copied() != Some(pos as u32) {
                cuts.push(pos as u32);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.cuts.len() - 1
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn range(&self) -> Range<u64> {
        self.start..self.start + self.bytes.len() as u64
    }
    /// The visible part of a cross-page hit must agree with the source again
    /// at copy time. Offsets are absolute, like the addresses in the viewer.
    pub fn bytes_at(&self, range: Range<u64>) -> Option<&[u8]> {
        let from = usize::try_from(range.start.checked_sub(self.start)?).ok()?;
        let to = usize::try_from(range.end.checked_sub(self.start)?).ok()?;
        self.bytes.get(from..to)
    }
    /// A byte search for ASCII may match the trail of a GB18030 character.
    /// Decode from a known boundary instead of inferring character phase.
    pub fn is_unit_boundary(&self, offset: u64) -> bool {
        if offset == self.range().end {
            return true;
        }
        let Some(row) = self.locate(offset) else {
            return false;
        };
        if self.format == Format::Hex {
            return true;
        }
        let mut at = self.cuts[row] as usize;
        let target = (offset - self.start) as usize;
        while at < target {
            at += unit(&self.bytes[at..], self.format);
        }
        at == target
    }
    pub fn row_start(&self, index: usize) -> Option<u64> {
        (index < self.len()).then(|| self.start + u64::from(self.cuts[index]))
    }
    pub fn locate(&self, offset: u64) -> Option<usize> {
        if !self.range().contains(&offset) {
            return None;
        }
        Some(
            self.cuts
                .partition_point(|&v| u64::from(v) <= offset - self.start)
                - 1,
        )
    }
    pub fn raw(&self, index: usize) -> Option<&[u8]> {
        let first = *self.cuts.get(index)? as usize;
        let end = *self.cuts.get(index + 1)? as usize;
        self.bytes.get(first..end)
    }

    pub fn row(&self, index: usize, hit: Option<&Range<u64>>) -> Option<PageRow> {
        let data = self.raw(index)?;
        let start = self.start + u64::from(self.cuts[index]);
        let range = start..start + data.len() as u64;
        let active = hit.filter(|r| r.start < range.end && r.end > range.start);
        let mut text = String::new();
        let mut highlights = vec![];
        if self.format == Format::Hex {
            for (i, b) in data.iter().enumerate() {
                if i != 0 {
                    text.push(' ');
                }
                let _ = write!(text, "{b:02X}");
            }
            text.push_str("  ");
            let ascii = text.len();
            for &b in data {
                text.push(if (32..127).contains(&b) {
                    b as char
                } else {
                    '.'
                });
            }
            if let Some(hit) = active {
                let a = (hit.start.max(start) - start) as usize;
                let b = (hit.end.min(range.end) - start) as usize;
                if b > a {
                    highlights.push(a * 3..b * 3 - 1);
                    highlights.push(ascii + a..ascii + b);
                }
            }
            return Some(PageRow {
                range,
                text,
                highlights,
                ending: "",
            });
        }
        let fallback = if self.eof && index + 1 == self.len() {
            "EOF"
        } else {
            "↪"
        };
        let (body, ending) = if self.format.is_utf16() {
            let at_end = |n: usize| {
                data.len()
                    .checked_sub(n)
                    .and_then(|i| self.format.code_unit(&data[i..]))
            };
            if data.len().is_multiple_of(2) && at_end(2) == Some(10) {
                if at_end(4) == Some(13) {
                    (&data[..data.len() - 4], "CRLF")
                } else {
                    (&data[..data.len() - 2], "LF")
                }
            } else {
                (data, fallback)
            }
        } else if let Some(data) = data.strip_suffix(b"\r\n") {
            (data, "CRLF")
        } else if let Some(data) = data.strip_suffix(b"\n") {
            (data, "LF")
        } else {
            (data, fallback)
        };
        let mut pos = 0;
        let mut selected = None;
        while pos < body.len() {
            let width = unit(&body[pos..], self.format);
            let end = pos + width;
            let bytes = &body[pos..end];
            let before = text.len();
            match bytes {
                _ if self.format.is_utf16() => match self.format.scalar(bytes).0 {
                    '\u{feff}' if start == 0 && pos == 0 => {}
                    '\t' => text.push_str("    "),
                    ch if ch.is_control() => text.push('·'),
                    ch => text.push(ch),
                },
                [b'\t'] => text.push_str("    "),
                [b] if *b < 32 || *b == 127 => text.push('·'),
                [b] if *b < 128 => text.push(*b as char),
                _ if self.format == Format::Gb18030 => {
                    text.push_str(&encoding_rs::GB18030.decode_without_bom_handling(bytes).0)
                }
                _ => text.push_str(&String::from_utf8_lossy(bytes)),
            }
            if before < text.len()
                && active
                    .is_some_and(|h| h.start < start + end as u64 && start + (pos as u64) < h.end)
            {
                let from = selected.get_or_insert(before..text.len());
                from.end = text.len();
            }
            pos = end;
        }
        highlights.extend(selected);
        Some(PageRow {
            range,
            text,
            highlights,
            ending,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_uses_the_original_ranges_tabs_and_endings_in_each_encoding() {
        let text = "甲\tZ\r\n🚀\n末";
        for format in [
            Format::Utf8,
            Format::Gb18030,
            Format::Utf16Le,
            Format::Utf16Be,
        ] {
            let bytes = format.needle(text).unwrap();
            let page = BytePage::new(format, 200, bytes.clone(), false, 4).unwrap();
            assert_eq!(page.bytes_at(page.range()).unwrap(), bytes);
            assert_eq!(format.copy_text(200, &bytes).unwrap(), text);
            assert!(page.is_unit_boundary(200));
            assert!(!page.is_unit_boundary(201));
            assert!(page.is_unit_boundary(page.range().end));
            assert!(!page.is_unit_boundary(page.range().end + 1));
            assert!(page.bytes_at(199..201).is_none());
            if format.is_utf16() {
                let with_bom = format.needle(&format!("\u{feff}{text}")).unwrap();
                assert_eq!(format.copy_text(0, &with_bom).unwrap(), text);
                assert_eq!(
                    format.copy_text(2, &with_bom).unwrap(),
                    format!("\u{feff}{text}")
                );
            }
        }
        assert_eq!(
            Format::Hex.copy_text(3, &[0, 0xab, 0xff]).unwrap(),
            "00 AB FF"
        );
    }

    #[test]
    fn clipboard_rejects_broken_units_nuls_and_partial_gb_characters() {
        for (format, bytes) in [
            (Format::Utf8, &[0xff][..]),
            (Format::Gb18030, &[0x81]),
            (Format::Utf16Le, &[0, 0xd8]),
            (Format::Utf16Be, &[0, 65, 0]),
            (Format::Utf8, &b"a\0b"[..]),
        ] {
            assert!(format.copy_text(0, bytes).is_err());
        }
        let page = BytePage::new(Format::Gb18030, 0, vec![0x81, 0x41, 0x41], true, 40).unwrap();
        assert!(!page.is_unit_boundary(1));
        assert!(page.is_unit_boundary(2));
        assert!(Format::Utf16Le.copy_text(1, &[0x41, 0]).is_err());
        assert!(Format::Hex.copy_text(0, &[]).is_err());
        assert!(
            Format::Hex
                .copy_text(0, &vec![1; (PAGE_BYTES + GUARD + 1) as usize])
                .is_err()
        );
    }

    #[test]
    fn utf16_source_bytes_and_selection_survive_page_edges_and_reflow() {
        for format in [Format::Utf16Le, Format::Utf16Be] {
            for joined in ["\r\n", "🦀"] {
                let mut bytes = format.needle("\u{feff}头\t").unwrap();
                assert_eq!(Format::utf16_bom(&bytes), Some(format));
                while bytes.len() < (PAGE_BYTES - 2) as usize {
                    bytes.extend(format.needle("a").unwrap());
                }
                bytes.extend(format.needle(joined).unwrap());
                bytes.extend(format.needle("中\n尾").unwrap());
                let cut = format.utf16_cut(&bytes, PAGE_BYTES as usize);
                assert_eq!(cut, PAGE_BYTES as usize + 2);
                assert_eq!(format.utf16_cut(&bytes[PAGE_BYTES as usize - 4..], 4), 6);
                let mut a = BytePage::new(format, 0, bytes[..cut].to_vec(), false, 20).unwrap();
                let b = BytePage::new(format, cut as u64, bytes[cut..].to_vec(), true, 20).unwrap();
                for width in [4, 11, 29, 64] {
                    a.reflow(width);
                    let reconstructed = (0..a.len())
                        .flat_map(|i| a.raw(i).unwrap().iter().copied())
                        .collect::<Vec<_>>();
                    assert_eq!(reconstructed, bytes[..cut]);
                    assert!(a.row(0, None).unwrap().text.starts_with("头"));
                    let last = a
                        .row(a.len() - 1, Some(&(PAGE_BYTES..PAGE_BYTES + 1)))
                        .unwrap();
                    if joined == "\r\n" {
                        assert_eq!(last.ending, "CRLF");
                        assert!(!last.text.contains('·'));
                    } else {
                        assert_eq!(&last.text[last.highlights[0].clone()], "🦀");
                        assert_eq!(last.ending, "↪");
                    }
                    assert_eq!(a.locate(PAGE_BYTES), Some(a.len() - 1));
                    assert_eq!(b.row(0, None).unwrap().text, "中");
                    assert_eq!(b.row(0, None).unwrap().ending, "LF");
                    assert_eq!(b.row(1, None).unwrap().text, "尾");
                    assert_eq!(b.row(1, None).unwrap().ending, "EOF");
                }
            }
        }
    }

    #[test]
    fn utf16_never_splits_an_odd_tail_or_hides_unpaired_surrogates() {
        assert_eq!(Format::utf16_bom(&[255, 254, 0, 0]), None);
        assert_eq!(Format::utf16_bom(&[b'A', 0, b'B', 0]), None);
        assert_eq!(Format::Utf16Le.needle("A测").unwrap(), [65, 0, 0x4b, 0x6d]);
        assert_eq!(Format::Utf16Be.needle("A测").unwrap(), [0, 65, 0x6d, 0x4b]);
        for format in [Format::Utf16Le, Format::Utf16Be] {
            let mut bytes = format.needle("A\n").unwrap();
            bytes.extend(if format == Format::Utf16Le {
                0xd83du16.to_le_bytes()
            } else {
                0xd83du16.to_be_bytes()
            });
            bytes.extend(format.needle("中").unwrap());
            bytes.push(10);
            let page = BytePage::new(format, 0, bytes.clone(), true, 80).unwrap();
            let last = page.row(1, None).unwrap();
            assert_eq!(last.text, "�中�");
            assert_eq!(last.ending, "EOF");
            assert_eq!(last.range.end, bytes.len() as u64);
            assert!(BytePage::new(format, 1, bytes, true, 80).is_none());
        }
    }

    #[test]
    fn utf8_and_crlf_edges_have_exactly_one_owner() {
        for joined in ["中文", "🦀", "é", "\r\n"] {
            for preceding in 1..joined.len() {
                let mut bytes = vec![b'a'; PAGE_BYTES as usize - preceding];
                bytes.extend(joined.as_bytes());
                bytes.extend(b"right");
                let boundary = utf8_cut(&bytes, PAGE_BYTES as usize);
                let near = PAGE_BYTES as usize - 4;
                assert_eq!(near + utf8_cut(&bytes[near..], 4), boundary);
                assert!(std::str::from_utf8(&bytes[..boundary]).is_ok());
                assert!(std::str::from_utf8(&bytes[boundary..]).is_ok());
                assert!(!bytes[..boundary].ends_with(b"\r"));
                assert_eq!([&bytes[..boundary], &bytes[boundary..]].concat(), bytes);
            }
        }
    }

    #[test]
    fn gb18030_index_tracks_ambiguous_leads_and_four_byte_characters() {
        let raw = Format::Gb18030.needle("中文🦀").unwrap();
        for k in 1..=7 {
            let mut bytes = vec![b'a'; PAGE_BYTES as usize - k];
            bytes.extend(raw.repeat(8192));
            let mut index = GbBoundaries::default();
            for segment in bytes.chunks(997) {
                index.extend(segment, false).unwrap();
            }
            index.extend(&[], true).unwrap();
            assert_eq!(index.consumed(), bytes.len() as u64);
            let boundary = index.offset(1).unwrap() as usize;
            let decode = |slice: &[u8]| {
                encoding_rs::GB18030
                    .decode_without_bom_handling(slice)
                    .0
                    .into_owned()
            };
            assert_eq!(
                decode(&bytes[..boundary]) + &decode(&bytes[boundary..]),
                decode(&bytes)
            );
            assert!(index.offset(12).is_none());
            assert!(index.offset(u64::MAX).is_none());
        }
    }

    #[test]
    fn visual_rows_roundtrip_all_bytes_and_mark_unicode_or_hex_hits() {
        let bytes = "a\t中文\r\nb\nlonger than a line".as_bytes().to_vec();
        for mode in [Format::Utf8, Format::Hex] {
            let page = BytePage::new(mode, 500, bytes.clone(), true, 8).unwrap();
            let mut output = vec![];
            for i in 0..page.len() {
                let row = page.row(i, Some(&(502..508))).unwrap();
                assert_eq!(page.locate(row.range.start), Some(i));
                for hit in &row.highlights {
                    assert!(row.text.get(hit.clone()).is_some());
                }
                output.extend_from_slice(page.raw(i).unwrap());
            }
            assert_eq!(output, bytes);
            assert!(page.locate(page.range().end).is_none());
            let first = page.row(0, Some(&(502..505))).unwrap();
            assert_eq!(
                &first.text[first.highlights[0].clone()],
                if mode == Format::Hex {
                    "E4 B8 AD"
                } else {
                    "中"
                }
            );
        }
    }

    #[test]
    fn resizing_preserves_all_offsets_and_never_splits_a_scalar_or_line_ending() {
        let input = "中文🦀\txy\r\n".repeat(760).into_bytes();
        for mode in [Format::Utf8, Format::Hex] {
            let mut page = BytePage::new(mode, 410, input.clone(), false, 12).unwrap();
            for width in [4, 8, 72, 100, 14, 200, 5] {
                page.reflow(width);
                let mut merged = Vec::new();
                for i in 0..page.len() {
                    let offset = page.row_start(i).unwrap();
                    assert_eq!(page.locate(offset), Some(i));
                    let bytes = page.raw(i).unwrap();
                    if mode == Format::Utf8 {
                        assert!(std::str::from_utf8(bytes).is_ok());
                        assert!(!bytes.ends_with(b"\r"));
                    }
                    merged.extend_from_slice(bytes);
                }
                assert_eq!(merged, input);
                assert_eq!(page.row_start(page.len()), None);
            }
        }
    }

    #[test]
    fn needle_checks_and_page_ceiling() {
        assert_eq!(Format::Hex.needle("0xFE dd00").unwrap(), [0xfe, 0xdd, 0]);
        for invalid in ["", "0x", "0", "GG", "abc"] {
            assert!(Format::Hex.needle(invalid).is_err());
        }
        assert_eq!(nominal(12, u64::MAX), 12..12);
        assert!(BytePage::new(Format::Hex, u64::MAX, vec![1], true, 16).is_none());
    }
}
