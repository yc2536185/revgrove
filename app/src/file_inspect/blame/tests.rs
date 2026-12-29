use super::{
    Action, Arc, BlamePage, Data, Destination, FILTER_BYTES, File, Filter, InspectionOwner, LIMIT,
    Navigation, Place, PreviewSource, Rows, Scope, Tab,
};

fn page() -> BlamePage {
    BlamePage {
        source: PreviewSource::Tree("a".repeat(40)),
        path: "path before rename".into(),
        oid: "1".repeat(40),
        lines: Vec::new(),
    }
}

fn reading() -> Tab {
    let mut t = Tab {
        id: 16,
        inspecting: Some(true),
        inspected: Rows(Some(Arc::new(Data::Blame(page())))),
        ..Default::default()
    };
    t.inspector.query = "filtered".into();
    t
}

fn place(n: usize) -> Place {
    Place {
        file: File::from_page(&page()),
        line: Some(n),
        filter: Filter {
            query: format!("term {n}"),
            author: Some("user".into()),
            pinned: None,
        },
    }
}

#[test]
fn snapshot_identity_requires_the_same_source_path_and_content() {
    let file = File::from_page(&page());
    assert!(file.check(&page()).is_ok());
    let mut different = page();
    different.oid = "2".repeat(40);
    assert!(file.check(&different).is_err());
    different = page();
    different.path = "another path".into();
    assert!(file.check(&different).is_err());
    for source in [
        PreviewSource::Tree("b".repeat(40)),
        PreviewSource::Index,
        PreviewSource::WorkingTree,
    ] {
        different = page();
        different.source = source;
        assert!(file.check(&different).is_err());
    }
}

#[test]
fn history_moves_only_after_success_and_a_new_descent_discards_forward() {
    let mut t = reading();
    assert!(t.blame_plan(Action::Back).is_none());
    assert!(t.blame_plan(Action::Forward).is_none());
    assert!(t.blame_plan(Action::Origin).is_none());
    let mut previous = t.blame_plan(Action::Previous).unwrap();
    previous.from = place(8);
    assert!(t.inspector.blame.back.is_empty());
    t.inspector.blame.accept(previous);
    let toggle = t.blame_plan(Action::Whitespace).unwrap();
    assert!(!t.inspector.blame.ignore && toggle.ignore);
    t.inspector.blame.accept(toggle);
    assert!(t.inspector.blame.ignore);
    let mut back = t.blame_plan(Action::Back).unwrap();
    let Destination::Restore(saved) = &back.to else {
        panic!("expected saved location")
    };
    assert_eq!(saved.line, Some(8));
    assert_eq!(saved.filter.query, "term 8");
    assert_eq!(saved.filter.author.as_deref(), Some("user"));
    back.from = place(3);
    assert_eq!(t.inspector.blame.back.len(), 1);
    assert!(t.inspector.blame.forward.is_empty());
    t.inspector.blame.accept(back);
    let forward = t.blame_plan(Action::Forward).unwrap();
    let Destination::Restore(saved) = &forward.to else {
        panic!("expected forward location")
    };
    assert_eq!(saved.line, Some(3));
    t.inspector.blame.accept(forward);
    assert!(t.inspector.blame.forward.is_empty());
    let back = t.blame_plan(Action::Back).unwrap();
    t.inspector.blame.accept(back);
    assert!(t.blame_plan(Action::Forward).is_some());
    let previous = t.blame_plan(Action::Previous).unwrap();
    t.inspector.blame.accept(previous);
    assert!(t.blame_plan(Action::Forward).is_none());
    assert!(t.inspector.blame.ignore);
}

#[test]
fn cancelled_or_superseded_reads_cannot_reuse_the_navigation_request() {
    let mut t = reading();
    let original = t.inspected.0.clone().unwrap();
    let key = t.key(Scope::File);
    let token = t.requests[Scope::File as usize].token.clone();
    t.inspector.blame.pending = Some(key);
    let owner = InspectionOwner::new(&t);
    assert!(t.blame_pending() && !owner.matches(&t));
    assert!(t.blame_plan(Action::Previous).is_none());
    t.cancel_blame();
    assert!(token.is_cancelled());
    assert!(!t.blame_pending());
    assert_ne!(t.key(Scope::File), key);
    assert!(!owner.matches(&t));
    assert!(Arc::ptr_eq(&original, t.inspected.0.as_ref().unwrap()));
    assert_eq!(t.inspector.query, "filtered");
    assert!(t.inspector.blame.back.is_empty());
    t.inspector.blame.pending = Some(t.key(Scope::File));
    t.requests[Scope::File as usize].next();
    assert!(!t.blame_pending());
    t.clear_patch();
    assert!(t.blame_plan(Action::Previous).is_none());
}

#[test]
fn trail_bounds_coordinate_and_filter_memory_without_holding_old_rows() {
    let mut navigation = Navigation::default();
    for i in 1..=LIMIT + 4 {
        Navigation::remember(&mut navigation.back, place(i));
    }
    assert_eq!(navigation.back.len(), LIMIT);
    assert_eq!(navigation.back.front().unwrap().line, Some(5));
    let mut large = place(100);
    large.filter.query = "a".repeat(FILTER_BYTES + 1);
    Navigation::remember(&mut navigation.back, large);
    let last = navigation.back.back().unwrap();
    assert_eq!(last.line, Some(100));
    assert!(last.filter.query.is_empty() && last.filter.author.is_none());
}
