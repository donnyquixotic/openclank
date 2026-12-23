use openclank_core::frontend::{Event, EventKind, View};
use openclank_core::record::{
    Answer, ApprovalAnswered, ApprovalRequested, Op, ToolCall, ToolIntent, ToolOutcome, ToolStatus,
};
use serde_json::{Value, json};

use super::*;
use crate::testing::{event, texts};

const VIEWS: [View; 3] = [View::Minimal, View::Normal, View::Verbose];

/// A call, what it shows before it runs, and how it ends.
struct Called {
    tool: &'static str,
    args: Value,
    display: String,
    status: ToolStatus,
    exit: Option<i32>,
    result: &'static str,
}

impl Called {
    /// Its records as op `op`, `shown` standing where the engine shows it.
    fn events(&self, op: Op, shown: Vec<Event>) -> Vec<Event> {
        let called = record(RecordBody::ToolCall(ToolCall {
            op,
            call_id: "c".to_owned(),
            tool: self.tool.to_owned(),
            args_display: String::new(),
        }));
        let intent = record(RecordBody::ToolIntent(ToolIntent {
            op,
            tool: self.tool.to_owned(),
            args: self.args.as_object().cloned().unwrap(),
            sandbox: None,
        }));
        let ended = record(RecordBody::ToolOutcome(ToolOutcome {
            op,
            status: self.status,
            reason: None,
            error: None,
            exit: self.exit.map(Exit::Code),
            duration_ms: 0,
            result: self.result.to_owned(),
            edit: None,
        }));
        // The list is shown once its call is recorded, any other call before.
        let middle = if self.tool == "todo" {
            [vec![intent], shown].concat()
        } else {
            [shown, vec![intent]].concat()
        };
        [vec![called], middle, vec![ended]].concat()
    }

    /// Its events when it's allowed without a prompt.
    fn allowed(&self, op: Op) -> Vec<Event> {
        let display = self.display.clone();
        self.events(op, vec![event(EventKind::Change { op, display })])
    }

    /// Its events when you're asked and say yes.
    fn approved(&self, op: Op) -> Vec<Event> {
        let requested = ApprovalRequested {
            op,
            display: self.display.clone(),
            for_session: None,
            always: Vec::new(),
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        };
        let answered = ApprovalAnswered {
            op,
            answer: Answer::Yes,
            always: Vec::new(),
        };
        self.events(
            op,
            vec![
                record(RecordBody::ApprovalRequested(requested)),
                record(RecordBody::ApprovalAnswered(answered)),
            ],
        )
    }
}

fn command(command: &str, display: impl Into<String>, exit: i32, result: &'static str) -> Called {
    Called {
        tool: "shell",
        args: json!({ "command": command }),
        display: display.into(),
        status: if exit == 0 {
            ToolStatus::Ok
        } else {
            ToolStatus::Error
        },
        exit: Some(exit),
        result,
    }
}

fn change(
    tool: &'static str,
    args: Value,
    display: impl Into<String>,
    result: &'static str,
) -> Called {
    Called {
        tool,
        args,
        display: display.into(),
        status: ToolStatus::Ok,
        exit: None,
        result,
    }
}

fn edit() -> Called {
    change(
        "edit",
        json!({ "path": "a.rs", "old_string": "x", "new_string": "y" }),
        "edit a.rs (+1 -1)\n@@ -1 +1 @@\n-x\n+y\n",
        "Edited a.rs.",
    )
}

fn write() -> Called {
    change(
        "write",
        json!({ "path": "b.rs", "content": "z\n" }),
        "write b.rs (new file, 1 line)\n@@ -0,0 +1 @@\n+z\n",
        "Wrote b.rs.",
    )
}

/// The session of `events` at `view` as it ran, and resumed from its
/// records alone.
fn live_and_resumed(view: View, events: &[Event]) -> [App; 2] {
    let mut live = app().with_view(view);
    for event in events {
        live.apply(event);
    }
    let records: Vec<Record> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Record(appended) => Some(appended.record.clone()),
            _ => None,
        })
        .collect();
    let mut resumed = app().with_view(view);
    resumed.history(&records);
    [live, resumed]
}

/// The conversation's rows.
fn shown(app: &App) -> Vec<String> {
    texts(&app.transcript.units().concat(), 80)
}

