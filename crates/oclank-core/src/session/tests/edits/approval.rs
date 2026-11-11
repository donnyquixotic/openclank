//! Ask mode: one prompt per edit bound to its intent hash, the three
//! answers, a cancel or a quit while the prompt is open, a headless session,
//! and what the user's choice to allow edits governs.

use std::time::Instant;

use super::*;
use crate::frontend::PromptAnswer;
use crate::record::{Answer, ApprovalAnswered, ApprovalRequested, ConfigSource};
use crate::session::tests::reads::resume_on;

/// Two edits under ask, answered by `front`, over one turn.
fn asked(
    writes: &Arc<Writes>,
    front: impl FnMut(&RecordBody, &mpsc::Sender<Command>) + Send + 'static,
) -> (SimFs, Arc<Mutex<Vec<Event>>>, Vec<RecordBody>) {
    Edits::new(
        PermissionMode::Ask,
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
        ],
        Arc::clone(writes),
    )
    .interactive(1, front)
}

/// A front-end answering each prompt with the next of `answers`.
fn answering(
    answers: Vec<PromptAnswer>,
) -> impl FnMut(&RecordBody, &mpsc::Sender<Command>) + Send + 'static {
    let mut answers = answers.into_iter();
    move |body, sender| {
        if let RecordBody::ApprovalRequested(requested) = body {
            let answer = answers.next().expect("a prompt nobody answers");
            sender
                .try_send(Command::Answer {
                    op: requested.op,
                    answer,
                })
                .unwrap();
        }
    }
}

fn requested<'a>(records: &[&'a RecordBody]) -> Vec<&'a ApprovalRequested> {
    records
        .iter()
        .filter_map(|body| match body {
            RecordBody::ApprovalRequested(requested) => Some(requested),
            _ => None,
        })
        .collect()
}

fn answered<'a>(records: &[&'a RecordBody]) -> Vec<&'a ApprovalAnswered> {
    records
        .iter()
        .filter_map(|body| match body {
            RecordBody::ApprovalAnswered(answered) => Some(answered),
            _ => None,
        })
        .collect()
}

fn the_decision<'a>(records: &[&'a RecordBody]) -> &'a PermissionDecided {
    let [decided] = decisions(records)[..] else {
        panic!("expected one decision: {records:?}");
    };
    decided
}

#[test]
fn ask_mode_prompts_once_and_binds_the_hash() {
    let writes = Arc::new(Writes::plain());
    let (_, events, bodies) = asked(
        &writes,
        answering(vec![PromptAnswer::Yes, PromptAnswer::Yes]),
    );
    for op in ops(&bodies) {
        let records = op_records(&bodies, op);
        let decided = the_decision(&records);
        assert_eq!(
            (decided.decision, decided.reason.as_str()),
            (Decision::Ask, "Edit-class tool asks.")
        );
        let [prompt] = requested(&records)[..] else {
            panic!("expected one prompt");
        };
        let [answer] = answered(&records)[..] else {
            panic!("expected one answer");
        };
        let [intent] = intents(&records)[..] else {
            panic!("expected one intent");
        };
        assert_eq!(
            prompt.intent_hash, intent.intent_hash,
            "bound to the intent"
        );
        assert_eq!(answer.intent_hash, intent.intent_hash);
        assert_eq!((answer.answer, answer.rule.clone()), (Answer::Yes, None));
        assert_eq!(prompt.display, change().display);
        assert_eq!(outcome(&bodies, op).status, ToolStatus::Ok);
    }
    assert_eq!(
        displays(&events),
        [],
        "the prompt shows the change, not an event"
    );
    assert_eq!(
        writes
            .log()
            .iter()
            .filter(|entry| *entry == "install")
            .count(),
        2
    );
}

#[test]
fn a_no_denies_the_one_call_and_the_turn_continues() {
    let writes = Arc::new(Writes::plain());
    let (_, _, bodies) = asked(
        &writes,
        answering(vec![PromptAnswer::No, PromptAnswer::Yes]),
    );
    let [first, second] = ops(&bodies)[..] else {
        panic!("expected two calls");
    };
    let records = op_records(&bodies, first);
    assert_eq!(answered(&records)[0].answer, Answer::No);
    assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
    let denied = outcome(&bodies, first);
    assert_eq!(
        (denied.status, denied.reason, denied.duration_ms),
        (ToolStatus::Denied, Some(DenyReason::User), 0)
    );
    assert_eq!(result_text(&denied), "The user denied this edit.");
    assert_eq!(outcome(&bodies, second).status, ToolStatus::Ok);
    assert_eq!(
        writes.log().iter().filter(|entry| *entry == "lock").count(),
        1,
        "a denied edit never takes the lock"
    );
}

