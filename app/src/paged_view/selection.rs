//! The byte reader selects actual bytes from one side. Visual wrapping,
//! addresses and the ASCII column never become part of the transfer.
use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Mark {
    pub(super) side: usize,
    pub(super) bytes: Range<u64>,
    kind: Kind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Kind {
    Rows { anchor: Range<u64> },
    Search(String),
    Address,
}

impl Mark {
    fn rows(side: usize, row: Range<u64>, prior: Option<&Self>) -> Self {
        let anchor = match prior.filter(|p| p.side == side).map(|p| &p.kind) {
            Some(Kind::Rows { anchor }) => anchor.clone(),
            _ => row.clone(),
        };
        Self {
            side,
            bytes: row.start.min(anchor.start)..row.end.max(anchor.end),
            kind: Kind::Rows { anchor },
        }
    }

    fn from_hit(hit: &Hit) -> Self {
        Self {
            side: hit.side,
            bytes: hit.bytes.clone(),
            kind: if hit.query.is_empty() {
                Kind::Address
            } else {
                Kind::Search(hit.query.clone())
            },
        }
    }

    pub(super) fn address_only(&self) -> bool {
        self.kind == Kind::Address
    }

    pub(super) fn address(&self) -> String {
        format!("0x{:X}", self.bytes.start)
    }

    pub(super) fn label(&self) -> String {
        let side = if self.side == 0 { "旧版" } else { "新版" };
        format!(
            "{side} {}–0x{:X} · {} B",
            self.address(),
            self.bytes.end - 1,
            self.bytes.end - self.bytes.start
        )
    }

    fn verify(&self, page: &BytePage, raw: &[u8]) -> revgrove_git::Result<()> {
        let changed = || invalid("选择与原始文件不一致，请刷新后重新选择");
        let span = &self.bytes;
        let from = span.start.max(page.start);
        let to = span.end.min(page.range().end);
        if from >= to
            || span.end - span.start != raw.len() as u64
            || page.bytes_at(from..to)
                != raw.get((from - span.start) as usize..(to - span.start) as usize)
        {
            return Err(changed());
        }
        match &self.kind {
            Kind::Search(query) if page.format.needle(query).map_err(invalid)? != raw => {
                Err(changed())
            }
            Kind::Rows { .. } | Kind::Address if from != span.start || to != span.end => {
                Err(changed())
            }
            _ => Ok(()),
        }
    }

    pub(super) fn read(
        &self,
        sources: &Sources,
        sheet: &Sheet,
        offset: bool,
        cancel: &CancelToken,
    ) -> revgrove_git::Result<String> {
        let side = sources.side(self.side)?;
        let page = sheet
            .at(self.side)
            .ok_or_else(|| invalid("该侧没有字节页"))?;
        let format = sources.effective(side, sheet.format);
        if page.format != format
            || self.bytes.is_empty()
            || self.bytes.end - self.bytes.start > PAGE_BYTES + GUARD
        {
            return Err(invalid("页面或编码已改变，请重新选择"));
        }
        // PagedFile verifies working file identity, length and modification
        // time both before and after the read. Git sources pin their blob ID.
        let raw = side.file.read(self.bytes.clone(), cancel)?;
        self.verify(page, &raw)?;
        if offset || self.address_only() {
            return Ok(self.address());
        }
        if format == Format::Gb18030 {
            // GB trails can themselves look like ASCII or a valid lead. The
            // other endpoint of a whole-file hit can be one page away.
            for at in [self.bytes.start, self.bytes.end] {
                let adjacent;
                let containing = if at < page.start || at > page.range().end {
                    let number = if at < page.start {
                        sheet.page.saturating_sub(1)
                    } else {
                        sheet.page + 1
                    };
                    adjacent = side.page(number, format, cancel)?;
                    &adjacent
                } else {
                    page
                };
                if !containing.is_unit_boundary(at) {
                    return Err(invalid("命中截断了 GB18030 字符，请复制偏移或切换十六进制"));
                }
            }
        }
        format.copy_text(self.bytes.start, &raw).map_err(invalid)
    }
}

impl State {
    pub(super) fn mark(&self) -> Option<Mark> {
        let mark = self.selection.clone().or_else(|| {
            let hit = self.loaded.sheet.hit.as_ref()?;
            if !hit.query.is_empty()
                && (hit.whole != self.whole
                    || (self.panel == Panel::Search && hit.query != self.input_text.as_ref()))
            {
                return None;
            }
            Some(Mark::from_hit(hit))
        })?;
        let visible = self.loaded.sheet.at(mark.side)?.range();
        (!mark.bytes.is_empty()
            && self.side == mark.side
            && self.view.indices().contains(&mark.side)
            && mark.bytes.start < visible.end
            && mark.bytes.end > visible.start)
            .then_some(mark)
    }

    pub(super) fn pick_row(&mut self, side: usize, index: usize, extend: bool) -> bool {
        if self.pending.is_some() || !self.view.indices().contains(&side) {
            return false;
        }
        let Some(page) = self.loaded.sheet.at(side) else {
            return false;
        };
        let Some(start) = page.row_start(index) else {
            return false;
        };
        let end = page
            .row_start(index + 1)
            .unwrap_or_else(|| page.range().end);
        let mark = Mark::rows(side, start..end, self.selection.as_ref().filter(|_| extend));
        self.invalidate_hit();
        self.side = side;
        self.selection = Some(mark);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, BytePage, Format, Hit, Loaded, Mark, PAGE_BYTES, Panel, Sheet, Sources, State, View,
    };

    fn fixture() -> State {
        let page = BytePage::new(Format::Utf8, 0, b"old\r\nnew\nend".to_vec(), true, 8).unwrap();
        State::new(Loaded {
            source: Arc::new(Sources {
                sides: [None, None],
                max: 12,
                label: "",
                read_only: true,
                pointer: None,
            }),
            sheet: Arc::new(Sheet {
                page: 0,
                format: Format::Utf8,
                sides: [Some(page.clone()), Some(page)],
                hit: None,
            }),
        })
    }

    #[test]
    fn shift_uses_the_original_row_in_one_visible_side_only() {
        let mut state = fixture();
        state.view = View::Both;
        assert!(state.pick_row(0, 1, false));
        assert!(state.pick_row(0, 0, true));
        assert_eq!(state.mark().unwrap().bytes, 0..9);
        assert!(state.pick_row(0, 2, true));
        assert_eq!(state.mark().unwrap().bytes, 5..12);
        assert!(state.pick_row(1, 0, true));
        let mark = state.mark().unwrap();
        assert_eq!(mark.bytes, 0..5);
        let page = state.loaded.sheet.at(1).unwrap();
        assert!(mark.verify(page, b"old\r\n").is_ok());
        assert!(mark.verify(page, b"OLD\r\n").is_err());
        assert!(!state.pick_row(0, 100, false));
        state.view = View::Old;
        assert!(state.mark().is_none());
        assert!(!state.pick_row(1, 1, false));
    }

    #[test]
    fn a_cross_page_query_checks_the_complete_needle_and_the_visible_fragment() {
        let hit = Hit {
            side: 1,
            bytes: PAGE_BYTES - 2..PAGE_BYTES + 2,
            query: "aabb 0xccdd".into(),
            whole: true,
        };
        let mark = Mark::from_hit(&hit);
        let left = BytePage::new(Format::Hex, PAGE_BYTES - 2, vec![0xaa, 0xbb], false, 4).unwrap();
        let right = BytePage::new(Format::Hex, PAGE_BYTES, vec![0xcc, 0xdd], true, 4).unwrap();
        let stale = BytePage::new(Format::Hex, PAGE_BYTES, vec![0xcc, 0xee], true, 4).unwrap();
        let raw = [0xaa, 0xbb, 0xcc, 0xdd];
        assert_eq!(mark.address(), "0x7FFE");
        assert!(mark.verify(&left, &raw).is_ok());
        assert!(mark.verify(&right, &raw).is_ok());
        assert!(mark.verify(&right, &[0xff, 0xbb, 0xcc, 0xdd]).is_err());
        assert!(mark.verify(&stale, &raw).is_err());
        assert_eq!(
            Format::Hex.copy_text(mark.bytes.start, &raw).unwrap(),
            "AA BB CC DD"
        );
    }

    #[test]
    fn matching_uses_the_actual_page_encoding_and_rejects_a_stale_input() {
        let mut state = fixture();
        state.panel = Panel::Search;
        state.input_text = "new".into();
        Arc::make_mut(&mut state.loaded.sheet).hit = Some(Hit {
            side: 1,
            bytes: 5..8,
            query: "new".into(),
            whole: true,
        });
        // The fixture has two rendered pages but no open file handles.
        // Select the side explicitly just as the search request does.
        state.side = 0;
        assert!(state.mark().is_none());
        state.side = 1;
        assert!(state.mark().is_some());
        state.input_text = "no".into();
        assert!(state.mark().is_none());
        let le = Format::Utf16Le.needle("甲😀").unwrap();
        let be = Format::Utf16Be.needle("甲😀").unwrap();
        let page = BytePage::new(Format::Utf16Be, 2, be.clone(), true, 8).unwrap();
        let mark = Mark::from_hit(&Hit {
            side: 1,
            bytes: 2..8,
            query: "甲😀".into(),
            whole: true,
        });
        assert!(mark.verify(&page, &be).is_ok());
        assert!(mark.verify(&page, &le).is_err());
        assert_eq!(page.format.copy_text(2, &be).unwrap(), "甲😀");
    }
}
