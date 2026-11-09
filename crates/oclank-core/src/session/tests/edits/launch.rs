//! The launch boundary under the worktree lock and how an install ends:
//! every failure there keeps the one decision, and nothing is installed
//! without a synced intent.

use std::time::Instant;

use super::*;
use crate::tools::Stopped;

/// Runs one auto-edit of `src/lib.rs` on `writes`, then a second call, and
/// returns the records of both.
fn two_edits(writes: &Arc<Writes>) -> (Edits, Vec<RecordBody>) {
    Edits::new(
        PermissionMode::AutoEdit,
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
        ],
        Arc::clone(writes),
    )
    .turn()
}

/// The first call's records, which hold one allow decision and no intent,
/// and its outcome.
fn kept_decision(bodies: &[RecordBody]) -> ToolOutcome {
    let op = ops(bodies)[0];
    let records = op_records(bodies, op);
    let [decided] = decisions(&records)[..] else {
        panic!("expected exactly one decision: {records:?}");
    };
    assert_eq!(decided.decision, Decision::Allow);
    assert_eq!(intents(&records), Vec::<&ToolIntent>::new(), "no intent");
    outcome(bodies, op)
}

fn pre_execution(outcome: &ToolOutcome) -> (Option<String>, Option<EditClass>) {
    assert_eq!(outcome.status, ToolStatus::Error);
    let error = outcome.error.clone().unwrap();
    assert_eq!(error.class, ErrorClass::PreExecution);
    assert_eq!(result_text(outcome), error.message);
    (Some(error.message), outcome.edit.map(|edit| edit.class))
}

#[test]
fn a_busy_lock_settles_with_its_message_and_the_next_call_runs() {
    let writes = Arc::new(Writes::plain().locking(|_| Err(LockFailure::Busy)));
    let (_, bodies) = two_edits(&writes);
    let outcome = kept_decision(&bodies);
    assert_eq!(
        pre_execution(&outcome),
        (
            Some("The worktree is locked by another session; try again.".to_owned()),
            None
        )
    );
    let log = writes.log();
    assert!(!log.contains(&"revalidate".to_owned()));
    assert!(!log.contains(&"install".to_owned()));
    assert_eq!(log.iter().filter(|entry| *entry == "lock").count(), 2);
}

#[test]
fn the_lock_budget_starts_once_the_decision_is_final() {
    let slow = Duration::from_millis(80);
    let budget: Arc<Mutex<Option<Instant>>> = Arc::default();
    let seen = Arc::clone(&budget);
    let writes = Arc::new(
        Writes::plain()
            .preparing(move |call, _| {
                thread::sleep(slow);
                (spellings(call.path()), Script::Ready(change()))
            })
            .locking(move |stop| {
                *seen.lock().unwrap() = Some(stop.deadline());
                Ok(())
            }),
    );
    let before = Instant::now();
    let (_, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        writes,
    )
    .turn();
    let deadline = budget.lock().unwrap().unwrap();
    assert!(
        deadline >= before + slow + WriteTool::Edit.timeout(),
        "preparation time is not taken from the execution budget"
    );
    assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Ok);
}

#[test]
fn a_lock_failure_names_its_cause_and_a_cancel_uses_the_stopping_row() {
    let writes = Arc::new(
        Writes::plain()
            .locking(|_| Err(LockFailure::Io(std::io::ErrorKind::PermissionDenied.into()))),
    );
    let (_, bodies) = two_edits(&writes);
    assert_eq!(
        pre_execution(&kept_decision(&bodies)).0.unwrap(),
        "Could not lock the worktree to change src/lib.rs: permission denied."
    );

    let writes = Arc::new(Writes::plain().locking(|stop| {
        stop.cancel().cancel();
        Err(LockFailure::Cancelled)
    }));
    let (_, bodies) = two_edits(&writes);
    for op in ops(&bodies) {
        let outcome = outcome(&bodies, op);
        assert_eq!(
            (outcome.status, outcome.reason),
            (ToolStatus::NotExecuted, None)
        );
        assert_eq!(
            result_text(&outcome),
            "The turn ended before this call could run."
        );
    }
    kept_decision(&bodies);
    assert_eq!(writes.log(), ["prepare src/lib.rs", "lock"]);
}

#[test]
fn revalidation_catches_changes_before_the_intent() {
    let writes = Arc::new(Writes::plain().revalidating(|_| {
        Err(WriteFailure::Edit {
            class: EditClass::Stale,
            message: "src/lib.rs changed since it was last read; read it again before editing (edit class: stale).".to_owned(),
        })
    }));
    let (_, bodies) = two_edits(&writes);
    assert_eq!(
        pre_execution(&kept_decision(&bodies)),
        (
            Some("src/lib.rs changed since it was last read; read it again before editing (edit class: stale).".to_owned()),
            Some(EditClass::Stale)
        )
    );
    let log = writes.log();
    let first: Vec<&str> = log.iter().take(4).map(String::as_str).collect();
    assert_eq!(
        first,
        ["prepare src/lib.rs", "lock", "revalidate", "unlock"]
    );
}

