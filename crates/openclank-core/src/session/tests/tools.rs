//! A turn offers no tool, so every call is answered and none is evaluated.

use super::*;
use crate::provider::{Disposition, RejectReason};
use crate::record::{DenyReason, Op, ToolCall, ToolOutcome, ToolStatus};

#[test]
fn recorded_exclusions_do_not_enable_tools_in_the_empty_offering_path() {
    let store = Store::new();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[
            ("r", "read", r#"{"path":"private/data"}"#),
            ("l", "list", "{}"),
            ("g", "grep", "{}"),
            ("o", "read_output", "{}"),
        ]),
        reply("done"),
    ]));
    let setup = setup(Arc::clone(&provider), &PLAIN);
    let mut session = Session::start(writer(&store), setup, Box::new(|_| {})).unwrap();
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
    let records = records_of(&store);
    assert_eq!(Conversation::of(&records).unwrap().open_calls, []);
    let bodies: Vec<RecordBody> = records.into_iter().map(|record| record.body).collect();
    let calls = operations(&bodies);
    assert_eq!(calls.len(), 4);
    for (_, records) in calls {
        let (_, outcome) = answer(&records);
        assert_eq!(outcome.reason, Some(DenyReason::NotOffered));
    }
    assert!(
        !bodies
            .iter()
            .any(|body| matches!(body, RecordBody::ToolIntent(_)))
    );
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
        &PLAIN,
    );
    let finished = h.say("Look around.");
    assert_eq!(finished.reason, TurnEnd::Completed);
    assert_eq!(finished.steps, 2);

    let bodies = h.bodies();
    assert!(!bodies.iter().any(|body| matches!(
        body,
        RecordBody::ApprovalRequested(_)
            | RecordBody::ApprovalAnswered(_)
            | RecordBody::ToolIntent(_)
    )));
    let expected = [
        (
            "c1",
            "read",
            r#"No tool named "read" exists; use only the tools offered in this request."#,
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
    for ((op, records), (id, name, text)) in operations.iter().zip(expected) {
        let (call, outcome) = answer(records);
        assert_eq!(call.op, *op);
        assert_eq!(call.call_id, id);
        assert_eq!(call.tool, name);
        assert_eq!(call.args_display, "");
        assert_eq!(outcome.status, ToolStatus::NotExecuted);
        assert_eq!(outcome.reason, Some(DenyReason::NotOffered));
        assert_eq!(outcome.duration_ms, 0);
        assert_eq!(outcome.result.as_str(), text);
        assert!(outcome.error.is_none());
    }

    let messages = &h.provider.requests()[1].messages;
    assert_model_sees_each_call_once(messages, &expected);
    assert_eq!(h.conversation().messages[..messages.len()], messages[..]);
    insta::assert_snapshot!(stable(&h.lines()[3..]));
}

#[test]
fn a_rejected_call_is_answered_by_its_disposition_even_when_not_offered() {
    let mut h = harness(vec![
        calls(&[("c1", "frobnicate", "{not json")]),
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
                outcome.result.as_str().to_owned(),
            )
        })
        .collect();
    assert_eq!(answers[0].1, Some(DenyReason::Rejected));
    assert_eq!(answers[0].2, "arguments were not valid JSON");
    let output = bodies.iter().find_map(|body| match body {
        RecordBody::ModelOutput(output) => Some(output),
        _ => None,
    });
    let rejected: Vec<_> = output
        .unwrap()
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolUse { disposition, .. } => Some(*disposition),
            _ => None,
        })
        .collect();
    assert_eq!(
        rejected,
        [Disposition::NotExecutable(RejectReason::Unparsed)]
    );
}

#[test]
fn a_request_cuts_each_tool_result_to_a_quarter_of_the_window() {
    use crate::provider::{Cache, Capabilities, Reasoning};
    let h = harness(vec![reply("done")]);
    let long = "x".repeat(20_000);
    let messages = vec![Message {
        role: MessageRole::Tool,
        content: vec![ContentBlock::ToolResult {
            tool_use_id: "a".to_owned(),
            text: long,
            is_error: false,
        }],
    }];
    let caps = |max_context| Capabilities {
        tools: true,
        images: false,
        reasoning: Reasoning::None,
        cache: Cache::Automatic,
        max_context,
        max_output: 1_000,
    };
    let sent = |max_context| {
        let request = h
            .session
            .request(messages.clone(), &caps(max_context), Seq(1));
        match &request.messages[0].content[0] {
            ContentBlock::ToolResult { text, .. } => text.len(),
            other => panic!("{other:?}"),
        }
    };
    assert!(sent(8_000) <= 6_000, "a small window cuts it");
    assert_eq!(sent(128_000), 20_000, "a large one leaves it whole");
}
