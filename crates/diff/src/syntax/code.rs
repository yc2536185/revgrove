use super::{Language, Mode, SyntaxKind, words};
use std::ops::Range;

fn word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii()
}

fn word_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && word_byte(bytes[i]) {
        i += 1;
    }
    i
}

fn block_end(bytes: &[u8], mut pos: usize, mode: &mut Mode, lang: Language) -> usize {
    let Mode::Block { mut depth, doc } = *mode else {
        return pos;
    };
    let (open, close) = if lang == Language::StructuredText {
        (b"(*", b"*)")
    } else {
        (b"/*", b"*/")
    };
    let nested = matches!(lang, Language::Rust | Language::StructuredText);
    while pos + 1 < bytes.len() {
        let pair = &bytes[pos..pos + 2];
        if pair == close {
            pos += 2;
            depth -= 1;
            if depth == 0 {
                *mode = Mode::Normal;
                return pos;
            }
        } else if nested && pair == open {
            depth = depth.saturating_add(1);
            pos += 2;
        } else {
            pos += 1;
        }
    }
    *mode = Mode::Block { depth, doc };
    bytes.len()
}

fn string_end(bytes: &[u8], mut pos: usize, mode: &mut Mode, lang: Language) -> usize {
    if let Mode::RawRust(hashes) = *mode {
        let n = usize::from(hashes);
        while pos < bytes.len() {
            if bytes[pos] == b'"'
                && bytes
                    .get(pos + 1..pos + 1 + n)
                    .is_some_and(|s| s.iter().all(|&b| b == b'#'))
            {
                *mode = Mode::Normal;
                return pos + 1 + n;
            }
            pos += 1;
        }
        return bytes.len();
    }
    let Mode::Quote { delimiter, triple } = *mode else {
        return pos;
    };
    let doubled = matches!(
        lang,
        Language::StructuredText | Language::Vhdl | Language::PowerShell
    );
    while pos < bytes.len() {
        let b = bytes[pos];
        pos += 1;
        if (!doubled && b == b'\\')
            || (lang == Language::PowerShell && delimiter == b'"' && b == b'\x60')
            || (lang == Language::StructuredText && b == b'$')
        {
            if pos == bytes.len() {
                return pos;
            }
            pos += 1;
        } else if b == delimiter {
            if triple {
                if bytes.get(pos..pos + 2) != Some(&[b, b]) {
                    continue;
                }
                pos += 2;
            } else if doubled && bytes.get(pos) == Some(&b) {
                pos += 1;
                continue;
            }
            *mode = Mode::Normal;
            return pos;
        }
    }
    if !triple && delimiter != b'`' {
        *mode = Mode::Normal;
    }
    pos
}

fn number_end(bytes: &[u8], start: usize, lang: Language) -> usize {
    let mut pos = start;
    let hdl = matches!(lang, Language::Verilog | Language::SystemVerilog);
    let based = matches!(lang, Language::StructuredText | Language::Vhdl);
    let hex = bytes[start..].starts_with(b"0x") || bytes[start..].starts_with(b"0X");
    let mut hdl_literal = false;
    while pos < bytes.len() {
        let b = bytes[pos];
        hdl_literal |= hdl && b == b'\'';
        let next = bytes.get(pos + 1);
        let digit = b.is_ascii_alphanumeric()
            || b == b'_'
            || (based && b == b'#')
            || (hdl_literal && b == b'?')
            || (b == b'.' && next.is_some_and(u8::is_ascii_digit))
            || (b == b'\''
                && (hdl || lang == Language::Cpp)
                && next.is_some_and(u8::is_ascii_alphanumeric))
            || (matches!(b, b'+' | b'-')
                && pos != start
                && next.is_some_and(u8::is_ascii_digit)
                && (if hex {
                    matches!(bytes[pos - 1], b'p' | b'P')
                } else {
                    matches!(bytes[pos - 1], b'e' | b'E')
                }));
        if !digit {
            break;
        }
        pos += 1;
    }
    pos
}