/// A policy excluding `src/**`, sent with a command the engine handles at
/// the step that sends it, so it is published at that step.
struct Publisher {
    policy: Mutex<Option<std_mpsc::Sender<Policy>>>,
    commands: Mutex<Option<mpsc::Sender<Command>>>,
}

impl Publisher {
    fn publish(&self) {
        let policy = excluding(PermissionMode::AutoEdit, "src/**");
        if let Some(publish) = self.policy.lock().unwrap().take() {
            publish.send(policy).unwrap();
            let commands = self.commands.lock().unwrap().take().unwrap();
            commands
                .try_send(Command::Submit(submission("later")))
                .unwrap();
        }
    }
}

/// Runs one edit headless, with `writes` built around a publisher, and
/// returns what it left.
fn published(
    writes: impl FnOnce(Arc<Publisher>) -> Writes,
) -> (SimFs, Arc<Writes>, Vec<RecordBody>) {
    let (sender, commands) = mpsc::channel(64);
    let publisher = Arc::new(Publisher {
        policy: Mutex::default(),
        commands: Mutex::new(Some(sender)),
    });
    let writes = Arc::new(writes(Arc::clone(&publisher)));
    let edits = Edits::new(
        PermissionMode::AutoEdit,
        vec![
            outputs(&[edit("e", "src/lib.rs")]),
            reply("done"),
            reply("again"),
        ],
        Arc::clone(&writes),
    );
    *publisher.policy.lock().unwrap() = Some(edits.publish.clone());
    let (fs, _, bodies) = edits.run(commands);
    (fs, writes, bodies)
}

#[test]
fn a_restriction_published_while_waiting_for_the_lock_denies_at_launch() {
    let (_, writes, bodies) = published(|publisher| {
        Writes::plain().locking(move |_| {
            publisher.publish();
            Ok(())
        })
    });
    let outcome = kept_decision(&bodies);
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::Denied, Some(DenyReason::SecretExclusion))
    );
    assert_eq!(
        writes.log(),
        ["prepare src/lib.rs", "lock", "unlock"],
        "no revalidation, intent or install"
    );
}

#[test]
fn a_restriction_published_during_revalidation_is_checked_before_the_intent() {
    let (_, writes, bodies) = published(|publisher| {
        Writes::plain().revalidating(move |_| {
            publisher.publish();
            Ok(())
        })
    });
    let outcome = kept_decision(&bodies);
    assert_eq!(
        (outcome.status, outcome.reason),
        (ToolStatus::Denied, Some(DenyReason::SecretExclusion))
    );
    assert_eq!(
        writes.log(),
        ["prepare src/lib.rs", "lock", "revalidate", "unlock"]
    );
}

#[test]
fn a_restriction_published_during_a_failed_revalidation_wins_over_its_failure() {
    let (_, writes, bodies) = published(|publisher| {
        Writes::plain().revalidating(move |_| {
            publisher.publish();
            Err(WriteFailure::Edit {
                class: EditClass::Stale,
                message: "src/lib.rs changed since it was last read (edit class: stale)."
                    .to_owned(),
            })
        })
    });
    let outcome = kept_decision(&bodies);
    assert_eq!(
        (outcome.status, outcome.reason, outcome.edit),
        (ToolStatus::Denied, Some(DenyReason::SecretExclusion), None)
    );
    assert!(
        !result_text(&outcome).contains("src/lib.rs"),
        "class-only text"
    );
    assert_eq!(
        writes.log(),
        ["prepare src/lib.rs", "lock", "revalidate", "unlock"]
    );
}

#[test]
fn a_cancel_noticed_after_the_intent_installs_nothing_and_stops_the_output() {
    let writes = Arc::new(Writes::plain());
    let edits = Edits::new(
        PermissionMode::AutoEdit,
        vec![
            outputs(&[edit("e", "src/lib.rs"), edit("f", "src/main.rs")]),
            reply("done"),
        ],
        Arc::clone(&writes),
    );
    edits
        .cancel_at_intent
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (_, bodies) = edits.turn();
    let [first, second] = ops(&bodies)[..] else {
        panic!("expected two calls");
    };
    assert_eq!(intents(&op_records(&bodies, first)).len(), 1);
    let cancelled = outcome(&bodies, first);
    assert_eq!(
        (
            cancelled.status,
            cancelled.error.as_ref().map(|error| error.class)
        ),
        (ToolStatus::Cancelled, Some(ErrorClass::Cancelled))
    );
    assert_eq!(result_text(&cancelled), "Edit cancelled.");
    assert_eq!(cancelled.touched, None);
    assert_eq!(outcome(&bodies, second).status, ToolStatus::NotExecuted);
    assert_eq!(
        writes.log(),
        ["prepare src/lib.rs", "lock", "revalidate", "unlock"],
        "the lock is released and nothing is installed"
    );
}

