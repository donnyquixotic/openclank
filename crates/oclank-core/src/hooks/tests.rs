use serde_json::json;

use super::*;

fn exit(code: i32, stdout: &str, stderr: &str) -> HookExit {
    HookExit {
        code: Some(code),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[test]
fn exit_two_blocks_with_its_standard_error_and_other_codes_fail() {
    assert_eq!(
        answer(Event::PreToolUse, &exit(2, "", "no pushes on Friday\n")),
        Answer::Block("no pushes on Friday".to_owned())
    );
    assert_eq!(
        answer(Event::PreToolUse, &exit(1, "", "oops")),
        Answer::Failed("exited 1".to_owned())
    );
    assert_eq!(
        answer(Event::PreToolUse, &exit(0, "fine", "")),
        Answer::Nothing
    );
    let signalled = HookExit::default();
    assert_eq!(
        answer(Event::Stop, &signalled),
        Answer::Failed("was ended by a signal".to_owned())
    );
}

#[test]
fn either_json_refusal_blocks_and_nothing_allows() {
    let blocked = exit(0, r#"{"decision":"block","reason":"tests fail"}"#, "");
    assert_eq!(
        answer(Event::PreToolUse, &blocked),
        Answer::Block("tests fail".to_owned())
    );
    let denied = json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": "not in prod"
    }})
    .to_string();
    assert_eq!(
        answer(Event::PreToolUse, &exit(0, &denied, "")),
        Answer::Block("not in prod".to_owned())
    );
    let allowed = json!({"hookSpecificOutput": {"permissionDecision": "allow"}}).to_string();
    assert_eq!(
        answer(Event::PreToolUse, &exit(0, &allowed, "")),
        Answer::Nothing
    );
}

#[test]
fn added_context_reaches_a_result_and_continue_false_ends_a_turn() {
    let context = json!({"hookSpecificOutput": {"additionalContext": "formatted"}}).to_string();
    assert_eq!(
        answer(Event::PostToolUse, &exit(0, &context, "")),
        Answer::Context("formatted".to_owned())
    );
    assert_eq!(
        answer(Event::PreToolUse, &exit(0, &context, "")),
        Answer::Nothing
    );
    let end = json!({"continue": false, "decision": "block", "reason": "x"}).to_string();
    assert_eq!(answer(Event::Stop, &exit(0, &end, "")), Answer::End);
}

#[test]
fn a_tool_is_named_as_hooks_name_it_with_the_peers_fields() {
    let hooks = Hooks::default();
    let args = |value: Value| value.as_object().cloned().unwrap();
    assert_eq!(
        hooks.tool("shell", &args(json!({"command": "ls"}))),
        Some(("Bash".to_owned(), json!({"command": "ls"})))
    );
    assert_eq!(
        hooks.tool(
            "edit",
            &args(json!({"path": "a.rs", "old_string": "x", "new_string": "y"}))
        ),
        Some((
            "Edit".to_owned(),
            json!({"file_path": "a.rs", "old_string": "x", "new_string": "y"})
        ))
    );
    assert_eq!(hooks.tool("read", &args(json!({"path": "a.rs"}))), None);
    let windows = Hooks {
        powershell: true,
        ..Hooks::default()
    };
    assert_eq!(
        windows.tool("shell", &args(json!({}))).unwrap().0,
        "PowerShell"
    );
}

#[test]
fn a_matcher_picks_its_tools_and_none_takes_them_all() {
    let hook = |matcher: Option<&str>| Hook {
        matcher: matcher.map(|matcher| Regex::new(matcher).unwrap()),
        command: "true".to_owned(),
        timeout: DEFAULT_TIMEOUT,
    };
    let hooks = Hooks {
        post_tool_use: vec![hook(Some("^(Edit|Write)$")), hook(None)],
        ..Hooks::default()
    };
    assert_eq!(hooks.matching(Event::PostToolUse, Some("Write")).len(), 2);
    assert_eq!(hooks.matching(Event::PostToolUse, Some("Bash")).len(), 1);
    assert_eq!(hooks.matching(Event::PreToolUse, Some("Bash")).len(), 0);
}
