use serde_json::json;

use super::{Activity, Shown, View};
use crate::record::{
    ApprovalRequested, Exit, RecordBody, RequestOutcome, RequestStatus, Seq, ToolCall, ToolIntent,
    ToolOutcome, ToolStatus, Usage,
};

const EDIT: &str = "edit src/lib.rs (+1 -1)\n@@ -1 +1 @@\n-old\n+new\n";

fn call(op: u64, tool: &str) -> RecordBody {
    RecordBody::ToolCall(ToolCall {
        op: Seq(op),
        call_id: format!("call-{op}"),
        tool: tool.to_owned(),
        args_display: String::new(),
    })
}

fn intent(op: u64, tool: &str, args: &serde_json::Value) -> ToolIntent {
    ToolIntent {
        op: Seq(op),
        tool: tool.to_owned(),
        args: args.as_object().cloned().unwrap_or_default(),
        sandbox: None,
    }
}

fn outcome(op: u64, status: ToolStatus, exit: Option<Exit>, result: &str) -> RecordBody {
    RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(op),
        status,
        reason: None,
        error: None,
        exit,
        duration_ms: 1,
        result: result.to_owned(),
        edit: None,
    })
}

/// What `view` shows of an edit allowed without a prompt, then of a
/// command, each ending as given.
fn edit_and_command(view: View) -> Vec<Shown> {
    let mut activity = Activity::new(view);
    let mut shown = Vec::new();
    activity.record(&call(1, "edit"));
    shown.extend(activity.change(Seq(1), EDIT));
    shown.extend(activity.record(&outcome(1, ToolStatus::Ok, None, "Wrote src/lib.rs.")));
    activity.record(&call(2, "shell"));
    shown.extend(activity.change(Seq(2), "$ cargo test"));
    shown.extend(activity.record(&outcome(
        2,
        ToolStatus::Error,
        Some(Exit::Code(101)),
        "test failed",
    )));
    shown
}

#[test]
fn minimal_shows_one_line_per_edit_and_command_and_normal_their_diff_and_output() {
    assert_eq!(
        edit_and_command(View::Minimal),
        [
            Shown::Line("edit src/lib.rs (+1 -1)".to_owned()),
            Shown::Line("$ cargo test (exit 101)".to_owned()),
        ]
    );
    let failed = Shown::Failed {
        text: "test failed".to_owned(),
        call: "$ cargo test".to_owned(),
        status: ToolStatus::Error,
    };
    assert_eq!(
        edit_and_command(View::Normal),
        [
            Shown::Display(EDIT.to_owned()),
            Shown::Display("$ cargo test".to_owned()),
            failed.clone(),
        ]
    );
    assert_eq!(
        edit_and_command(View::Verbose),
        [
            Shown::Display(EDIT.to_owned()),
            Shown::Result("Wrote src/lib.rs.".to_owned()),
            Shown::Display("$ cargo test".to_owned()),
            failed,
        ]
    );
}

#[test]
fn a_command_that_succeeded_shows_its_output_without_how_it_ended() {
    let ran = |result: &str, status, exit| {
        let mut activity = Activity::new(View::Normal);
        activity.record(&call(1, "shell"));
        activity.change(Seq(1), "$ python3 -m unittest");
        activity.record(&outcome(1, status, Some(exit), result))
    };
    assert_eq!(
        ran("Exit code 0.\n---\nOK\n", ToolStatus::Ok, Exit::Code(0)),
        Some(Shown::Result("---\nOK\n".to_owned()))
    );
    assert_eq!(
        ran("Exit code 0. No output.", ToolStatus::Ok, Exit::Code(0)),
        Some(Shown::Result("No output.".to_owned()))
    );
    let saved = "Exit code 0. The first 8 MB of the output is saved; read_output with id 1 reads any part of it.\nOK\n";
    assert_eq!(
        ran(saved, ToolStatus::Ok, Exit::Code(0)),
        Some(Shown::Result(
            "The first 8 MB of the output is saved; read_output with id 1 reads any part of it.\nOK\n"
                .to_owned()
        ))
    );
    assert_eq!(
        ran("Exit code 1.\nFAILED\n", ToolStatus::Error, Exit::Code(1)),
        Some(Shown::Failed {
            text: "Exit code 1.\nFAILED\n".to_owned(),
            call: "$ python3 -m unittest".to_owned(),
            status: ToolStatus::Error,
        })
    );
}