fn quote_start(rest: &str, lang: Language) -> Option<(Mode, usize)> {
    use Language::*;
    let bytes = rest.as_bytes();
    if lang == Rust
        && let Some(raw) = rest.strip_prefix("br").or_else(|| rest.strip_prefix('r'))
    {
        let n = raw.bytes().take_while(|&b| b == b'#').count();
        if n <= 255 && raw.as_bytes().get(n) == Some(&b'"') {
            return Some((Mode::RawRust(n as u8), rest.len() - raw.len() + n + 1));
        }
    }
    let delimiter = bytes[0];
    match delimiter {
        b'"' => {}
        b'\'' => match lang {
            Verilog | SystemVerilog => return None,
            Rust | Vhdl if bytes.get(1) != Some(&b'\\') => {
                // A Rust lifetime ('a) or VHDL attribute (clk'event) has no
                // closing apostrophe immediately after the first scalar.
                let width = rest[1..].chars().next()?.len_utf8();
                if bytes.get(1 + width) != Some(&b'\'') {
                    return None;
                }
            }
            _ => {}
        },
        b'`' if matches!(lang, JavaScript | TypeScript | Shell) => {}
        _ => return None,
    }
    let triple =
        matches!(lang, Python | Toml | Java | CSharp) && bytes.get(..3) == Some(&[delimiter; 3]);
    Some((
        Mode::Quote { delimiter, triple },
        if triple { 3 } else { 1 },
    ))
}

