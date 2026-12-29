//! Lexical XML highlighting. No entity expansion, filesystem lookup, network
//! fetch, schema processing or evaluation of embedded markup.
use super::{Mode, Range, SyntaxKind};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Part {
    Name,
    Tag,
    Comment,
    Cdata,
    Quote(u8),
}

fn delimited(text: &str, offset: usize, end: &str, mode: &mut Mode, next: Mode) -> usize {
    if let Some(i) = text[offset..].find(end) {
        *mode = next;
        offset + i + end.len()
    } else {
        text.len()
    }
}

pub(super) fn scan(
    text: &str,
    mut pos: usize,
    mode: &mut Mode,
    color: bool,
    mut emit: impl FnMut(Range<usize>, SyntaxKind, Mode) -> bool,
) {
    use SyntaxKind::*;
    while pos < text.len() {
        let start = pos;
        let rest = &text[start..];
        let byte = rest.as_bytes()[0];
        let kind = match *mode {
            Mode::Xml(Part::Comment) => {
                pos = delimited(text, start, "-->", mode, Mode::Normal);
                Comment
            }
            Mode::Xml(Part::Cdata) => {
                pos = delimited(text, start, "]]>", mode, Mode::Normal);
                Code
            }
            Mode::Xml(Part::Quote(q)) => {
                pos = delimited(
                    text,
                    start,
                    if q == b'"' { "\"" } else { "'" },
                    mode,
                    Mode::Xml(Part::Tag),
                );
                String
            }
            Mode::Xml(part @ (Part::Name | Part::Tag)) => {
                if rest.starts_with("/>") || rest.starts_with("?>") || byte == b'>' {
                    pos += if byte == b'>' { 1 } else { 2 };
                    *mode = Mode::Normal;
                    Operator
                } else if byte.is_ascii_whitespace() {
                    pos += rest.bytes().take_while(u8::is_ascii_whitespace).count();
                    PlainText
                } else if byte == b'=' {
                    pos += 1;
                    Operator
                } else if matches!(byte, b'\'' | b'"') {
                    *mode = Mode::Xml(Part::Quote(byte));
                    pos = delimited(
                        text,
                        start + 1,
                        if byte == b'"' { "\"" } else { "'" },
                        mode,
                        Mode::Xml(Part::Tag),
                    );
                    String
                } else {
                    // Only ASCII punctuation ends a name. A long attribute
                    // list can resume from a checkpoint inside the same tag.
                    pos += rest
                        .bytes()
                        .take_while(|b| !b.is_ascii_whitespace() && !b"<>/?=\"'".contains(b))
                        .count()
                        .max(1);
                    *mode = Mode::Xml(Part::Tag);
                    if part == Part::Name { Type } else { Property }
                }
            }
            _ if rest.starts_with("<!--") => {
                *mode = Mode::Xml(Part::Comment);
                pos = delimited(text, start + 4, "-->", mode, Mode::Normal);
                Comment
            }
            _ if rest.starts_with("<![CDATA[") => {
                *mode = Mode::Xml(Part::Cdata);
                pos = delimited(text, start + 9, "]]>", mode, Mode::Normal);
                Code
            }
            _ if byte == b'<' => {
                let next = rest.as_bytes().get(1);
                pos += if matches!(next, Some(b'/' | b'?' | b'!')) {
                    2
                } else {
                    1
                };
                *mode = Mode::Xml(Part::Name);
                if matches!(next, Some(b'?' | b'!')) {
                    Directive
                } else {
                    Operator
                }
            }
            _ if byte == b'&' => {
                pos += 1;
                pos += rest[1..]
                    .bytes()
                    .take(32)
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'#')
                    .count();
                if pos > start + 1 && text.as_bytes().get(pos) == Some(&b';') {
                    pos += 1;
                    Escape
                } else {
                    PlainText
                }
            }
            _ => {
                pos += rest.find(['<', '&']).unwrap_or(rest.len());
                PlainText
            }
        };
        debug_assert!(pos > start && text.is_char_boundary(pos));
        if color && !emit(start..pos, kind, *mode) {
            return;
        }
    }
}
