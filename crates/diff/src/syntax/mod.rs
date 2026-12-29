//! A lightweight, side-aware lexical highlighter for patch fragments.
//! Only continuation state and sparse long-line checkpoints are retained.
//! Missing context between hunks is unknown, so each hunk starts fresh.

mod code;
mod words;
mod xml;

use crate::{DiffDocument, DiffEncoding, LineKind, Side};
use std::{ops::Range, path::Path};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Language {
    #[default]
    Plain,
    C,
    Cpp,
    CSharp,
    Java,
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Verilog,
    SystemVerilog,
    Vhdl,
    StructuredText,
    Json,
    Markdown,
    Shell,
    PowerShell,
    Xml,
    Toml,
    Yaml,
}

impl Language {
    pub fn for_path(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default();
        Self::from_name(ext)
    }

    fn from_name(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "c" | "inl" => Self::C,
            "c++" | "cpp" | "cxx" | "cc" | "h" | "hh" | "hpp" | "hxx" | "ino" => Self::Cpp,
            "cs" | "csharp" | "c#" => Self::CSharp,
            "java" | "kt" | "kts" => Self::Java,
            "rs" | "rust" => Self::Rust,
            "py" | "pyi" | "pyw" | "python" => Self::Python,
            "js" | "jsx" | "mjs" | "cjs" | "javascript" => Self::JavaScript,
            "ts" | "tsx" | "mts" | "cts" | "typescript" => Self::TypeScript,
            "v" | "vh" | "verilog" => Self::Verilog,
            "sv" | "svh" | "systemverilog" => Self::SystemVerilog,
            "vhd" | "vhdl" => Self::Vhdl,
            "st" | "iecst" | "iec61131" | "scl" | "structuredtext" => Self::StructuredText,
            "json" | "jsonc" | "json5" => Self::Json,
            "md" | "mdx" | "markdown" => Self::Markdown,
            "bash" | "sh" | "zsh" | "command" => Self::Shell,
            "ps1" | "psm1" | "psd1" | "powershell" => Self::PowerShell,
            "xml" | "xaml" | "axaml" | "resx" | "plist" | "manifest" | "slnx" | "csproj"
            | "vcxproj" | "props" | "targets" | "ewp" | "eww" | "uvprojx" | "xsd" | "xsl"
            | "xslt" => Self::Xml,
            "toml" => Self::Toml,
            "yaml" | "yml" => Self::Yaml,
            _ => Self::Plain,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxKind {
    PlainText,
    Keyword,
    Type,
    Function,
    String,
    Escape,
    Number,
    Constant,
    Property,
    Comment,
    Documentation,
    Directive,
    Operator,
    Heading,
    Link,
    Code,
    Emphasis,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SyntaxToken {
    pub range: Range<usize>,
    pub kind: SyntaxKind,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Mode {
    #[default]
    Normal,
    Block {
        depth: u32,
        doc: bool,
    },
    Quote {
        delimiter: u8,
        triple: bool,
    },
    RawRust(u8),
    Xml(xml::Part),
    PsComment,
    Here(u8),
    Attribute,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct State {
    mode: Mode,
    fence: Option<(u8, usize, Language)>,
}

#[derive(Debug)]
struct Resume {
    index: usize,
    side: usize,
    token: SyntaxToken,
    after: Mode,
}

const STRIDE: usize = 2048;

#[derive(Debug, Default)]
pub struct SyntaxIndex {
    language: Language,
    transitions: Vec<(usize, [State; 2])>,
    long: Vec<Resume>,
}

fn content(kind: LineKind) -> bool {
    matches!(
        kind,
        LineKind::Context | LineKind::Deletion | LineKind::Addition
    )
}

impl SyntaxIndex {
    /// Compute lexical start states on a worker. No per-token UI objects are
    /// made here. Old and new streams may diverge on a modified delimiter.
    pub fn build(
        doc: &DiffDocument,
        encoding: DiffEncoding,
        language: Language,
        cancelled: impl Fn() -> bool,
    ) -> Option<Self> {
        let mut syntax = Self {
            language,
            ..Default::default()
        };
        if language == Language::Plain {
            return Some(syntax);
        }
        let mut states = [State::default(); 2];
        let mut previous = states;
        for index in 0..doc.len() {
            if cancelled() {
                return None;
            }
            let kind = doc.kind(index)?;
            if !content(kind) {
                if kind != LineKind::NoNewline {
                    states = [State::default(); 2];
                }
                continue;
            }
            if previous != states {
                syntax.transitions.push((index, states));
                previous = states;
            }
            let line = doc.line_encoded(index, encoding)?;
            let text = line.text.as_ref();
            for side in 0..=1 {
                if (side == 0 && kind == LineKind::Addition)
                    || (side == 1 && kind == LineKind::Deletion)
                {
                    continue;
                }
                if side == 1
                    && kind == LineKind::Context
                    && previous[0] == previous[1]
                    && text.len() < STRIDE
                {
                    states[1] = states[0];
                    continue;
                }
                let mut threshold = STRIDE;
                let mut aborted = false;
                // Plain short rows only need delimiter handling, not keyword
                // classification. Emit sparse anchors when a row is long.
                scan(
                    language,
                    text,
                    0,
                    &mut states[side],
                    text.len() >= STRIDE,
                    |range, token, after| {
                        if range.end >= threshold {
                            if cancelled() {
                                aborted = true;
                                return false;
                            }
                            threshold = range.end + STRIDE;
                            syntax.long.push(Resume {
                                index,
                                side,
                                token: SyntaxToken { range, kind: token },
                                after,
                            });
                        }
                        true
                    },
                );
                if aborted {
                    return None;
                }
            }
        }
        Some(syntax)
    }

    /// Clip the token stream to a displayed byte range of the decoded source.
    /// Soft wraps, horizontal scrolling and GB18030 use the same coordinates.
    pub fn tokens(
        &self,
        index: usize,
        kind: LineKind,
        column: Side,
        text: &str,
        clip: Range<usize>,
    ) -> Vec<SyntaxToken> {
        if self.language == Language::Plain
            || !content(kind)
            || clip.is_empty()
            || text.get(clip.clone()).is_none()
        {
            return vec![];
        }
        let side = usize::from(kind != LineKind::Deletion && column != Side::Left);
        let pos = self.transitions.partition_point(|(i, _)| *i <= index);
        let mut state = if pos == 0 {
            State::default()
        } else {
            self.transitions[pos - 1].1[side]
        };
        let mut tokens = Vec::new();
        let mut start = 0;
        let mut append = |range: Range<usize>, kind| {
            if range.start >= clip.end {
                return false;
            }
            let range = range.start.max(clip.start)..range.end.min(clip.end);
            if !range.is_empty() && kind != SyntaxKind::PlainText {
                if kind == SyntaxKind::String
                    && !matches!(
                        self.language,
                        Language::Vhdl
                            | Language::StructuredText
                            | Language::Rust
                            | Language::Xml
                            | Language::PowerShell
                    )
                {
                    string_tokens(text, range, &mut tokens);
                } else {
                    tokens.push(SyntaxToken { range, kind });
                }
            }
            true
        };
        if text.len() >= STRIDE && self.language != Language::Markdown {
            let pos = self.long.partition_point(|cp| {
                (cp.index, cp.side, cp.token.range.start) <= (index, side, clip.start)
            });
            if let Some(cp) = pos.checked_sub(1).and_then(|i| self.long.get(i))
                && cp.index == index
                && cp.side == side
                && cp.token.range.end <= text.len()
                && text.is_char_boundary(cp.token.range.end)
            {
                append(cp.token.range.clone(), cp.token.kind);
                start = cp.token.range.end;
                state.mode = cp.after;
            }
        }
        if start < clip.end {
            // Do not scan all the way to a closing quote in multi-megabyte
            // generated code when only the beginning of the row is visible.
            let end = text.floor_char_boundary(clip.end.saturating_add(256).min(text.len()));
            scan(
                self.language,
                &text[..end],
                start,
                &mut state,
                true,
                |r, k, _| append(r, k),
            );
        }
        tokens
    }
}

fn string_tokens(text: &str, range: Range<usize>, tokens: &mut Vec<SyntaxToken>) {
    let mut pos = range.start;
    while let Some(i) = text[pos..range.end].find('\\') {
        let start = pos + i;
        let Some(c) = text[start + 1..range.end].chars().next() else {
            break;
        };
        if start > pos {
            tokens.push(SyntaxToken {
                range: pos..start,
                kind: SyntaxKind::String,
            });
        }
        pos = start + 1 + c.len_utf8();
        let digits = match c {
            'u' => 4,
            'U' => 8,
            'x' => 2,
            _ => 0,
        };
        pos += text[pos..range.end]
            .bytes()
            .take(digits)
            .take_while(u8::is_ascii_hexdigit)
            .count();
        tokens.push(SyntaxToken {
            range: start..pos,
            kind: SyntaxKind::Escape,
        });
    }
    if pos < range.end {
        tokens.push(SyntaxToken {
            range: pos..range.end,
            kind: SyntaxKind::String,
        });
    }
}

fn scan(
    language: Language,
    text: &str,
    start: usize,
    state: &mut State,
    color: bool,
    mut record: impl FnMut(Range<usize>, SyntaxKind, Mode) -> bool,
) {
    if language == Language::Xml {
        xml::scan(text, start, &mut state.mode, color, record);
        return;
    }
    let mut emit = |r, k| record(r, k, Mode::Normal);
    if language != Language::Markdown {
        code::scan(language, text, start, &mut state.mode, color, emit);
        return;
    }
    // Fence handling uses the original physical row, not a wrapped fragment.
    let trimmed = text.trim_start();
    let indent = text.len() - trimmed.len();
    if let Some(delimiter @ (b'`' | b'~')) = trimmed.bytes().next() {
        let n = trimmed.bytes().take_while(|&b| b == delimiter).count();
        let rest = trimmed[n..].trim();
        if n >= 3 && indent <= 3 {
            if state.fence.is_none() {
                let lang = Language::from_name(rest.split_ascii_whitespace().next().unwrap_or(""));
                state.fence = Some((delimiter, n, lang));
            } else if state
                .fence
                .is_some_and(|(d, len, _)| d == delimiter && n >= len)
                && rest.is_empty()
            {
                *state = State::default();
            } else {
                return;
            }
            emit(indent..text.len(), SyntaxKind::Directive);
            return;
        }
    }
    if let Some((_, _, lang)) = state.fence {
        if matches!(lang, Language::Plain | Language::Markdown) {
            emit(0..text.len(), SyntaxKind::Code);
        } else if lang == Language::Xml {
            xml::scan(text, 0, &mut state.mode, color, |r, k, _| emit(r, k));
        } else {
            code::scan(lang, text, 0, &mut state.mode, color, emit);
        }
    } else if color {
        markdown(text, indent, emit);
    }
}

fn markdown(text: &str, mut i: usize, mut emit: impl FnMut(Range<usize>, SyntaxKind) -> bool) {
    use SyntaxKind::*;
    let bytes = text.as_bytes();
    let hashes = bytes[i..].iter().take_while(|&&b| b == b'#').count();
    if (1..=6).contains(&hashes) && bytes.get(i + hashes) == Some(&b' ') {
        emit(i..text.len(), Heading);
        return;
    }
    if text[i..].starts_with("> ") && !emit(i..i + 1, Directive) {
        return;
    }
    let mut may_have_links = true;
    let mut may_have_targets = true;
    while i < text.len() {
        let start = i;
        let (delimiter, kind) = match bytes[i] {
            b'\\' => {
                i += 2;
                continue;
            }
            b'`' => ("`", Code),
            b'*' if bytes.get(i + 1) == Some(&b'*') => ("**", Emphasis),
            b'[' if may_have_links => ("]", Link),
            _ => {
                i += 1;
                continue;
            }
        };
        i += if kind == Link { 1 } else { delimiter.len() };
        if let Some(end) = text[i..].find(delimiter) {
            i += end + delimiter.len();
            if kind == Link && may_have_targets && bytes.get(i) == Some(&b'(') {
                if let Some(stop) = text[i..].find(')') {
                    i += stop + 1;
                } else {
                    may_have_targets = false;
                }
            }
            if !emit(start..i, kind) {
                break;
            }
        } else if kind == Link {
            may_have_links = false;
        }
    }
}

#[cfg(test)]
mod tests;