pub(super) fn scan(
    lang: Language,
    text: &str,
    mut pos: usize,
    mode: &mut Mode,
    color: bool,
    mut emit: impl FnMut(Range<usize>, SyntaxKind) -> bool,
) {
    use Language::*;
    use SyntaxKind::*;
    let bytes = text.as_bytes();
    let hash_comment = matches!(lang, Python | Yaml | Toml | Shell | PowerShell);
    let c_like = !hash_comment && lang != Vhdl;
    let hdl = matches!(lang, Verilog | SystemVerilog);
    // A malformed long row can contain thousands of opening braces with
    // no terminator. Never rescan the remaining suffix for each opener.
    let last_brace = if matches!(lang, PowerShell | StructuredText) {
        text.rfind('}').unwrap_or(0)
    } else {
        0
    };
    let mut previous = "";
    while pos < bytes.len() {
        let start = pos;
        let rest = &text[pos..];
        let b = bytes[pos];
        let kind = if *mode == Mode::PsComment
            || (*mode == Mode::Normal && lang == PowerShell && rest.starts_with("<#"))
        {
            if let Some(end) = rest.find("#>") {
                pos += end + 2;
                *mode = Mode::Normal;
            } else {
                pos = bytes.len();
                *mode = Mode::PsComment;
            }
            Comment
        } else if *mode == Mode::Attribute
            || (*mode == Mode::Normal && hdl && rest.starts_with("(*") && !rest.starts_with("(*)"))
        {
            if let Some(end) = rest.find("*)") {
                pos += end + 2;
                *mode = Mode::Normal;
            } else {
                pos = bytes.len();
                *mode = Mode::Attribute;
            }
            Directive
        } else if let Mode::Here(delimiter) = *mode {
            if start == 0 && b == delimiter && bytes.get(1) == Some(&b'@') {
                pos += 2;
                *mode = Mode::Normal;
            } else {
                pos = bytes.len();
            }
            String
        } else if let Mode::Block { doc, .. } = *mode {
            pos = block_end(bytes, pos, mode, lang);
            if doc { Documentation } else { Comment }
        } else if *mode != Mode::Normal {
            pos = string_end(bytes, pos, mode, lang);
            String
        } else if b.is_ascii_whitespace() {
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if color && !emit(start..pos, PlainText) {
                return;
            }
            continue;
        } else if (hash_comment && b == b'#')
            || (lang == Vhdl && rest.starts_with("--"))
            || (c_like && rest.starts_with("//"))
        {
            pos = bytes.len();
            if rest.starts_with("///") || rest.starts_with("//!") || rest.starts_with("#!") {
                Documentation
            } else {
                Comment
            }
        } else if (lang == StructuredText && rest.starts_with("(*"))
            || (c_like && lang != StructuredText && rest.starts_with("/*"))
        {
            let doc = rest.starts_with("/**") || rest.starts_with("/*!");
            *mode = Mode::Block { depth: 1, doc };
            pos = block_end(bytes, pos + 2, mode, lang);
            if doc { Documentation } else { Comment }
        } else if lang == PowerShell
            && b == b'@'
            && matches!(bytes.get(pos + 1), Some(b'\'' | b'"'))
            && rest[2..].trim().is_empty()
        {
            *mode = Mode::Here(bytes[pos + 1]);
            pos = bytes.len();
            String
        } else if lang == PowerShell && b == b'$' {
            pos = word_end(bytes, start + 1);
            if bytes.get(start + 1) == Some(&b'{')
                && start < last_brace
                && let Some(end) = rest.find('}')
            {
                pos = start + end + 1;
            } else if bytes.get(pos) == Some(&b':') {
                pos = word_end(bytes, pos + 1);
            }
            if ["$true", "$false", "$null"]
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&text[start..pos]))
            {
                Constant
            } else {
                Property
            }
        } else if lang == PowerShell
            && b == b'-'
            && bytes.get(pos + 1).is_some_and(u8::is_ascii_alphabetic)
        {
            pos = word_end(bytes, pos + 1);
            if matches!(
                text[start..pos].to_ascii_lowercase().as_str(),
                "-eq"
                    | "-ne"
                    | "-lt"
                    | "-gt"
                    | "-le"
                    | "-ge"
                    | "-and"
                    | "-or"
                    | "-not"
                    | "-in"
                    | "-notin"
                    | "-match"
                    | "-like"
                    | "-replace"
                    | "-split"
                    | "-join"
                    | "-contains"
                    | "-is"
                    | "-as"
            ) {
                Operator
            } else {
                Property
            }
        } else if let Some((opening, len)) = quote_start(rest, lang) {
            *mode = opening;
            pos = string_end(bytes, pos + len, mode, lang);
            if matches!(lang, Json | JavaScript | TypeScript | Yaml)
                && text[pos..].trim_start().starts_with(':')
            {
                Property
            } else {
                String
            }
        } else if b.is_ascii_digit()
            || (hdl && b == b'\'' && bytes.get(pos + 1).is_some_and(u8::is_ascii_alphanumeric))
        {
            pos = number_end(bytes, pos, lang);
            Number
        } else if (b == b'#' && matches!(lang, C | Cpp | CSharp))
            || (b == b'`' && hdl)
            || (b == b'@' && matches!(lang, Python | Java | TypeScript | JavaScript))
        {
            pos += 1;
            if b == b'#' {
                while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
                    pos += 1;
                }
            }
            pos = word_end(bytes, pos);
            Directive
        } else if b == b'<'
            && previous.ends_with("include")
            && let Some(end) = rest.find('>')
        {
            pos += end + 1;
            String
        } else if lang == StructuredText
            && b == b'{'
            && start < last_brace
            && let Some(end) = rest.find('}')
        {
            pos += end + 1;
            Directive
        } else if lang == StructuredText && b == b'%' {
            pos += 1;
            while bytes
                .get(pos)
                .is_some_and(|&c| word_byte(c) || matches!(c, b'.' | b'*'))
            {
                pos += 1;
            }
            Constant
        } else if word_byte(b)
            || (b == b'$'
                && matches!(
                    lang,
                    Shell | Verilog | SystemVerilog | JavaScript | TypeScript
                ))
        {
            pos = word_end(bytes, pos + 1);
            if lang == PowerShell
                && bytes.get(pos) == Some(&b'-')
                && bytes.get(pos + 1).is_some_and(u8::is_ascii_alphabetic)
            {
                pos = word_end(bytes, pos + 1);
            }
            if !color {
                continue;
            }
            let word = &text[start..pos];
            let after = text[pos..].trim_start();
            if lang == StructuredText && after.starts_with('#') && after.len() == text.len() - pos {
                pos += 1;
                let first = pos;
                let date = matches!(
                    word.to_ascii_uppercase().as_str(),
                    "D" | "DATE" | "DT" | "DATE_AND_TIME" | "LDATE" | "LDT" | "LDATE_AND_TIME"
                );
                while bytes.get(pos).is_some_and(|&c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, b'.' | b'_' | b':' | b'#')
                        || (c == b'-' && (pos == first || date))
                }) {
                    pos += 1;
                }
                Number
            } else if lang == Rust && after.starts_with('!') && !after.starts_with("!=") {
                Directive
            } else {
                words::classify(lang, word, previous, after)
            }
        } else {
            pos += 1;
            while pos < bytes.len()
                && b"+-*/=!<>&|^~:".contains(&bytes[pos])
                && b"+-*/=!<>&|^~:".contains(&b)
                && !matches!(bytes[pos], b'/' | b'*')
                && !(lang == Vhdl && bytes[pos] == b'-')
            {
                pos += 1;
            }
            if b"+-*/%=!<>&|^~?:#".contains(&b) {
                Operator
            } else {
                PlainText
            }
        };
        debug_assert!(pos > start && text.is_char_boundary(pos));
        if color {
            if !emit(start..pos, kind) {
                return;
            }
            previous = &text[start..pos];
        }
    }
}
