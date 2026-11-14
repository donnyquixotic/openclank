//! Complete approval presentation stays screened and bounded before consent.

use super::*;

#[test]
fn oversized_complete_display_fails_closed_before_any_approval_or_intent() {
    let args =
        serde_json::json!({"argv":["native","\u{1}".repeat(8186)],"timeout_s":5}).to_string();
    assert!(ShellCall::validate(&serde_json::from_str(&args).unwrap()).is_ok());
    let (records, spawned, _) =
        ordinary_args(PermissionMode::Ask, Ending::Interactive, vec![], 10, &args);
    assert_eq!(spawned, 0);
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
    )));
    assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Error && outcome.error.as_ref().unwrap().class==crate::record::ErrorClass::PreExecution && matches!(&outcome.result,Spill::Inline(text) if text.contains("complete command approval display")))).count(),2);
}

#[test]
fn complete_display_accepts_its_last_encoded_byte_and_refuses_one_more() {
    let mut prepared = Prepared {
        fs: SimFs::new(),
        spawned: Arc::new(AtomicUsize::new(0)),
        result: 0,
        roots: [spelling("data"), spelling("canonical-data")],
        env: ContentHash::of(b"{}"),
        argv: vec!["native".into(), String::new()],
        lookup: format!("/{}/z", vec!["\u{1}".repeat(254); 16].join("/")),
    };
    let redactor = Redactor::new();
    let display = shell_dispatch::display::command_display(&redactor, &prepared, "/work", false)
        .unwrap()
        .unwrap();
    let budget = MAX_INLINE_BYTES - (serde_json::to_vec(&display).unwrap().len() - 2);
    prepared.argv[1] = "\u{1}".repeat(budget / 7) + &"a".repeat(budget % 7);
    assert!(prepared.argv.iter().map(String::len).sum::<usize>() <= 8192);
    let display = shell_dispatch::display::command_display(&redactor, &prepared, "/work", false)
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&display).unwrap().len() - 2,
        MAX_INLINE_BYTES
    );
    prepared.argv[1].push('a');
    assert!(
        shell_dispatch::display::command_display(&redactor, &prepared, "/work", false)
            .unwrap()
            .is_none()
    );
}

#[test]
fn repository_runner_classification_is_explicit_and_includes_all_retained_names() {
    let roots = [spelling("data"), spelling("canonical-data")];
    for name in [
        "sh", "ash", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "csh", "tcsh", "fish", "pwsh",
        "python", "python2", "python3", "pypy", "pypy3", "node", "nodejs", "deno", "bun", "ruby",
        "perl", "php", "lua", "luajit", "cargo", "rustc", "go", "make", "gmake", "cmake", "ninja",
        "npm", "npx", "pnpm", "yarn", "gradle", "mvn", "java", "javac", "dotnet",
    ] {
        let command = CommandView {
            names: [name, "native", "native"],
            ..view(&[], &[], &roots)
        };
        assert!(
            shell_dispatch::display::runs_repository_code(command),
            "{name}"
        );
    }
    assert!(!shell_dispatch::display::runs_repository_code(view(
        &[],
        &[],
        &roots
    )));
    assert!(shell_dispatch::display::runs_repository_code(CommandView {
        worktree_components: Some(&[b"native"]),
        ..view(&[], &[], &roots)
    }));
}

#[test]
fn a_credential_collision_with_fixed_display_text_cannot_replace_consent() {
    let short = r#"{"argv":["native"],"timeout_s":5}"#.to_owned();
    let oversized =
        serde_json::json!({"argv":["native","\u{1}".repeat(8186)],"timeout_s":5}).to_string();
    for (args, result) in [(short, 0), (oversized, 10)] {
        assert!(ShellCall::validate(&serde_json::from_str(&args).unwrap()).is_ok());
        let (records, spawned, _) = ordinary_responses(
            PermissionMode::Ask,
            Ending::Interactive,
            vec![Response::Answer(PromptAnswer::Yes); 2],
            result,
            &args,
            &["sandboxed"],
        );
        assert_eq!(spawned, 0);
        assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::PermissionDecided(decision) if decision.decision==Decision::Ask)).count(),2);
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ApprovalRequested(_)
                | RecordBody::ApprovalAnswered(_)
                | RecordBody::ToolIntent(_)
                | RecordBody::ProcessStarted(_)
        )));
        assert_eq!(records.iter().filter(|record|matches!(record,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Error && outcome.error.as_ref().unwrap().class==crate::record::ErrorClass::PreExecution && outcome.capture.is_none() && outcome.process.is_none())).count(),2);
    }
}