#[test]
fn a_call_that_fails_before_its_display_is_named_by_its_tool() {
    let mut activity = Activity::new(View::Minimal);
    activity.record(&call(1, "edit"));
    let stale =
        "README.md was not read in this session; read it before editing (edit class: stale).";
    assert_eq!(
        activity.record(&outcome(1, ToolStatus::Error, None, stale)),
        Some(Shown::Failed {
            text: stale.to_owned(),
            call: "edit".to_owned(),
            status: ToolStatus::Error,
        })
    );
    activity.record(&call(2, "shell"));
    assert_eq!(
        activity.record(&outcome(2, ToolStatus::Denied, None, "A rule denies it.")),
        Some(Shown::Failed {
            text: "A rule denies it.".to_owned(),
            call: "shell".to_owned(),
            status: ToolStatus::Denied,
        })
    );
}

#[test]
fn an_answered_approval_is_the_calls_one_record() {
    let requested = |display: &str| {
        RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(1),
            display: display.to_owned(),
            for_session: None,
            always: Vec::new(),
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        })
    };
    let answered = |view, tool, display: &str, exit, result: &str| {
        let status = match exit {
            Some(Exit::Code(0)) | None => ToolStatus::Ok,
            Some(_) => ToolStatus::Error,
        };
        let mut activity = Activity::new(view);
        activity.record(&call(1, tool));
        activity.record(&requested(display));
        activity.record(&outcome(1, status, exit, result))
    };
    for (view, shown) in [
        (View::Minimal, None),
        (View::Normal, None),
        (
            View::Verbose,
            Some(Shown::Result("Wrote src/lib.rs.".to_owned())),
        ),
    ] {
        assert_eq!(
            answered(view, "edit", EDIT, None, "Wrote src/lib.rs."),
            shown,
            "{view:?}"
        );
    }
    assert_eq!(
        answered(
            View::Minimal,
            "shell",
            "$ make",
            Some(Exit::Code(2)),
            "Exit code 2.\nno rule"
        ),
        Some(Shown::Failed {
            text: "exit 2".to_owned(),
            call: "$ make".to_owned(),
            status: ToolStatus::Error,
        })
    );
    assert_eq!(
        answered(
            View::Minimal,
            "shell",
            "$ make",
            Some(Exit::Code(0)),
            "Exit code 0. No output."
        ),
        Some(Shown::Result("exit 0".to_owned()))
    );
    assert_eq!(
        answered(View::Minimal, "shell", "$ make", None, STARTED),
        Some(Shown::Result("background".to_owned()))
    );
}

/// What starting a command in the background returns.
const STARTED: &str =
    "Started command-1 in the background. read_output with id 1 reads its output.";

#[test]
fn minimal_shows_a_command_started_in_the_background_on_one_line() {
    for (view, shown) in [
        (
            View::Minimal,
            Shown::Line("$ npm run dev (background)".to_owned()),
        ),
        (View::Normal, Shown::Result(STARTED.to_owned())),
        (View::Verbose, Shown::Result(STARTED.to_owned())),
    ] {
        let mut activity = Activity::new(view);
        activity.record(&call(1, "shell"));
        activity.change(Seq(1), "$ npm run dev");
        let started = activity.record(&outcome(1, ToolStatus::Ok, None, STARTED));
        assert_eq!(started, Some(shown), "{view:?}");
    }
}

#[test]
fn an_approval_shows_its_diff_in_every_view_and_a_failed_edit_its_error() {
    let mut activity = Activity::new(View::Minimal);
    activity.record(&call(1, "edit"));
    let requested = RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(1),
        display: EDIT.to_owned(),
        for_session: None,
        always: Vec::new(),
        outside_sandbox: false,
        reason: String::new(),
        call: 0,
    });
    assert_eq!(
        activity.record(&requested),
        Some(Shown::Display(EDIT.to_owned()))
    );
    assert_eq!(activity.change(Seq(1), EDIT), None, "shown once");
    assert_eq!(
        activity.record(&outcome(1, ToolStatus::Error, None, "disk full")),
        Some(Shown::Failed {
            text: "disk full".to_owned(),
            call: "edit src/lib.rs (+1 -1)".to_owned(),
            status: ToolStatus::Error,
        })
    );
}