#[test]
fn a_forged_or_always_answer_is_refused_and_the_prompt_stays_open() {
    let writes = Arc::new(Writes::plain());
    let mut first = true;
    let (_, _, bodies) = asked(&writes, move |body, sender| {
        if let RecordBody::ApprovalRequested(requested) = body {
            let op = requested.op;
            if first {
                first = false;
                for (op, answer) in [
                    (Seq(op.0 + 100), PromptAnswer::Yes),
                    (op, PromptAnswer::Always),
                    (op, PromptAnswer::No),
                    (op, PromptAnswer::Yes),
                ] {
                    sender.try_send(Command::Answer { op, answer }).unwrap();
                }
            } else {
                sender
                    .try_send(Command::Answer {
                        op,
                        answer: PromptAnswer::Yes,
                    })
                    .unwrap();
            }
        }
    });
    let refusals: Vec<&str> = bodies
        .iter()
        .filter_map(|body| match body {
            RecordBody::Error(error) if error.class == "answer" => Some(error.message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        refusals,
        [
            "no approval prompt is open for that operation",
            "an always answer is not offered for an edit",
            "no approval prompt is open for that operation",
        ],
        "the forged and always answers, then the second answer after the no"
    );
    let op = ops(&bodies)[0];
    let records = op_records(&bodies, op);
    assert_eq!(
        answered(&records)
            .iter()
            .map(|answer| answer.answer)
            .collect::<Vec<_>>(),
        [Answer::No],
        "the first valid answer stands and always is never written"
    );
}

#[test]
fn a_cancel_while_the_prompt_is_open_answers_no_and_stops_the_output() {
    let writes = Arc::new(Writes::plain());
    let (_, _, bodies) = asked(&writes, |body, sender| {
        if matches!(body, RecordBody::ApprovalRequested(_)) {
            sender.try_send(Command::Cancel).unwrap();
        }
    });
    let [first, second] = ops(&bodies)[..] else {
        panic!("expected two calls");
    };
    let records = op_records(&bodies, first);
    assert_eq!(answered(&records)[0].answer, Answer::No);
    let denied = outcome(&bodies, first);
    assert_eq!(
        (denied.status, denied.reason),
        (ToolStatus::Denied, Some(DenyReason::User))
    );
    assert_eq!(
        result_text(&outcome(&bodies, second)),
        "The turn ended before this call could run."
    );
    assert!(bodies.iter().any(|body| matches!(
        body,
        RecordBody::TurnFinished(finished) if finished.reason == TurnEnd::Cancelled
    )));
    assert_eq!(writes.log(), ["prepare src/lib.rs"]);
}

#[test]
fn a_quit_leaves_the_prompt_for_resume_to_expire() {
    let by_command = |body: &RecordBody, sender: &mpsc::Sender<Command>| {
        if matches!(body, RecordBody::ApprovalRequested(_)) {
            sender.try_send(Command::Quit).unwrap();
        }
    };
    quit_at_the_prompt(CancellationToken::new(), by_command);
    let quit = CancellationToken::new();
    let token = quit.clone();
    quit_at_the_prompt(quit, move |body, _| {
        if matches!(body, RecordBody::ApprovalRequested(_)) {
            token.cancel();
        }
    });
}

/// Two edits under ask whose first prompt `front` quits at, through a
/// command or through `quit`, the session's token.
fn quit_at_the_prompt(
    quit: CancellationToken,
    front: impl FnMut(&RecordBody, &mpsc::Sender<Command>) + Send + 'static,
) {
    let writes = Arc::new(Writes::plain());
    let (fs, _, bodies) = Edits::new(
        PermissionMode::Ask,
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
        ],
        Arc::clone(&writes),
    )
    .interactive_until(1, quit, front);
    let op = ops(&bodies)[0];
    let records = op_records(&bodies, op);
    assert_eq!(requested(&records).len(), 1);
    assert_eq!(answered(&records), Vec::<&ApprovalAnswered>::new());
    assert!(
        !records
            .iter()
            .any(|body| matches!(body, RecordBody::ToolOutcome(_))),
        "no outcome while the prompt is open"
    );
    assert!(matches!(bodies.last(), Some(RecordBody::Shutdown(_))));
    let from = bodies.len();
    drop(resume_on(&fs));
    let after: Vec<RecordBody> = bodies_of(&fs).into_iter().skip(from).collect();
    let expired = after.iter().find_map(|body| match body {
        RecordBody::ApprovalAnswered(answered) if answered.op == op => Some(answered.answer),
        _ => None,
    });
    assert_eq!(expired, Some(Answer::Expired));
    let settled = after.iter().find_map(|body| match body {
        RecordBody::ToolOutcome(outcome) if outcome.op == op => {
            Some((outcome.status, outcome.reason))
        }
        _ => None,
    });
    assert_eq!(
        settled,
        Some((ToolStatus::NotExecuted, Some(DenyReason::Expired)))
    );
}

#[test]
fn headless_ask_denies_edits_and_the_turn_continues() {
    let writes = Arc::new(Writes::plain());
    // The input has already ended, as a headless run's does once read.
    let (sender, commands) = mpsc::channel::<Command>(1);
    drop(sender);
    let (_, _, bodies) = Edits::new(
        PermissionMode::Ask,
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
        ],
        Arc::clone(&writes),
    )
    .run(commands);
    for op in ops(&bodies) {
        let records = op_records(&bodies, op);
        assert_eq!(requested(&records).len(), 1);
        assert_eq!(answered(&records)[0].answer, Answer::No);
        let denied = outcome(&bodies, op);
        assert_eq!(
            (denied.status, denied.reason),
            (ToolStatus::Denied, Some(DenyReason::User))
        );
        assert_eq!(
            result_text(&denied),
            "Approval required; a headless session cannot ask. Use an interactive session, or --mode auto-edit if the loaded policy permits it."
        );
    }
    assert_eq!(writes.log(), ["prepare src/lib.rs", "prepare src/main.rs"]);
}

