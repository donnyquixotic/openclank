//! Ordinary script calls retain original records while text always takes fresh consent.

use super::*;
use crate::record::ErrorClass;

const TEXT: &str = r#"{"script":"native; native","timeout_s":5}"#;

#[test]
fn ordinary_text_asks_for_each_call_and_records_original_source_in_both_modes() {
    for mode in [PermissionMode::Ask, PermissionMode::AutoEdit] {
        let (records, spawned, provider) = ordinary_args(
            mode,
            Ending::Interactive,
            vec![PromptAnswer::Yes; 2],
            0,
            TEXT,
        );
        assert_eq!(spawned, 2);
        assert_eq!(provider.requests().len(), 2);
        for request in provider.requests() {
            let spec = request
                .tools
                .iter()
                .find(|tool| tool.name == "shell")
                .unwrap();
            assert!(spec.parameters["properties"].get("script").is_some());
        }
        assert_eq!(records.iter().filter(|record| matches!(record, RecordBody::PermissionDecided(decision) if decision.decision == Decision::Ask && decision.rule == Some(None))).count(), 2);
        let expected: JsonObject = serde_json::from_str(TEXT).unwrap();
        for intent in records.iter().filter_map(|record| {
            if let RecordBody::ToolIntent(intent) = record {
                Some(intent)
            } else {
                None
            }
        }) {
            assert_eq!(intent.args, Spill::Inline(expected.clone()));
            assert_eq!(
                intent.intent_hash,
                admit::intent_hash("shell", &expected, "/work/proj", None, &[])
            );
            assert!(records.iter().any(|record| matches!(record, RecordBody::ApprovalAnswered(answer) if answer.op == intent.op && answer.answer == Answer::Yes && answer.intent_hash == intent.intent_hash && answer.rule.is_none())));
        }
        for record in &records {
            if let RecordBody::ApprovalRequested(prompt) = record {
                assert!(prompt.display.contains("shell script: \"native; native\""));
                assert!(prompt.display.contains("Always is unavailable"));
                assert!(prompt.display.contains("shell interpreter: lookup"));
                assert!(prompt.display.contains("in: \"/work/proj\""));
            }
        }
    }
}

#[test]
fn ordinary_text_no_cancel_and_headless_never_sync_intent_or_spawn() {
    for (ending, answers) in [
        (
            Ending::Interactive,
            vec![Response::Answer(PromptAnswer::No); 2],
        ),
        (Ending::Interactive, vec![Response::Cancel]),
        (Ending::Exec, vec![]),
    ] {
        let (records, spawned, _) =
            ordinary_responses(PermissionMode::Ask, ending, answers, 0, TEXT, &[]);
        assert_eq!(spawned, 0);
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
        )));
        assert!(records.iter().any(|record| matches!(record, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Denied)));
        assert!(!records.iter().any(|record| matches!(record, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Always)));
    }
}

#[test]
fn literal_script_conversion_preserves_args_and_live_same_sequence_deny_still_wins() {
    let source = r#"{"script":"'native'","timeout_s":5}"#;
    let (records, spawned, _) = ordinary_args(
        PermissionMode::Ask,
        Ending::Interactive,
        vec![PromptAnswer::Yes; 2],
        0,
        source,
    );
    assert_eq!(spawned, 2);
    assert!(records.iter().any(|record| matches!(record, RecordBody::ApprovalRequested(prompt) if prompt.display.contains("shell: \"native\"") && !prompt.display.contains("shell script:"))));
    assert!(
        records
            .iter()
            .filter_map(|record| if let RecordBody::ToolIntent(intent) = record {
                Some(intent)
            } else {
                None
            })
            .all(|intent| intent.args == Spill::Inline(serde_json::from_str(source).unwrap()))
    );
    let (records, spawned, _) = ordinary_responses(
        PermissionMode::Ask,
        Ending::Interactive,
        vec![Response::ReloadThenYes, Response::Answer(PromptAnswer::No)],
        0,
        TEXT,
        &[],
    );
    assert_eq!(spawned, 0);
    assert!(!records.iter().any(|record| matches!(
        record,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
    )));
    assert!(records.iter().any(|record| matches!(record, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Denied)));
}

#[test]
fn unsupported_scripts_return_specific_guidance_before_consent_or_intent() {
    for (source, detail) in [
        ("native <<END\nx\nEND", "here-document"),
        ("native `native`", "backtick"),
        ("native {a,b}", "brace"),
        ("native \"${VALUE:-word}\"", "parameter"),
    ] {
        let args = serde_json::json!({"script":source,"timeout_s":5}).to_string();
        let (records, spawned, _) =
            ordinary_args(PermissionMode::Ask, Ending::Interactive, vec![], 0, &args);
        assert_eq!(spawned, 0);
        assert!(!records.iter().any(|record| matches!(
            record,
            RecordBody::ApprovalRequested(_)
                | RecordBody::ToolIntent(_)
                | RecordBody::ProcessStarted(_)
        )));
        assert!(records.iter().any(|record| matches!(record, RecordBody::ToolOutcome(outcome) if outcome.status == ToolStatus::Error && outcome.error.as_ref().is_some_and(|error| error.class == ErrorClass::PreExecution && error.message.contains(detail) && error.message.contains("use argv")))));
    }
}

#[test]
fn text_has_no_always() {
    let (records, spawned, _) = ordinary_args(
        PermissionMode::Ask,
        Ending::Interactive,
        vec![PromptAnswer::Always, PromptAnswer::Yes, PromptAnswer::No],
        0,
        TEXT,
    );
    assert_eq!(spawned, 1);
    assert!(!records.iter().any(|record| matches!(record, RecordBody::ApprovalAnswered(answer) if answer.answer == Answer::Always || answer.rule.is_some())));
}