#[test]
fn every_view_shows_the_todo_list_once() {
    for view in [View::Minimal, View::Normal, View::Verbose] {
        let mut activity = Activity::new(view);
        activity.record(&call(1, "todo"));
        let list = "Todo\n[ ] one";
        assert_eq!(
            activity.change(Seq(1), list),
            Some(Shown::Display(list.to_owned()))
        );
        assert_eq!(
            activity.record(&outcome(1, ToolStatus::Ok, None, list)),
            None
        );
    }
}

#[test]
fn only_verbose_shows_what_a_delegation_returned_and_every_view_its_failure() {
    let returned = |view, status| {
        let mut activity = Activity::new(view);
        activity.record(&call(1, "delegate"));
        activity.record(&outcome(1, status, None, "the answer"))
    };
    assert_eq!(returned(View::Minimal, ToolStatus::Ok), None);
    assert_eq!(returned(View::Normal, ToolStatus::Ok), None);
    assert_eq!(
        returned(View::Verbose, ToolStatus::Ok),
        Some(Shown::Result("the answer".to_owned()))
    );
    for view in [View::Minimal, View::Normal, View::Verbose] {
        assert_eq!(
            returned(view, ToolStatus::Error),
            Some(Shown::Failed {
                text: "the answer".to_owned(),
                call: "delegate".to_owned(),
                status: ToolStatus::Error,
            })
        );
    }
    let delegated = intent(
        1,
        "delegate",
        &json!({"agent": "reviewer", "task": "Check it.\nThoroughly."}),
    );
    assert_eq!(
        super::delegation(&delegated),
        Some(("reviewer", "Check it."))
    );
    assert_eq!(
        super::delegation_line("reviewer-2", "Check it."),
        "delegate reviewer-2: Check it."
    );
}

#[test]
fn verbose_names_what_each_lookup_covered_and_how_much_came_back() {
    let lookups = [
        (
            "read",
            json!({"path": "src/lib.rs"}),
            "read src/lib.rs · 2 lines",
        ),
        ("list", json!({}), "list . · 2 lines"),
        (
            "grep",
            json!({"pattern": "fn main", "path": "src"}),
            "grep fn main in src · 2 lines",
        ),
        (
            "glob",
            json!({"pattern": "**/*.rs"}),
            "glob **/*.rs in . · 2 lines",
        ),
        (
            "web_fetch",
            json!({"url": "https://example.com/"}),
            "fetch https://example.com/ · 2 lines",
        ),
    ];
    for (tool, args, line) in &lookups {
        let shown = |view| {
            let mut activity = Activity::new(view);
            activity.record(&call(1, tool));
            activity.record(&RecordBody::ToolIntent(intent(1, tool, args)));
            activity.record(&outcome(1, ToolStatus::Ok, None, "one\ntwo"))
        };
        assert_eq!(shown(View::Verbose), Some(Shown::Line((*line).to_owned())));
        assert_eq!(shown(View::Normal), None, "{tool}");
    }
    let mut activity = Activity::new(View::Verbose);
    activity.record(&call(1, "read"));
    activity.record(&RecordBody::ToolIntent(intent(
        1,
        "read",
        &json!({"path": "gone.rs"}),
    )));
    assert_eq!(
        activity.record(&outcome(1, ToolStatus::Error, None, "not found")),
        Some(Shown::Failed {
            text: "read gone.rs: not found".to_owned(),
            call: "read gone.rs".to_owned(),
            status: ToolStatus::Error,
        })
    );
}

#[test]
fn verbose_shows_each_requests_tokens_and_cost() {
    let request = |cost: Option<&str>| {
        RecordBody::RequestOutcome(RequestOutcome {
            op: Seq(1),
            attempt: 1,
            status: RequestStatus::Completed,
            error: None,
            usage: Usage {
                input: 120,
                output: 20,
                cache_read: 900,
                cache_write: 0,
            },
            cost_usd: cost.and_then(|cost| cost.parse().ok()),
            stop_reason: None,
        })
    };
    let mut verbose = Activity::new(View::Verbose);
    assert_eq!(
        verbose.record(&request(Some("0.0012"))),
        Some(Shown::Line(
            "request: 120 input, 20 output, 900 read from cache, 0 written to cache tokens, $0.0012"
                .to_owned()
        ))
    );
    assert!(matches!(
        verbose.record(&request(None)),
        Some(Shown::Line(line)) if line.ends_with("tokens, price unknown")
    ));
    assert_eq!(
        Activity::new(View::Normal).record(&request(Some("0.0012"))),
        None
    );
}