#[test]
fn input_arriving_while_a_prompt_is_open_is_recorded_first() {
    let writes = Arc::new(Writes::plain());
    let (_, _, bodies) = asked(&writes, |body, sender| {
        if let RecordBody::ApprovalRequested(requested) = body {
            sender
                .try_send(Command::Submit(submission("meanwhile")))
                .unwrap();
            sender
                .try_send(Command::Answer {
                    op: requested.op,
                    answer: PromptAnswer::Yes,
                })
                .unwrap();
        }
    });
    let position = |found: &dyn Fn(&RecordBody) -> bool| bodies.iter().position(found).unwrap();
    let queued =
        position(&|body| matches!(body, RecordBody::UserInput(input) if input.text == "meanwhile"));
    let answer = position(&|body| matches!(body, RecordBody::ApprovalAnswered(_)));
    assert!(
        queued < answer,
        "the input was recorded while the prompt waited"
    );
}

#[test]
fn approval_wait_does_not_consume_the_execution_deadline() {
    let answered_at: Arc<Mutex<Option<Instant>>> = Arc::default();
    let seen = Arc::clone(&answered_at);
    let deadline: Arc<Mutex<Option<Instant>>> = Arc::default();
    let observed = Arc::clone(&deadline);
    let writes = Arc::new(Writes::plain().locking(move |stop| {
        *observed.lock().unwrap() = Some(stop.deadline());
        Ok(())
    }));
    let edits = Edits::new(
        PermissionMode::Ask,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    let (_, _, bodies) = edits.interactive(1, move |body, sender| {
        if let RecordBody::ApprovalRequested(requested) = body {
            thread::sleep(Duration::from_millis(50));
            *seen.lock().unwrap() = Some(Instant::now());
            sender
                .try_send(Command::Answer {
                    op: requested.op,
                    answer: PromptAnswer::Yes,
                })
                .unwrap();
        }
    });
    let answered_at = answered_at.lock().unwrap().unwrap();
    assert!(deadline.lock().unwrap().unwrap() >= answered_at + WriteTool::Edit.timeout());
    assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Ok);
}

#[test]
fn a_restriction_published_while_the_prompt_is_open_denies_at_launch() {
    let writes = Arc::new(Writes::plain());
    let edits = Edits::new(
        PermissionMode::Ask,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        Arc::clone(&writes),
    );
    let publish = edits.publish.clone();
    let (_, _, bodies) = edits.interactive(1, move |body, sender| {
        if let RecordBody::ApprovalRequested(requested) = body {
            publish
                .send(excluding(PermissionMode::Ask, "src/**"))
                .unwrap();
            sender
                .try_send(Command::Answer {
                    op: requested.op,
                    answer: PromptAnswer::Yes,
                })
                .unwrap();
        }
    });
    let op = ops(&bodies)[0];
    let records = op_records(&bodies, op);
    assert_eq!(
        the_decision(&records).decision,
        Decision::Ask,
        "one decision"
    );
    assert_eq!(answered(&records)[0].answer, Answer::Yes);
    assert_eq!(intents(&records), Vec::<&ToolIntent>::new());
    let denied = outcome(&bodies, op);
    assert_eq!(
        (denied.status, denied.reason),
        (ToolStatus::Denied, Some(DenyReason::SecretExclusion))
    );
    assert_eq!(writes.log(), ["prepare src/lib.rs", "lock", "unlock"]);
}

mod mode;