#[test]
fn a_cancel_during_revalidation_stops_before_the_intent_whatever_it_reports() {
    let reports: [fn() -> Result<(), WriteFailure>; 2] = [
        || Ok(()),
        || {
            Err(WriteFailure::Edit {
                class: EditClass::Stale,
                message: "src/lib.rs changed (edit class: stale).".to_owned(),
            })
        },
    ];
    for report in reports {
        let writes = Arc::new(Writes::plain().revalidating(move |stop| {
            stop.cancel().cancel();
            report()
        }));
        let (_, bodies) = two_edits(&writes);
        kept_decision(&bodies);
        for op in ops(&bodies) {
            let outcome = outcome(&bodies, op);
            assert_eq!(
                (outcome.status, outcome.reason),
                (ToolStatus::NotExecuted, None)
            );
            assert_eq!(
                result_text(&outcome),
                "The turn ended before this call could run."
            );
        }
        assert_eq!(
            writes.log(),
            ["prepare src/lib.rs", "lock", "revalidate", "unlock"]
        );
    }
}

#[test]
fn an_oversized_install_message_is_bounded_and_keeps_what_was_installed() {
    let writes = Arc::new(Writes::plain().installing(|_| {
        Err(InstallFailure::Io {
            message: format!("The directory sync failed: {}", "x".repeat(MAX_LINE_BYTES)),
            installed: true,
        })
    }));
    let (_, bodies) = Edits::new(
        PermissionMode::AutoEdit,
        vec![outputs(&[edit("e", "src/lib.rs")]), reply("done")],
        writes,
    )
    .turn();
    let outcome = outcome(&bodies, ops(&bodies)[0]);
    let error = outcome.error.clone().unwrap();
    assert_eq!(error.class, ErrorClass::Io);
    assert!(error.message.len() <= 4 * 1024, "{}", error.message.len());
    assert!(error.message.starts_with("The directory sync failed: x"));
    assert_eq!(outcome.touched.map(|touched| touched.len()), Some(1));
}

#[test]
fn how_an_install_ends_is_recorded_after_the_intent() {
    let touched = Some(vec![Touched {
        path: "src/lib.rs".to_owned(),
        before: Some(ContentHash::of(b"before")),
        after: Some(ContentHash::of(b"after")),
        mode_before: Some(Mode::Regular),
        mode_after: Some(Mode::Regular),
    }]);
    let cases: Vec<(InstallFailure, ToolStatus, ErrorClass, Option<EditClass>, bool)> = vec![
        (
            InstallFailure::Stale("src/lib.rs changed before the edit could be installed; nothing was written. Read it again (edit class: stale).".to_owned()),
            ToolStatus::Error,
            ErrorClass::Execution,
            Some(EditClass::Stale),
            false,
        ),
        (
            InstallFailure::Execution("src/new exists now; nothing was written.".to_owned()),
            ToolStatus::Error,
            ErrorClass::Execution,
            None,
            false,
        ),
        (
            InstallFailure::Io {
                message: "The directory sync failed; src/lib.rs may hold the new contents.".to_owned(),
                installed: true,
            },
            ToolStatus::Error,
            ErrorClass::Io,
            None,
            true,
        ),
        (
            InstallFailure::Io {
                message: "Writing the temporary file failed; nothing was installed.".to_owned(),
                installed: false,
            },
            ToolStatus::Error,
            ErrorClass::Io,
            None,
            false,
        ),
        (
            InstallFailure::Stopped(Stopped::TimedOut, String::new()),
            ToolStatus::Timeout,
            ErrorClass::Timeout,
            None,
            false,
        ),
    ];
    for (failure, status, class, edit_class, installed) in cases {
        let failure = Mutex::new(Some(failure));
        let writes =
            Arc::new(
                Writes::plain().installing(move |_| match failure.lock().unwrap().take() {
                    Some(failure) => Err(failure),
                    None => Ok("Applied edit to src/main.rs.".to_owned()),
                }),
            );
        let (_, bodies) = two_edits(&writes);
        let op = ops(&bodies)[0];
        let records = op_records(&bodies, op);
        assert_eq!(intents(&records).len(), 1);
        let outcome = outcome(&bodies, op);
        assert_eq!(
            (outcome.status, outcome.error.map(|error| error.class)),
            (status, Some(class))
        );
        assert_eq!(outcome.edit.map(|edit| edit.class), edit_class);
        assert_eq!(
            outcome.touched,
            if installed { touched.clone() } else { None }
        );
        let second = super::outcome(&bodies, ops(&bodies)[1]);
        if status == ToolStatus::Timeout {
            assert_eq!(result_text(&super::outcome(&bodies, op)), "Edit timed out.");
            assert_eq!(
                second.status,
                ToolStatus::NotExecuted,
                "a stop ends the output"
            );
        } else {
            assert_eq!(second.status, ToolStatus::Ok, "the next call runs");
        }
    }
}
