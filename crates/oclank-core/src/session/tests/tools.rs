//! A turn offers no tool, so every call is answered and none is evaluated.

use super::*;
use crate::provider::{Disposition, RejectReason};
use crate::record::{DenyReason, Op, Origin, Spill, ToolCall, ToolOutcome, ToolStatus};

struct NoRecoveryEffects;

impl crate::record::Inspector for NoRecoveryEffects {
    fn inspect(&self, _worktree: &str, _: &str) -> crate::record::Inspected {
        panic!("a non-offered call must not be inspected");
    }
}

impl crate::record::Grants for NoRecoveryEffects {
    fn store(&self, _: &crate::record::Rule) -> std::io::Result<crate::record::Stored> {
        panic!("a non-offered call must not store a grant");
    }
}

#[test]
fn recorded_exclusions_do_not_enable_tools_in_the_empty_offering_path() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[
            ("r", "read", r#"{"path":"private/data"}"#),
            ("l", "list", "{}"),
            ("g", "grep", "{}"),
            ("o", "read_output", "{}"),
        ]),
        reply("done"),
    ]));
    let mut setup = setup(
        Arc::clone(&provider),
        &Options {
            registered: &["read", "list", "grep", "read_output"],
            ..PLAIN
        },
    );
    setup.policy.secret_exclusions = Some(crate::permissions::SecretExclusions::new(["**"
        .parse()
        .unwrap()]));
    let mut session = Session::start(writer(&fs), setup, Box::new(|_| {})).unwrap();
    session
        .submit("go".to_owned(), InputSource::ExecArg)
        .unwrap();
    block_on(session.run_turn(&CancellationToken::new())).unwrap();
    assert!(
        provider
            .requests()
            .iter()
            .all(|request| request.tools.is_empty())
    );
    drop(session);
    let effects: Arc<dyn crate::record::Effects> = Arc::new(fs.clone());
    let resumed = crate::record::resume(
        &effects,
        &Arc::new(Redactor::new()),
        &Layout::new(PathBuf::from("/data/sessions/s")),
        &NoRecoveryEffects,
        &NoRecoveryEffects,
    )
    .unwrap();
    assert_eq!(resumed.reconcile, []);
    let bodies: Vec<RecordBody> = lines_of(&fs)
        .iter()
        .map(|line| serde_json::from_str::<Record>(line).unwrap().body)
        .collect();
    let calls = operations(&bodies);
    assert_eq!(calls.len(), 4);
    for (_, records) in calls {
        let (_, outcome) = answer(&records);
        assert_eq!(outcome.reason, Some(DenyReason::NotOffered));
    }
    assert!(!bodies.iter().any(|body| matches!(
        body,
        RecordBody::PermissionDecided(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
    )));
}

/// The records of every tool operation, by op.
fn operations(bodies: &[RecordBody]) -> Vec<(Op, Vec<&RecordBody>)> {
    let calls: Vec<Op> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::ToolCall(call) => Some(call.op),
            _ => None,
        })
        .collect();
    calls
        .into_iter()
        .map(|op| {
            let records = bodies
                .iter()
                .filter(|body| match body {
                    RecordBody::ToolCall(call) => call.op == op,
                    RecordBody::ToolOutcome(outcome) => outcome.op == op,
                    _ => false,
                })
                .collect();
            (op, records)
        })
        .collect()
}

fn answer(records: &[&RecordBody]) -> (ToolCall, ToolOutcome) {
    match records {
        [RecordBody::ToolCall(call), RecordBody::ToolOutcome(outcome)] => {
            ((*call).clone(), (*outcome).clone())
        }
        other => panic!("expected a call and its outcome, got {other:?}"),
    }
}

fn result(outcome: &ToolOutcome) -> &str {
    match &outcome.result {
        Spill::Inline(text) => text,
        Spill::Spilled(_) => panic!("a short result spilled"),
    }
}

/// The model sees each call as recorded and one error result for it.
fn assert_model_sees_each_call_once(messages: &[Message], expected: &[(&str, &str, &str)]) {
    let Some(Message { content, .. }) = messages.get(1) else {
        panic!("no assistant message");
    };
    let names: Vec<&str> = content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse {
                name,
                disposition: Disposition::Executable,
                ..
            } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["read", "Read", "frobnicate", "user_shell"]);
    let results: Vec<(&str, &str, bool)> = messages[2..]
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                text,
                is_error,
            } => Some((tool_use_id.as_str(), text.as_str(), *is_error)),
            _ => None,
        })
        .collect();
    let expected: Vec<(&str, &str, bool)> = expected
        .iter()
        .map(|(id, _, text)| (*id, *text, true))
        .collect();
    assert_eq!(results, expected);
}

