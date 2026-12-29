//! Share the line grammar across conflict navigation and every resolution
//! path. A tool can write conventional markers even when attributes changed.
use super::{Path, Result, invalid};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rules {
    pub width: usize,
    markdown: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Mark {
    pub kind: u8,
    pub width: usize,
}

pub(super) const BOM: &[u8] = b"\xef\xbb\xbf";

fn body(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let mut line = line.strip_suffix(b"\r").unwrap_or(line);
    while let Some(body) = line.strip_prefix(BOM) {
        line = body;
    }
    line
}

fn recognize(line: &[u8]) -> Option<Mark> {
    let kind = *line.first()?;
    if !matches!(kind, b'<' | b'>' | b'|' | b'=') {
        return None;
    }
    let width = line.iter().take_while(|&&b| b == kind).count();
    let rest = &line[width..];
    if rest.first().is_some_and(|b| !b.is_ascii_whitespace())
        || (kind == b'=' && !rest.trim_ascii().is_empty())
    {
        return None;
    }
    Some(Mark { kind, width })
}

impl Rules {
    pub fn new(path: &Path, width: usize) -> Self {
        let markdown = path
            .extension()
            .and_then(|v| v.to_str())
            .is_some_and(|ext| {
                ["md", "markdown", "mdown", "mkd", "mdx"]
                    .iter()
                    .any(|name| ext.eq_ignore_ascii_case(name))
            });
        Self { width, markdown }
    }

    /// Another tool can also use shorter custom markers. Require a complete
    /// group for unknown short widths, so ordinary quotes and operators do
    /// not make the file unresolvable.
    fn short_groups(self, data: &[u8]) -> u8 {
        let (mut started, mut divided, mut closed) = (0u8, 0u8, 0u8);
        for line in data.split_inclusive(|&b| b == b'\n') {
            let raw = body(line);
            if !matches!(raw.first(), Some(b'<' | b'=' | b'>')) {
                continue;
            }
            let Some(mark) = recognize(raw) else { continue };
            if !(3..7).contains(&mark.width) || mark.width == self.width {
                continue;
            }
            let bit = 1 << mark.width;
            match mark.kind {
                b'<' => started |= bit,
                b'=' => divided |= started & bit,
                b'>' => closed |= divided & bit,
                _ => (),
            }
        }
        closed
    }

    pub fn lines(self, data: &[u8]) -> impl Iterator<Item = (&[u8], Option<Mark>)> {
        let other = self.short_groups(data);
        let mut lines = data.split_inclusive(|&b| b == b'\n').peekable();
        let mut heading = false;
        let mut in_region = false;
        std::iter::from_fn(move || {
            let wire = lines.next()?;
            let line = body(wire);
            let mark = recognize(line).filter(|m| {
                m.width >= self.width.min(7) || (m.width < 7 && other & (1 << m.width) != 0)
            });
            // Only a standalone Setext underline in Markdown may follow a
            // title. Any remaining opening/base/closing line still rejects
            // the file, even when it has a different width or a UTF-8 BOM.
            let underline = self.markdown
                && !in_region
                && heading
                && mark.is_some_and(|m| m.kind == b'=')
                && lines
                    .peek()
                    .is_none_or(|next| body(next).trim_ascii().is_empty());
            if let Some(marker) = mark {
                match marker.kind {
                    b'<' => in_region = true,
                    b'>' => in_region = false,
                    _ => (),
                }
            }
            heading = mark.is_none() && !line.trim_ascii().is_empty();
            Some((wire, if underline { None } else { mark }))
        })
    }

    pub fn check(self, data: &[u8]) -> Result<()> {
        if let Some((index, (_, Some(mark)))) =
            self.lines(data).enumerate().find(|(_, (_, m))| m.is_some())
        {
            return Err(invalid(format!(
                "第 {} 行仍有 {} 字符的冲突标记，请处理后重新检查",
                index + 1,
                mark.width
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
impl From<usize> for Rules {
    fn from(width: usize) -> Self {
        Self {
            width,
            markdown: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_and_partial_markers_do_not_depend_on_the_active_attribute() {
        for width in [4, 7, 9, 128] {
            let rules = Rules::new(Path::new("src/main.c"), width);
            for bytes in [
                b"<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> topic".as_slice(),
                b"\xef\xbb\xbf<<<<<<<<< HEAD\r\n",
                b"\xef\xbb\xbf\xef\xbb\xbf<<<<<<< HEAD\n",
                b"||||||||| base",
                b"=======\r\n",
                b">>>>>>>>> incoming",
                b"<<<< HEAD\nmine\n====\ntheirs\n>>>> topic\n",
            ] {
                assert!(rules.check(bytes).is_err(), "{width} {bytes:?}");
            }
            for bytes in [
                b"if a << b\n".as_slice(),
                b"======= banner =======\n",
                b"=======literal\n",
                b"// <<<<<<< comment\n",
                b"> quote\n",
            ] {
                assert!(rules.check(bytes).is_ok());
            }
        }
    }
    #[test]
    fn markdown_underlines_are_not_unresolved_regions() {
        let rules = Rules::new(Path::new("README.MD"), 9);
        for s in [
            "Title\n=======\n\nBody",
            "中文标题\r\n=========\r\n",
            "Title\n================",
            "Heading\n---\n",
        ] {
            assert!(rules.check(s.as_bytes()).is_ok(), "{s:?}");
        }
        for s in [
            "=======",
            "Title\n=======\n\ntail\n>>>>>>> branch",
            "<<<<<<< HEAD\nours\n=======\n\n>>>>>>> end",
        ] {
            assert!(rules.check(s.as_bytes()).is_err(), "{s:?}");
        }
    }
}
