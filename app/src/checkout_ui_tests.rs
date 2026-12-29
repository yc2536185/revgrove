use super::{
    Arc, CheckoutRequest, CheckoutStage, Instant, Phase, Progress, Ref, RefKind, Scope, Tab,
    displays_target,
};
use crate::open_location::companion_tests::{Sample, init};
use std::sync::Barrier;

fn sample() -> Tab {
    let mut tab = Tab::new(5, "demo".into(), false);
    tab.refs = Arc::new(vec![Ref {
        kind: RefKind::Local,
        name: "team/温度".into(),
        full_name: "refs/heads/team/温度".into(),
        id: "a".repeat(40),
        current: false,
        upstream: None,
    }]);
    tab
}

fn progress(tab: &Tab) -> Arc<Progress> {
    Progress::new(
        CheckoutRequest::Direct("team/温度".into(), "a".repeat(40)),
        tab,
        Instant::now(),
    )
}

#[test]
fn a_local_double_click_needs_an_exact_displayed_noncurrent_branch() {
    let mut tab = sample();
    let name = "team/温度";
    let oid = "a".repeat(40);
    assert!(displays_target(&tab, name, &oid));
    tab.loading = true; // The first click can jump to another history page.
    assert!(displays_target(&tab, name, &oid));
    assert!(!displays_target(&tab, name, &oid[..12]));
    assert!(!displays_target(&tab, name, &"b".repeat(40)));
    assert!(!displays_target(&tab, "TEAM/温度", &oid));
    assert!(!displays_target(&tab, "refs/heads/team/温度", &oid));
    tab.topology_pending = true;
    assert!(!displays_target(&tab, name, &oid));
    tab.topology_pending = false;
    tab.stale = true;
    assert!(!displays_target(&tab, name, &oid));
    tab.stale = false;
    Arc::make_mut(&mut tab.refs)[0].current = true;
    assert!(!displays_target(&tab, name, &oid));
    Arc::make_mut(&mut tab.refs)[0].current = false;
    Arc::make_mut(&mut tab.refs)[0].kind = RefKind::Remote;
    assert!(!displays_target(&tab, name, &oid));
    Arc::make_mut(&mut tab.refs)[0].kind = RefKind::Local;
    Arc::make_mut(&mut tab.refs)[0].full_name = format!("refs/tags/{name}");
    assert!(!displays_target(&tab, name, &oid));
}

#[test]
fn pending_ui_can_cancel_but_a_late_escape_cannot_cancel_switch_or_verification() {
    let tab = sample();
    let stopped = progress(&tab);
    stopped.advance(CheckoutStage::Hashing, 7, 12);
    let state = *stopped.state.lock().unwrap();
    assert_eq!((state.done, state.total), (7, 12));
    assert_eq!(state.label, CheckoutStage::Hashing.label());
    assert!(stopped.cancel());
    assert!(stopped.token.is_cancelled());
    assert_eq!(stopped.advance(CheckoutStage::Switching, 0, 0), None);
    assert_eq!(stopped.state.lock().unwrap().phase, Phase::Cancelled);
    let running = progress(&tab);
    assert_eq!(
        running.advance(CheckoutStage::Switching, 0, 0),
        Some("checkout-switching")
    );
    assert!(!running.cancel());
    assert_eq!(
        running.advance(CheckoutStage::Verify, 0, 0),
        Some("checkout-git-done")
    );
    assert!(!running.cancel());
    assert!(!running.token.is_cancelled());
}

#[test]
fn concurrent_cancel_and_switch_have_one_winner_and_the_worker_sees_the_decision() {
    let tab = sample();
    for _ in 0..16 {
        let p = progress(&tab);
        let ready = Barrier::new(2);
        std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                ready.wait();
                let write = p.advance(CheckoutStage::Switching, 0, 0).is_some();
                (write, p.token.is_cancelled())
            });
            ready.wait();
            let cancelled = p.cancel();
            assert_eq!(job.join().unwrap(), (!cancelled, cancelled));
        });
    }
}

#[test]
fn a_completion_belongs_to_the_same_tab_visit_load_and_checkout() {
    let path = Sample::new();
    let owner = init(&path.0);
    let mut t = sample();
    t.repo = Some(owner.clone());
    let p = progress(&t);
    let key = t.key(Scope::Load);
    assert!(p.current(key, &t, &owner));
    t.repo.as_mut().unwrap().branch = Some("changed".into());
    assert!(!p.current(key, &t, &owner));
    t.repo = Some(owner.clone());
    t.visited += 1;
    assert!(!p.current(key, &t, &owner));
    let p = progress(&t);
    t.requests[Scope::Load as usize].next();
    assert!(!p.current(key, &t, &owner));
    assert!(!p.current(t.key(Scope::Load), &t, &owner));
    let p = progress(&t);
    assert!(p.cancel());
    assert!(!p.current(t.key(Scope::Load), &t, &owner));
}
