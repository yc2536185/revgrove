use super::{
    Arc, CancelToken, Format, Hit, Loaded, Move, Owner, PAGE_BYTES, Panel, Request, Scope, Sheet,
    Sources, State, Tab, Target, mode_id,
};

fn reader(page: u64, format: Format) -> State {
    State::new(Loaded {
        source: Arc::new(Sources {
            sides: [None, None],
            max: 2080 * PAGE_BYTES,
            label: "fixture",
            read_only: true,
            pointer: None,
        }),
        sheet: Arc::new(Sheet {
            page,
            format,
            sides: [None, None],
            hit: None,
        }),
    })
}

fn start(state: &mut State, action: Move, page: u64, format: Format) -> Arc<CancelToken> {
    let request = state.navigate(action).expect("navigation");
    assert!(matches!(request,Request::Page(p,f) if p==page && f==format));
    state.begin(&request)
}

fn accept(state: &mut State, token: &Arc<CancelToken>) {
    let target = state.pending.as_ref().unwrap().target.unwrap();
    let data = &state.loaded;
    let next = data
        .source
        .request(
            &data.sheet,
            Request::Page(target.page, target.format),
            token,
        )
        .unwrap();
    assert!(state.finish(token));
    state.loaded.sheet = Arc::new(next);
}

#[test]
fn two_clicks_from_one_paint_use_an_already_accepted_encoding_on_page_2080() {
    let mut tab = Tab {
        id: 17,
        paged: Some(reader(2079, Format::Utf8)),
        ..Default::default()
    };
    let owner = Owner::new(&tab, tab.paged.as_ref().unwrap());
    let state = tab.paged.as_mut().unwrap();
    let painted = state.loaded.sheet.clone();
    let first = start(state, Move::Cycle, 2079, Format::Gb18030);
    accept(state, &first);
    assert_eq!(painted.format, Format::Utf8);
    assert!(owner.matches(&tab));
    let state = tab.paged.as_mut().unwrap();
    let second = start(state, Move::Cycle, 2079, Format::Hex);
    accept(state, &second);
    assert_eq!(state.loaded.sheet.format, Format::Hex);
    assert_eq!(state.loaded.sheet.page, 2079);
}

#[test]
fn unfinished_page_and_encoding_inputs_compose_and_only_the_last_worker_can_publish() {
    let mut state = reader(0, Format::Utf8);
    state.query = "短语".into();
    let a = start(&mut state, Move::Next, 1, Format::Utf8);
    let b = start(&mut state, Move::Next, 2, Format::Utf8);
    assert_eq!(state.query, "短语");
    let c = start(&mut state, Move::Cycle, 2, Format::Gb18030);
    assert!(state.query.is_empty());
    let d = start(&mut state, Move::Previous, 1, Format::Gb18030);
    let e = start(&mut state, Move::Cycle, 1, Format::Hex);
    assert_eq!(state.loaded.sheet.page, 0);
    assert_eq!(state.loaded.sheet.format, Format::Utf8);
    for old in [c, a, d, b] {
        assert!(old.is_cancelled());
        assert!(!state.finish(&old));
    }
    assert!(!e.is_cancelled());
    accept(&mut state, &e);
    assert!(!state.finish(&e));
    let f = start(&mut state, Move::Previous, 0, Format::Hex);
    accept(&mut state, &f);
    assert_eq!(state.loaded.sheet.page, 0);
}

#[test]
fn changing_encoding_retires_the_old_copy_target_even_when_cancelled() {
    let mut state = reader(0, Format::Utf8);
    state.side = 1;
    state.query = "原文".into();
    let sheet = Arc::make_mut(&mut state.loaded.sheet);
    sheet.sides[1] = super::BytePage::new(Format::Utf8, 0, "原文".as_bytes().to_vec(), true, 8);
    sheet.hit = Some(Hit {
        side: 1,
        bytes: 0..6,
        query: state.query.clone(),
        whole: true,
    });
    assert!(state.mark().is_some());
    let page = start(&mut state, Move::Next, 1, Format::Utf8);
    state.cancel();
    assert!(page.is_cancelled());
    assert!(state.mark().is_some());
    let token = start(&mut state, Move::Cycle, 0, Format::Gb18030);
    state.cancel();
    assert!(token.is_cancelled());
    assert!(state.query.is_empty());
    assert!(state.mark().is_none());
    assert!(state.loaded.sheet.hit.is_none());
}

