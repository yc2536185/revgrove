//! Full-file editing uses a *completed* block result. Preserve one optional
//! UTF-8 signature and the original newline convention outside the text field.
use super::{
    Arc, BlockChoice, ConflictBlocks, MAX_EDIT_BYTES, Result, Rules, ending, ensure_text, invalid,
};

const BOM: &str = "\u{feff}";

#[derive(Clone)]
pub struct EditableResult {
    text: Arc<str>,
    signature: bool,
    eol: &'static str,
    rules: Rules,
}

impl EditableResult {
    pub(super) fn capture(
        bytes: &[u8],
        rules: impl Into<Rules>,
        default_eol: Option<&'static str>,
    ) -> Result<Self> {
        if bytes.len() > MAX_EDIT_BYTES {
            return Err(invalid(
                "整份结果超过 64 KiB，请保留逐块结果或使用外部编辑器",
            ));
        }
        ensure_text(bytes)?;
        let raw =
            std::str::from_utf8(bytes).map_err(|_| invalid("整份结果不能无损解码为 UTF-8"))?;
        let eol = if bytes.contains(&b'\n') {
            ending(bytes)
        } else {
            default_eol
        };
        let eol = eol.ok_or_else(|| {
            invalid("结果混用 LF 和 CRLF，无法安全地整份编辑。可以保留逐块结果。")
        })?;
        let text = raw.strip_prefix(BOM).unwrap_or(raw).replace("\r\n", "\n");
        let source = Self {
            text: text.into(),
            signature: raw.starts_with(BOM),
            eol,
            rules: rules.into(),
        };
        if source.encode(source.text())? != bytes {
            return Err(invalid("不能无损往返原始内容，已停用整份编辑"));
        }
        Ok(source)
    }

    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn has_bom(&self) -> bool {
        self.signature
    }
    pub fn line_ending(&self) -> &'static str {
        self.eol
    }

    /// GPUI edits logical LF text. A final LF is present only if the user
    /// left one in the field. The editor never inserts or removes a BOM.
    pub fn encode(&self, text: &str) -> Result<Vec<u8>> {
        if text.len() > MAX_EDIT_BYTES {
            return Err(invalid("整份编辑结果最多 64 KiB"));
        }
        if text.contains(['\r', '\0', '\u{feff}']) {
            return Err(invalid("编辑内容含回车、NUL 或额外的 BOM，无法安全保存"));
        }
        let mut bytes = Vec::with_capacity(text.len());
        if self.signature {
            bytes.extend_from_slice(BOM.as_bytes());
        }
        for part in text.split_inclusive('\n') {
            let line = part.strip_suffix('\n').unwrap_or(part);
            bytes.extend_from_slice(line.as_bytes());
            if part.ends_with('\n') {
                bytes.extend_from_slice(self.eol.as_bytes());
            }
            if bytes.len() > MAX_EDIT_BYTES {
                return Err(invalid("还原 BOM 与行尾后的结果超过 64 KiB"));
            }
        }
        self.rules.check(&bytes)?;
        Ok(bytes)
    }
}

impl ConflictBlocks {
    /// Derive formatting only from verified bytes, never supplied metadata.
    pub fn editable_result(&self, choices: &[BlockChoice]) -> Result<EditableResult> {
        let bytes = self.resolved_bytes(choices)?;
        let fallback = if bytes.contains(&b'\n') {
            None
        } else {
            self.view.current_bytes().and_then(ending)
        };
        EditableResult::capture(&bytes, self.rules, fallback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_bom_crlf_and_explicit_final_newline_round_trip_without_loss() {
        for (wire, eol, bom) in [
            ("\u{feff}首行\r\n次行", "\r\n", true),
            ("首行\n次行\n", "\n", false),
            ("单行", "\r\n", false),
            ("", "\r\n", false),
        ] {
            let source = EditableResult::capture(wire.as_bytes(), 7, Some("\r\n")).unwrap();
            assert_eq!(source.has_bom(), bom);
            assert_eq!(source.line_ending(), eol);
            assert!(!source.text().contains(['\r', '\u{feff}']));
            assert_eq!(source.encode(source.text()).unwrap(), wire.as_bytes());
            let prefix = if bom { BOM } else { "" };
            for suffix in ["", "\n"] {
                let tail = if suffix.is_empty() { "" } else { eol };
                assert_eq!(
                    source.encode(&format!("甲\n乙{suffix}")).unwrap(),
                    format!("{prefix}甲{eol}乙{tail}").as_bytes()
                );
            }
        }
    }

    #[test]
    fn no_lossy_sources_no_marker_injection_and_no_overflow_after_encoding() {
        for raw in [
            b"x\r\ny\n".as_slice(),
            b"x\ry",
            b"a\0b",
            b"\xff\xfe",
            b"\xd6\xd0\xce\xc4",
            b"\xEF\xBB\xBF<<<<<<< side\n",
            b"x\xEF\xBB\xBFy\n",
            b"\xEF\xBB\xBF\xEF\xBB\xBFa",
        ] {
            assert!(EditableResult::capture(raw, 7, Some("\n")).is_err());
        }
        let source = EditableResult::capture(b"ok\r\n", 9, None).unwrap();
        for value in [
            "one\n<<<<<<<<< ours",
            "one\n=========\ntwo",
            "||||||||| original\n",
            ">>>>>>>>> theirs\n",
            "=======\n",
            "x\r\ny",
            "\0",
            "\u{feff}x",
        ] {
            assert!(source.encode(value).is_err());
        }
        assert_eq!(
            source.encode(&"A".repeat(MAX_EDIT_BYTES)).unwrap().len(),
            MAX_EDIT_BYTES
        );
        assert!(source.encode(&"\n".repeat(MAX_EDIT_BYTES / 2 + 1)).is_err());
        assert!(EditableResult::capture(&vec![b'a'; MAX_EDIT_BYTES + 1], 7, Some("\n")).is_err());
    }
}