#[test]
fn a_view_is_spelled_in_lowercase() {
    let view: View = serde_json::from_str("\"verbose\"").unwrap_or_default();
    assert_eq!(view, View::Verbose);
    assert_eq!(View::default(), View::Normal);
}

#[test]
fn every_view_says_which_lookup_or_fetch_was_refused() {
    for (tool, display) in [
        ("web_fetch", "Fetch https://example.com/"),
        ("read", "Read /etc/hosts"),
    ] {
        for view in [View::Minimal, View::Normal, View::Verbose] {
            let mut activity = Activity::new(view);
            activity.record(&call(1, tool));
            let requested = RecordBody::ApprovalRequested(ApprovalRequested {
                op: Seq(1),
                display: display.to_owned(),
                for_session: None,
                always: Vec::new(),
                outside_sandbox: false,
                reason: String::new(),
                call: 0,
            });
            assert_eq!(activity.record(&requested), None, "{tool} in {view:?}");
            assert_eq!(
                activity.record(&outcome(1, ToolStatus::Denied, None, "Approval required.")),
                Some(Shown::Failed {
                    text: format!("{display}: Approval required."),
                    call: (*display).to_owned(),
                    status: ToolStatus::Denied,
                }),
                "{tool} in {view:?}"
            );
        }
    }
}

#[test]
fn a_hook_shows_when_it_refuses_and_every_run_in_verbose() {
    use crate::record::{HookRan, HookResult};
    let ran = |result| HookRan {
        op: Some(Seq(4)),
        event: "PostToolUse".to_owned(),
        command: "fmt.sh".to_owned(),
        result,
        duration_ms: 9,
    };
    let quiet = ran(HookResult::Nothing);
    let added = ran(HookResult::Added {
        text: "formatted".to_owned(),
    });
    let refused = ran(HookResult::Refused {
        reason: "no".to_owned(),
    });
    let failed = ran(HookResult::Failed {
        why: "exited 2".to_owned(),
    });
    assert_eq!(super::hook_line(&quiet, View::Normal), None);
    assert_eq!(super::hook_line(&added, View::Normal), None);
    assert_eq!(
        super::hook_line(&refused, View::Normal).as_deref(),
        Some("hook `fmt.sh` refused it: no")
    );
    assert_eq!(
        super::hook_line(&failed, View::Normal).as_deref(),
        Some("hook `fmt.sh` failed: exited 2")
    );
    assert_eq!(
        super::hook_line(&quiet, View::Verbose).as_deref(),
        Some("PostToolUse hook `fmt.sh` ran in 9 ms")
    );
    assert_eq!(
        super::hook_line(&added, View::Verbose).as_deref(),
        Some("PostToolUse hook `fmt.sh` added: formatted")
    );
}

#[test]
fn normal_shows_of_an_edits_result_only_that_the_file_had_other_changes() {
    let changed = "Wrote src/lib.rs (9 bytes). The file had other changes since it was last read; the edit applied because old_string still matched once.";
    let shown = |view| {
        let mut activity = Activity::new(view);
        activity.record(&call(1, "edit"));
        activity.change(Seq(1), EDIT);
        activity.record(&outcome(1, ToolStatus::Ok, None, changed))
    };
    assert_eq!(
        shown(View::Normal),
        Some(Shown::Result(
            "The file had other changes since it was last read; the edit applied because old_string still matched once.".to_owned()
        ))
    );
    assert_eq!(
        shown(View::Verbose),
        Some(Shown::Result(changed.to_owned()))
    );
}

#[test]
fn normal_shows_the_result_of_an_edit_whose_display_it_never_saw() {
    // A resumed session's records hold no display of a call that ran
    // without asking, so its result is all that names the file.
    let mut activity = Activity::new(View::Normal);
    activity.record(&call(1, "edit"));
    assert_eq!(
        activity.record(&outcome(
            1,
            ToolStatus::Ok,
            None,
            "Wrote src/lib.rs (9 bytes)."
        )),
        Some(Shown::Result("Wrote src/lib.rs (9 bytes).".to_owned()))
    );
}