#[test]
fn first_last_and_repeated_edges_do_not_restart_pending_reads() {
    let mut state = reader(12, Format::Gb18030);
    let end = start(&mut state, Move::Last, 2079, Format::Gb18030);
    assert!(state.navigate(Move::Next).is_none());
    assert!(state.navigate(Move::Last).is_none());
    assert!(!end.is_cancelled());
    let top = start(&mut state, Move::First, 0, Format::Gb18030);
    assert!(end.is_cancelled());
    assert!(state.navigate(Move::Previous).is_none());
    assert!(state.navigate(Move::First).is_none());
    assert!(!top.is_cancelled());
    accept(&mut state, &top);
    assert!(state.navigate(Move::Previous).is_none());
}

#[test]
fn failure_cancellation_and_out_of_range_jumps_do_not_leave_a_phantom_target() {
    let mut state = reader(7, Format::Hex);
    let cancelled = start(&mut state, Move::Cycle, 7, Format::Utf8);
    state.cancel();
    assert!(cancelled.is_cancelled());
    let failed = start(&mut state, Move::Next, 8, Format::Hex);
    assert!(state.finish(&failed)); // a failed read never installs a new sheet
    assert!(state.pending.is_none());
    let retry = start(&mut state, Move::Previous, 6, Format::Hex);
    let invalid = state.begin(&Request::Page(u64::MAX, Format::Hex));
    assert!(retry.is_cancelled());
    let next = start(&mut state, Move::Next, 8, Format::Hex);
    assert!(invalid.is_cancelled());
    accept(&mut state, &next);
}

#[test]
fn byte_order_follows_the_active_signature_and_does_not_override_mixed_boms() {
    for (bom, first, other) in [
        (None, Format::Utf16Le, Format::Utf16Be),
        (Some(Format::Utf16Le), Format::Utf16Le, Format::Utf16Be),
        (Some(Format::Utf16Be), Format::Utf16Be, Format::Utf16Le),
    ] {
        let initial = Target {
            page: 8,
            format: Format::Hex,
        };
        let target = initial.step(Move::Utf16, 10, bom, false);
        assert_eq!(
            target,
            Target {
                page: 8,
                format: first
            }
        );
        assert_eq!(target.step(Move::Utf16, 10, bom, false).format, other);
        assert_eq!(target.step(Move::Utf16, 10, bom, true), target);
        assert_eq!(target.step(Move::Cycle, 10, bom, true), initial);
    }
    let mut state = reader(2, Format::Hex);
    let a = start(&mut state, Move::Utf16, 2, Format::Utf16Le);
    let b = start(&mut state, Move::Utf16, 2, Format::Utf16Be);
    assert!(a.is_cancelled());
    accept(&mut state, &b);
}

#[test]
fn stale_handlers_do_not_cross_tabs_file_requests_panels_or_reloaded_sources() {
    let mut tab = Tab {
        id: 5,
        paged: Some(reader(0, Format::Utf8)),
        ..Default::default()
    };
    let original = Owner::new(&tab, tab.paged.as_ref().unwrap());
    assert!(original.matches(&tab));
    tab.id = 6;
    assert!(!original.matches(&tab));
    tab.id = 5;
    tab.paged.as_mut().unwrap().panel = Panel::Jump;
    assert!(!original.matches(&tab));
    tab.paged.as_mut().unwrap().panel = Panel::Closed;
    tab.requests[Scope::File as usize].next();
    assert!(!original.matches(&tab));
    let replaced = Owner::new(&tab, tab.paged.as_ref().unwrap());
    tab.paged = Some(reader(0, Format::Utf8));
    assert!(!replaced.matches(&tab));
    assert!(replaced.source.upgrade().is_none());
}

#[test]
fn non_page_requests_do_not_predict_a_position_or_retain_cancelled_search_results() {
    let mut state = reader(3, Format::Hex);
    Arc::make_mut(&mut state.loaded.sheet).hit = Some(Hit {
        side: 1,
        bytes: 4 * PAGE_BYTES - 1..4 * PAGE_BYTES + 2,
        query: "55 55 55".into(),
        whole: true,
    });
    let term = state.begin(&Request::Search {
        side: 1,
        whole: true,
        query: "00".into(),
        reverse: false,
    });
    let next = start(&mut state, Move::Next, 4, Format::Hex);
    assert!(term.is_cancelled());
    assert!(state.loaded.sheet.hit.is_some());
    state.invalidate_hit();
    assert!(next.is_cancelled());
    assert!(state.loaded.sheet.hit.is_none());
    let jump = state.begin(&Request::Position(1, 200 * PAGE_BYTES));
    let prev = start(&mut state, Move::Previous, 2, Format::Hex);
    assert!(jump.is_cancelled());
    accept(&mut state, &prev);
}

#[test]
fn diagnostic_encoding_names_are_static_and_complete() {
    for format in [
        Format::Utf8,
        Format::Gb18030,
        Format::Hex,
        Format::Utf16Le,
        Format::Utf16Be,
    ] {
        assert_eq!(mode_id(format), format!("byte-mode-{format:?}"));
    }
}