#[test]
fn a_resumed_session_shows_its_commands_and_todo_list_as_they_were_shown() {
    let calls = [
        command("echo hi", "$ echo hi", 0, "Exit code 0.\nhi\n"),
        command(
            "seq 9",
            "$ seq 9",
            0,
            "Exit code 0.\n1\n2\n3\n4\n5\n6\n7\n8\n9\n",
        ),
        command("false", "$ false", 1, "Exit code 1."),
        command(
            "printf x &&\n  echo y",
            "$ printf x &&\n  echo y",
            0,
            "Exit code 0.\nxy\n",
        ),
        change(
            "todo",
            json!({ "items": [
                { "text": "Look", "status": "done" },
                { "text": "Fix", "status": "in_progress" },
            ] }),
            "Todo\n[x] Look\n[~] Fix",
            "Todo\n[x] Look\n[~] Fix",
        ),
    ];
    let events: Vec<Event> = (10..)
        .zip(&calls)
        .flat_map(|(op, call)| call.allowed(Seq(op)))
        .collect();
    for view in VIEWS {
        let [mut live, mut resumed] = live_and_resumed(view, &events);
        assert_eq!(shown(&resumed), shown(&live), "{view:?}");
        live.key(ctrl('o'));
        resumed.key(ctrl('o'));
        assert_eq!(shown(&resumed), shown(&live), "{view:?}");
        let whole = shown(&live).join("\n");
        for said in [
            "$ echo hi",
            "$ seq 9",
            "$ false",
            "$ printf x &&",
            "Look",
            "Fix",
        ] {
            assert!(whole.contains(said), "{view:?}: {whole}");
        }
    }
}

#[test]
fn a_resumed_session_cuts_a_long_command_where_it_was_cut() {
    let echo = "echo 0123456789 0123456789\n";
    let calls = [
        command(
            &echo.repeat(900),
            format!("$ {}[… 296 more lines not shown]", echo.repeat(604)),
            0,
            "Exit code 0.\nhi\n",
        ),
        command(
            &"x".repeat(20_000),
            "[… 1 more line not shown]",
            0,
            "Exit code 0.\nhi\n",
        ),
    ];
    let events: Vec<Event> = (10..)
        .zip(&calls)
        .flat_map(|(op, call)| call.allowed(Seq(op)))
        .collect();
    for view in VIEWS {
        let [live, resumed] = live_and_resumed(view, &events).map(|app| shown(&app));
        assert_eq!(resumed, live, "{view:?}");
    }
}

#[test]
fn a_resumed_session_shows_an_edit_and_a_write_without_their_counts_and_diff() {
    let events = [edit().allowed(Seq(10)), write().allowed(Seq(11))].concat();
    for (view, expected) in [
        (View::Minimal, vec!["● edit a.rs", "● write b.rs"]),
        (View::Normal, vec!["● edit a.rs", "● write b.rs"]),
        (
            View::Verbose,
            vec![
                "● edit a.rs",
                "  └ Edited a.rs.",
                "● write b.rs",
                "  └ Wrote b.rs.",
            ],
        ),
    ] {
        let [mut live, mut resumed] = live_and_resumed(view, &events).map(|app| shown(&app));
        resumed.retain(|row| !row.is_empty());
        assert_eq!(resumed, expected, "{view:?}");
        // The rest is what the live session showed.
        live.retain(|row| !row.is_empty() && !row.starts_with("    "));
        let live: Vec<_> = live
            .iter()
            .map(|row| row.split(" (").next().unwrap())
            .collect();
        assert_eq!(live, expected, "{view:?}");
    }
}

#[test]
fn a_resumed_session_shows_approved_calls_once_with_all_you_were_shown() {
    let calls = [
        command("echo hi", "$ echo hi", 0, "Exit code 0.\nhi\n"),
        edit(),
        write(),
        change(
            "edit",
            json!({ "path": "c.rs", "old_string": "", "new_string": "" }),
            format!("edit c.rs (+90 -0)\n@@ -1 +1,90 @@\n{}", "+z\n".repeat(90)),
            "Edited c.rs.",
        ),
        change(
            "web_fetch",
            json!({ "url": "https://example.com/a" }),
            "Fetch https://example.com/a",
            "A page.",
        ),
        Called {
            status: ToolStatus::Error,
            ..change(
                "web_fetch",
                json!({ "url": "https://example.com/b" }),
                "Fetch https://example.com/b",
                "The host can't be reached.",
            )
        },
    ];
    let events: Vec<Event> = (10..)
        .zip(&calls)
        .flat_map(|(op, call)| call.approved(Seq(op)))
        .collect();
    for view in VIEWS {
        let [live, resumed] = live_and_resumed(view, &events).map(|app| shown(&app));
        assert!(
            live.contains(&"● edit a.rs (+1 -1)".to_owned()),
            "{live:#?}"
        );
        assert!(
            live.contains(&"● Fetch https://example.com/a".to_owned()),
            "{live:#?}"
        );
        assert_eq!(resumed, live, "{view:?}");
    }
}
