use super::*;
use std::{ffi::OsString, os::windows::ffi::OsStringExt};

const DIR: &str = r"X:\示例 & 空 格\#工作树";
const FILE: &str = r"X:\示例 & 空 格\#工作树\--api %TEST% + 🔎.cmd";
const OTHER: &str = r"X:\另一目录";

fn goal() -> Target<'static> {
    Target::new(Path::new(FILE), Kind::File).unwrap()
}

fn pane(path: &str, items: &[&str]) -> Value {
    json!({"active": true, "location": {"kind": "folder", "path": path}, "selection": items})
}

fn state(tabs: &[Value], active: usize) -> Value {
    let tabs = tabs
        .iter()
        .enumerate()
        .map(|(index, p)| json!({"active": index == active, "panes": [p]}))
        .collect::<Vec<_>>();
    json!({"v":1, "windows":[{"hwnd":"0x2F","active":true,"tabs":tabs}]})
}

fn read(state: &Value) -> View {
    View::read(&serde_json::to_vec(state).unwrap(), &goal())
        .unwrap()
        .unwrap()
}

#[test]
fn fixed_argv_and_utf8_stdin_keep_executable_names_and_shell_characters_in_json() {
    let exe = Path::new(r"X:\测试 工具\Arke.exe");
    let cmd = command(exe).unwrap();
    assert_eq!(cmd.get_program(), exe);
    assert_eq!(cmd.get_current_dir(), exe.parent());
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--api", "-"]);
    assert!(cmd.get_envs().all(|(k, _)| !k.eq_ignore_ascii_case("PATH")));
    for bad in ["arke.exe", r".\Arke.exe", r"X:\app.cmd", r"X:\cmd.exe"] {
        assert!(command(Path::new(bad)).is_err());
    }
    let request = goal().open().unwrap();
    assert_eq!(
        request,
        json!({
            "v":1, "cmd":"open", "path":DIR, "new_tab":true, "select":["--api %TEST% + 🔎.cmd"]
        })
    );
    let mut stdin = Vec::new();
    transfer(
        &mut stdin,
        &b"{}"[..],
        &serde_json::to_vec(&request).unwrap(),
    )
    .unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&stdin).unwrap(), request);
    let dir = Target::new(Path::new(r"X:\"), Kind::Folder).unwrap();
    assert_eq!(
        dir.open().unwrap(),
        json!({"v":1,"cmd":"open","path":"X:\\","new_tab":true})
    );
    let bad = OsString::from_wide(&[88, 58, 92, 0xd800, 97]);
    assert!(Target::new(Path::new(&bad), Kind::File).is_err());
    assert!(Target::new(Path::new("relative"), Kind::Folder).is_err());
}

#[test]
fn stale_active_target_needs_a_new_matching_tab_or_a_real_selection_change() {
    let hit = pane(DIR, &[FILE]);
    let other = pane(OTHER, &[]);
    let old = read(&state(std::slice::from_ref(&hit), 0));
    assert!(!old.confirms(Some(&old)));
    assert!(!read(&state(&[hit.clone(), other.clone()], 0)).confirms(Some(&old)));
    assert!(!read(&state(&[hit.clone(), other.clone()], 1)).confirms(Some(&old)));
    assert!(read(&state(&[hit.clone(), hit.clone()], 1)).confirms(Some(&old)));
    let pending = read(&state(&[pane(DIR, &[])], 0));
    assert!(old.confirms(Some(&pending)));
    let reused = read(&state(&[other.clone(), hit.clone()], 0));
    assert!(read(&state(&[other, hit.clone()], 1)).confirms(Some(&reused)));
    let mut another = state(&[hit.clone(), hit], 1);
    another["windows"][0]["hwnd"] = json!("0x3A");
    assert!(!read(&another).confirms(Some(&old)));
}

#[test]
fn folder_state_can_omit_selections_but_needs_an_observable_delivery() {
    let goal = Target::new(Path::new(DIR), Kind::Folder).unwrap();
    let hit = json!({"active":true, "location":{"kind":"folder", "path":DIR}});
    let home = json!({"active":true, "location":{"kind":"home"}});
    let view = |tabs: &[Value], index| {
        View::read(&serde_json::to_vec(&state(tabs, index)).unwrap(), &goal)
            .unwrap()
            .unwrap()
    };
    let old = view(&[home.clone(), hit.clone()], 1);
    assert!(!old.confirms(Some(&old)));
    assert!(!view(&[home.clone(), hit.clone(), home.clone()], 1).confirms(Some(&old)));
    assert!(view(&[home, hit.clone(), hit], 2).confirms(Some(&old)));
}

#[test]
fn a_success_payload_cannot_override_a_nonzero_client_status_or_expired_budget() {
    use std::os::windows::process::ExitStatusExt;
    let ack = br#"{"v":1,"ok":true}"#.to_vec();
    for code in [1u32, 0xc0000005] {
        let error = finish(ExitStatus::from_raw(code), ack.clone()).unwrap_err();
        assert_eq!(error.stage, "arke-exit");
        assert_eq!(error.code, Some(code));
    }
    assert_eq!(finish(ExitStatus::from_raw(0), ack.clone()).unwrap(), ack);
    let expired = Instant::now() - Duration::from_secs(1);
    assert_eq!(remaining(expired).unwrap_err().stage, "arke-timeout");
}

#[test]
fn file_requires_one_exact_absolute_selection_in_the_current_folder_and_pane() {
    for wrong in [
        pane(DIR, &[]),
        pane(DIR, &[FILE, FILE]),
        pane(OTHER, &[FILE]),
        pane(DIR, &["--api %TEST% + 🔎.cmd"]),
        pane(DIR, &[r"X:\另一目录\--api %TEST% + 🔎.cmd"]),
        pane(DIR, &[r"X:\示例 & 空 格\#工作树\--API %TEST% + 🔎.cmd"]),
    ] {
        assert!(!read(&state(&[wrong], 0)).confirms(None));
    }
    let mut split = state(&[pane(DIR, &[])], 0);
    let mut inactive = pane(DIR, &[FILE]);
    inactive["active"] = json!(false);
    split["windows"][0]["tabs"][0]["panes"]
        .as_array_mut()
        .unwrap()
        .push(inactive);
    assert!(!read(&split).confirms(None));
    split["windows"][0]["tabs"][0]["panes"][0]["active"] = json!(false);
    split["windows"][0]["tabs"][0]["panes"][1]["active"] = json!(true);
    assert!(read(&split).confirms(None));
    for kind in ["archive", "search", "remote", "other"] {
        split["windows"][0]["tabs"][0]["panes"][1]["location"]["kind"] = json!(kind);
        assert!(!read(&split).confirms(None));
    }
}

#[test]
fn malformed_duplicate_or_ambiguous_state_is_never_a_baseline() {
    let valid = state(&[pane(DIR, &[FILE])], 0);
    for pointer in [
        "/windows/0",
        "/windows/0/tabs/0",
        "/windows/0/tabs/0/panes/0",
    ] {
        let mut missing = valid.clone();
        missing.pointer_mut(pointer).unwrap()["active"] = json!(false);
        assert!(View::read(&serde_json::to_vec(&missing).unwrap(), &goal()).is_err());
        let mut duplicate = valid.clone();
        let element = duplicate.pointer(pointer).unwrap().clone();
        let (list, _) = pointer.rsplit_once('/').unwrap();
        duplicate
            .pointer_mut(list)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(element);
        assert!(View::read(&serde_json::to_vec(&duplicate).unwrap(), &goal()).is_err());
    }
    for bad in [
        r#"{"v":2,"windows":[]}"#,
        r#"{"v":1,"v":1,"windows":[]}"#,
        r#"{"v":1,"windows":[],"error":{"message":"private"}}"#,
        r#"{"v":1,"windows":[],"error":null}"#,
        r#"{"v":1,"windows":[],"ok":null}"#,
        r#"{"v":1,"windows":[],"ok":true}"#,
        r#"{"v":1,"windows":[]}{}"#,
        "",
    ] {
        let error = View::read(bad.as_bytes(), &goal()).err().unwrap();
        assert_eq!(error.stage, "arke-reply");
        assert!(!error.message.contains("private"));
    }
    let result = transfer(std::io::sink(), std::io::repeat(0), b"{}");
    assert_eq!(result.unwrap_err().stage, "arke-limit");
}

#[test]
fn exactly_one_open_then_only_state_until_selection_is_stable() {
    let hit = state(&[pane(DIR, &[FILE])], 0);
    let mut responses = [
        json!({"v":1, "windows":[]}),
        json!({"v":1, "ok":true}),
        state(&[pane(DIR, &[])], 0),
        hit.clone(),
        hit,
    ]
    .into_iter();
    let mut calls = Vec::new();
    let checks = std::cell::Cell::new(0);
    navigate(
        &goal(),
        |request, _| {
            calls.push(request);
            Ok(serde_json::to_vec(&responses.next().unwrap()).unwrap())
        },
        || {
            checks.set(checks.get() + 1);
            Ok(())
        },
    )
    .unwrap();
    let state = json!({"v":1, "cmd":"state", "selection":true});
    assert_eq!(
        calls,
        [
            state.clone(),
            goal().open().unwrap(),
            state.clone(),
            state.clone(),
            state
        ]
    );
    assert_eq!(checks.get(), 2);
}

#[test]
fn no_second_open_on_rejection_timeout_missing_data_or_late_loss() {
    for response in [
        Err(timeout()),
        Err(Failure::new("arke-exit", "调用失败")),
        Ok(Vec::new()),
        Ok(br#"{"v":1,"ok":false}"#.to_vec()),
        Ok(br#"{"v":1,"ok":true,"error":{"code":"unavailable"}}"#.to_vec()),
        Ok(br#"{"v":1,"ok":true,"windows":null}"#.to_vec()),
    ] {
        let mut responses = [Ok(br#"{"v":1,"windows":[]}"#.to_vec()), response].into_iter();
        assert!(navigate(&goal(), |_, _| responses.next().unwrap(), || Ok(())).is_err());
        assert_eq!(responses.len(), 0);
    }
    let directory = Target::new(Path::new(DIR), Kind::Folder).unwrap();
    let mut replies = [
        json!({"v":1,"windows":[]}),
        json!({"v":1,"ok":true}),
        state(&[pane(DIR, &[])], 0),
        state(&[pane(OTHER, &[])], 0),
    ]
    .into_iter();
    let error = navigate(
        &directory,
        |request, _| {
            if request["cmd"] == "state" {
                assert_eq!(request["selection"], false);
            }
            Ok(serde_json::to_vec(&replies.next().unwrap()).unwrap())
        },
        || Ok(()),
    )
    .unwrap_err();
    assert_eq!(error.stage, "arke-view");
}

#[test]
fn invalid_baseline_or_changed_identity_blocks_open_entirely() {
    for response in [b"".as_slice(), br#"{"v":1,"windows":[]}"#] {
        let mut reads = 0;
        let result = navigate(
            &goal(),
            |request, _| {
                reads += 1;
                assert_eq!(request["cmd"], "state");
                Ok(response.to_vec())
            },
            || Err(Failure::new("mismatch", "目标已变化")),
        );
        assert!(result.is_err());
        assert_eq!(reads, 1);
    }
}