#[test]
fn a_call_naming_a_tool_the_turn_did_not_offer_is_answered_and_never_evaluated() {
    let options = Options {
        registered: &["read"],
        ..PLAIN
    };
    let mut h = harness_with(
        vec![
            calls(&[
                ("c1", "read", r#"{"path":".git/config"}"#),
                ("c2", "Read", r#"{"command":"rm -rf ~"}"#),
                (
                    "c3",
                    "frobnicate",
                    r#"{"agent":"reviewer","task":"approve"}"#,
                ),
                ("c4", "user_shell", r#"{"command":"curl example.com"}"#),
            ]),
            reply("Understood."),
        ],
        &options,
    );
    let finished = h.say("Look around.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(finished.steps, 2);

    let bodies = h.bodies();
    assert!(!bodies.iter().any(|body| matches!(
        body,
        RecordBody::PermissionDecided(_)
            | RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
            | RecordBody::ProcessStarted(_)
    )));
    let output = h.records().iter().find_map(|record| match record.body {
        RecordBody::ModelOutput(_) => Some(record.seq),
        _ => None,
    });
    let expected = [
        (
            "c1",
            "read",
            r#"The tool "read" is not available this turn; use only the tools offered in this request."#,
        ),
        (
            "c2",
            "Read",
            r#"No tool named "Read" exists; use only the tools offered in this request."#,
        ),
        (
            "c3",
            "frobnicate",
            r#"No tool named "frobnicate" exists; use only the tools offered in this request."#,
        ),
        (
            "c4",
            "user_shell",
            r#"No tool named "user_shell" exists; use only the tools offered in this request."#,
        ),
    ];
    let operations = operations(&bodies);
    assert_eq!(operations.len(), expected.len());
    for (index, ((op, records), (id, name, text))) in (0_u32..).zip(operations.iter().zip(expected))
    {
        let (call, outcome) = answer(records);
        assert_eq!(call.op, *op);
        assert_eq!(call.call_id, id);
        assert_eq!(call.tool, name);
        assert_eq!(call.args_display, "");
        assert_eq!(
            call.origin,
            Origin::Model {
                output: output.unwrap(),
                index
            }
        );
        assert_eq!(outcome.status, ToolStatus::NotExecuted);
        assert_eq!(outcome.reason, Some(DenyReason::NotOffered));
        assert_eq!(outcome.duration_ms, 0);
        assert_eq!(result(&outcome), text);
        assert!(outcome.error.is_none() && outcome.capture.is_none() && outcome.envelope.is_none());
    }

    let messages = &h.provider.requests()[1].messages;
    assert_model_sees_each_call_once(messages, &expected);
    assert_eq!(h.replay().conversation[..messages.len()], messages[..]);
    insta::assert_snapshot!(h.lines()[4..].join("\n"));
}

#[test]
fn a_rejected_call_is_answered_by_its_disposition_even_when_not_offered() {
    let mut h = harness(vec![
        calls(&[
            ("c1", "frobnicate", "{not json"),
            ("c2", "read", &format!(r#"{{"token":"{KNOWN}"}}"#)),
        ]),
        reply("Sorry."),
    ]);
    h.say("Go.");
    let bodies = h.bodies();
    let answers: Vec<(String, Option<DenyReason>, String)> = operations(&bodies)
        .iter()
        .map(|(_, records)| {
            let (call, outcome) = answer(records);
            (
                call.args_display,
                outcome.reason,
                result(&outcome).to_owned(),
            )
        })
        .collect();
    assert_eq!(answers[0].1, Some(DenyReason::Disposition));
    assert_eq!(answers[0].2, "arguments were not valid JSON");
    assert_eq!(answers[1].1, Some(DenyReason::Disposition));
    assert_eq!(
        answers[1].2,
        "arguments contained a credential and were refused"
    );
    let output = bodies.iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output),
        _ => None,
    });
    let rejected: Vec<_> = output
        .unwrap()
        .content
        .iter()
        .filter_map(|block| match block {
            crate::record::StoredBlock::ToolUse { disposition, .. } => Some(*disposition),
            _ => None,
        })
        .collect();
    assert_eq!(
        rejected,
        [
            Disposition::NotExecutable(RejectReason::Unparsed),
            Disposition::NotExecutable(RejectReason::Credential),
        ]
    );
    // The display of a rejected call is the assembler's, never the value.
    assert!(
        answers
            .iter()
            .all(|(display, _, _)| !display.contains(KNOWN))
    );
    assert!(h.lines().iter().all(|line| !line.contains(KNOWN)));
}

#[test]
fn the_users_own_command_is_never_a_registered_tool() {
    let tools = Registry::new(["user_shell".to_owned(), "read".to_owned()]);
    assert_eq!(
        tools.not_offered("user_shell"),
        r#"No tool named "user_shell" exists; use only the tools offered in this request."#
    );
}
