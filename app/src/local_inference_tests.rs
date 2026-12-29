use super::{MAX_DRAFT, MAX_PROMPT, MAX_RESPONSE, Prompt, Target, answer};
use revgrove_git::CancelToken;

#[test]
fn no_configurable_hosts_or_control_characters() {
    for port in [
        "",
        "0",
        "80",
        "443",
        "65536",
        "1234/path",
        "name:1234",
        "0.0.0.0",
        "[::1]",
        "1\r\nX: v",
    ] {
        assert!(Target::parse(port, "local").is_err())
    }
    for id in [
        "a space",
        "",
        "x\ry",
        "x\0test",
        "x?req=true",
        "x#123",
        "name@remote",
    ] {
        assert!(Target::parse("1234", id).is_err())
    }
    let t = Target::parse("3030", "owner/中文");
    assert!(t.is_err());
    let target = Target::parse("3030", "local/coder-7b:latest").unwrap();
    assert!(Prompt::new(target.clone(), "", "\n", false).is_err());
    assert!(Prompt::new(target.clone(), "M  repo/\u{202e}file", "", false).is_err());
    assert!(Prompt::new(target.clone(), &"X".repeat(MAX_PROMPT), "", true).is_err());
    let prompt = Prompt::new(target, "M  示例.txt", "说明", false).unwrap();
    let wire: serde_json::Value = serde_json::from_slice(&prompt.bytes().unwrap()).unwrap();
    assert_eq!(wire.as_object().unwrap().len(), 3);
    assert_eq!(wire["messages"][1]["content"], prompt.user);
    assert_eq!(wire["messages"][0]["content"], prompt.system);
    assert_eq!(wire["model"], "local/coder-7b:latest");
    assert_eq!(wire["stream"], false);
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(prompt.request(&cancel).is_err());
}
#[test]
fn accepts_only_complete_user_reviewable_text() {
    use serde_json::json;
    let mut ok = json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"fix(ui): 测试\r\n\r\n正文 "}}]});
    let parse = |v: &serde_json::Value| answer(&serde_json::to_vec(v).unwrap());
    assert_eq!(parse(&ok).unwrap(), "fix(ui): 测试\n\n正文");
    assert!(answer(&vec![b'a'; MAX_RESPONSE + 1]).is_err());
    assert!(answer(b"not JSON").is_err());
    assert!(parse(&json!({"choices":[]})).is_err());
    assert!(parse(&json!({"choices":[ok["choices"][0],ok["choices"][0]]})).is_err());
    for kind in ["tool_calls", "function_call"] {
        let mut test = ok.clone();
        test["choices"][0]["message"][kind] = json!({"name":"tool"});
        assert!(parse(&test).is_err());
    }
    for cause in ["length", "tool_calls", "content_filter", ""] {
        let mut test = ok.clone();
        test["choices"][0]["finish_reason"] = json!(cause);
        assert!(parse(&test).is_err());
    }
    for content in [
        "   ",
        "draft\0message",
        "draft\u{202e}text",
        &"x".repeat(MAX_DRAFT + 1),
    ] {
        let mut test = ok.clone();
        test["choices"][0]["message"]["content"] = json!(content);
        assert!(parse(&test).is_err());
    }
    ok["choices"][0]["message"]["role"] = json!("system");
    assert!(parse(&ok).is_err());
}
