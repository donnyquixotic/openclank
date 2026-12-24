//! What the minimal view keeps on screen of a session: the todo list and the
//! replies that only say agents are at work go to Ctrl+O, and one-line rows
//! touch.

use std::time::Instant;

use insta::assert_snapshot;
use openclank_core::frontend::{Event, EventKind, View};
use openclank_core::provider::ContentBlock;
use openclank_core::record::{
    Answer, ApprovalAnswered, ApprovalRequested, Delegated, Exit, ModelOutput, PermissionMode,
    Spending, ToolCall, ToolIntent, ToolOutcome, ToolStatus, TurnEnd, TurnFinished, TurnStarted,
    Usage,
};
use serde_json::json;

use super::delegation::{
    CHILD, PARENT, SECOND, args, asking, finished_report, id, in_session, requested, tasked,
};
use super::tasks::written;
use super::*;
use crate::testing::event;
use crate::testing::{texts, todo, turn_body};

const THIRD: &str = "019a6d0e-7c00-7000-8000-0000000000c5";

/// The session's events at a second, in order.
type Timeline = Vec<(u64, Vec<Event>)>;

fn asked(text: &str) -> Event {
    in_session(
        PARENT,
        RecordBody::UserInput(UserInput {
            text: text.to_owned(),
            source: InputSource::Tui,
            state: InputState::Immediate,
        }),
    )
}

/// A turn starting on what you sent, in `mode`.
fn turn(mode: PermissionMode) -> Event {
    let RecordBody::TurnStarted(started) = turn_body() else {
        unreachable!()
    };
    in_session(
        PARENT,
        RecordBody::TurnStarted(TurnStarted {
            inputs: vec![Seq(1)],
            mode,
            ..started
        }),
    )
}

/// A turn starting on an agent's report.
fn report_turn() -> Event {
    in_session(PARENT, turn_body())
}

fn ended(reason: TurnEnd, usd: &str) -> Event {
    in_session(
        PARENT,
        RecordBody::TurnFinished(TurnFinished {
            turn: 1,
            reason,
            steps: 1,
            usage: Usage::default(),
            cost_usd: Spending {
                usd: usd.parse().unwrap(),
                ..Spending::default()
            },
        }),
    )
}

/// A reply streamed a line at a time as op `op`, then its record.
fn reply(op: u64, text: &str) -> Vec<Event> {
    let deltas = text.split_inclusive('\n').map(|line| Event {
        session: id(PARENT),
        kind: EventKind::TextDelta {
            op: Seq(op),
            attempt: 1,
            text: line.to_owned(),
        },
    });
    let output = in_session(
        PARENT,
        RecordBody::ModelOutput(ModelOutput {
            op: Seq(op),
            attempt: 1,
            content: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
            partial: false,
            truncated_output: false,
        }),
    );
    deltas.chain([output]).collect()
}

/// The call `op` to `tool` with `arguments`.
fn call(op: u64, tool: &str, arguments: &serde_json::Value) -> [Event; 2] {
    [
        in_session(
            PARENT,
            RecordBody::ToolCall(ToolCall {
                op: Seq(op),
                call_id: op.to_string(),
                tool: tool.to_owned(),
                args_display: String::new(),
            }),
        ),
        in_session(
            PARENT,
            RecordBody::ToolIntent(ToolIntent {
                op: Seq(op),
                tool: tool.to_owned(),
                args: args(arguments),
                sandbox: None,
            }),
        ),
    ]
}

fn outcome(op: u64, exit: Option<Exit>) -> Event {
    in_session(
        PARENT,
        RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(op),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit,
            duration_ms: 0,
            result: String::new(),
            edit: None,
        }),
    )
}

/// The session starting `child` as `label` on `task`.
fn delegated(op: u64, child: &str, label: &str, task: &str) -> Vec<Event> {
    let agent = label.split('-').next().unwrap();
    let mut events = Vec::from(call(
        op,
        "delegate",
        &json!({ "agent": agent, "task": task }),
    ));
    events.push(in_session(
        PARENT,
        RecordBody::Delegated(Delegated {
            op: Seq(op),
            child: id(child),
            agent: agent.to_owned(),
            label: label.to_owned(),
        }),
    ));
    events.push(outcome(op, None));
    events.push(tasked(child, task));
    events
}

/// What `child` did, a request of a cent, then its report as `label`.
fn reported(child: &str, label: &str) -> Vec<Event> {
    let mut events = Vec::from(requested(child, "vendor/model", 4));
    events.push(finished_report(child, label));
    events
}

const STARTED: &str = "I started all three agents:\n\n- worker-1 sleeps 60 seconds, then prints \"awake\"\n- worker-2 adds a line to the README\n- explorer-1 counts the lines in src/\n";
const FIRST_BACK: &str =
    "explorer-1 is back: src/ has 1,204 lines. The other two are still running.";
const SECOND_BACK: &str = "worker-2 added one line to README.md. Still waiting on worker-1.";
const ALL_BACK: &str = "All three are done: worker-1 printed \"awake\", worker-2 added a line to README.md, src/ has 1,204 lines.";

/// Three agents started in one turn, each reporting on its own.
fn three_agents() -> Timeline {
    vec![
        (
            0,
            [
                vec![
                    asked(
                        "Start three agents: sleep 60 s and print \"awake\"; add a line to the README; count the lines in src/.",
                    ),
                    turn(PermissionMode::Allow),
                ],
                delegated(
                    5,
                    CHILD,
                    "worker-1",
                    "Sleep 60 seconds, then print \"awake\".",
                ),
                delegated(6, SECOND, "worker-2", "Add a line to the README."),
                delegated(7, THIRD, "explorer-1", "Count the lines in src/."),
                reply(8, STARTED),
            ]
            .concat(),
        ),
        (5, vec![ended(TurnEnd::Completed, "0.0078")]),
        (6, reported(THIRD, "explorer-1")),
        (6, [vec![report_turn()], reply(10, FIRST_BACK)].concat()),
        (8, vec![ended(TurnEnd::Completed, "0.0031")]),
        (11, reported(SECOND, "worker-2")),
        (11, [vec![report_turn()], reply(12, SECOND_BACK)].concat()),
        (13, vec![ended(TurnEnd::Completed, "0.0031")]),
        (64, reported(CHILD, "worker-1")),
        (64, [vec![report_turn()], reply(14, ALL_BACK)].concat()),
        (68, vec![ended(TurnEnd::Completed, "0.0102")]),
    ]
}

/// A turn that asks before the command it runs.
fn asking_first() -> Timeline {
    vec![
        (0, vec![asked("Is it clean?"), turn(PermissionMode::Ask)]),
        (0, reply(2, "I'll look at what changed first.")),
        (1, question()),
        (2, vec![outcome(3, Some(Exit::Code(0)))]),
        (2, reply(4, "It's clean.")),
        (3, vec![ended(TurnEnd::Completed, "0.01")]),
    ]
}

/// A command asked about as op 3, and allowed.
fn question() -> Vec<Event> {
    let [called, intent] = call(3, "shell", &json!({ "command": "git status" }));
    vec![
        called,
        in_session(
            PARENT,
            RecordBody::ApprovalRequested(ApprovalRequested {
                op: Seq(3),
                display: "$ git status".to_owned(),
                for_session: None,
                always: Vec::new(),
                outside_sandbox: false,
                reason: String::new(),
                call: 0,
            }),
        ),
        in_session(
            PARENT,
            RecordBody::ApprovalAnswered(ApprovalAnswered {
                op: Seq(3),
                answer: Answer::Yes,
                always: Vec::new(),
            }),
        ),
        intent,
    ]
}

/// Every event of `timeline` with the second it's written at.
fn events(timeline: &Timeline) -> impl Iterator<Item = Event> {
    timeline
        .iter()
        .flat_map(|(seconds, events)| events.iter().map(|event| written(*seconds, event.clone())))
}

/// The conversation's rows now: those finished, then those still changing.
fn conversation(app: &App) -> Vec<String> {
    texts(&app.transcript.units().concat(), 80)
}

/// Whether every row `before` is still there `now`, in order, a
/// delegation's by the time it's named.
fn kept(before: &[String], now: &[String]) -> bool {
    let delegation = |row: &str| row.starts_with("● delegate ");
    let mut now = now.iter();
    before
        .iter()
        .all(|old| now.any(|new| old == new || (delegation(old) && delegation(new))))
}

/// `timeline` taken in live at `view`, asserting after each event that no
/// row drawn before it went.
fn live(view: View, timeline: &Timeline) -> App {
    let mut app = app().with_view(view);
    let mut before = Vec::new();
    for event in events(timeline) {
        app.apply(&event);
        let now = conversation(&app);
        assert!(kept(&before, &now), "{before:#?}\nthen {now:#?}");
        before = now;
    }
    app
}

/// `timeline` resumed at `view` from its records alone.
fn resumed(view: View, timeline: &Timeline) -> App {
    let records: Vec<Record> = events(timeline)
        .filter_map(|event| match event.kind {
            EventKind::Record(appended) => Some(appended.record),
            _ => None,
        })
        .collect();
    let mut app = app().with_view(view);
    app.history(&records);
    app
}

#[test]
fn three_agents_leave_what_was_done_and_the_answer() {
    let mut app = live(View::Minimal, &three_agents());
    assert_snapshot!("three_agents_minimal", conversation(&app).join("\n"));
    app.key(ctrl('o'));
    assert_snapshot!("three_agents_minimal_whole", conversation(&app).join("\n"));
    let normal = live(View::Normal, &three_agents());
    assert_snapshot!("three_agents_normal", conversation(&normal).join("\n"));
}

#[test]
fn a_turn_that_asks_keeps_the_reply_before_the_question() {
    let app = live(View::Minimal, &asking_first());
    assert_snapshot!("asking_minimal", conversation(&app).join("\n"));
    let normal = live(View::Normal, &asking_first());
    assert_snapshot!("asking_normal", conversation(&normal).join("\n"));
}

#[test]
fn a_resumed_session_folds_what_it_folded_live() {
    for timeline in [three_agents(), asking_first()] {
        for view in [View::Minimal, View::Normal] {
            let (mut live, mut resumed) = (live(view, &timeline), resumed(view, &timeline));
            assert_eq!(conversation(&resumed), conversation(&live), "{view:?}");
            live.key(ctrl('o'));
            resumed.key(ctrl('o'));
            assert_eq!(conversation(&resumed), conversation(&live), "{view:?}");
        }
    }
}

/// A turn that starts an agent, then what follows.
fn delegating(mode: PermissionMode, then: Timeline) -> Timeline {
    let mut events = vec![asked("Start one."), turn(mode)];
    events.extend(delegated(5, CHILD, "worker-1", "Fix the flag."));
    [vec![(0, events)], then].concat()
}

#[test]
fn a_reply_that_may_fold_is_not_drawn_while_its_written() {
    let mut app = app().with_view(View::Minimal);
    for event in events(&delegating(PermissionMode::Allow, vec![])) {
        app.apply(&event);
    }
    let before = conversation(&app);
    for event in reply(8, "It's on its way.\n\nIt will take a minute.") {
        app.apply(&event);
        assert_eq!(conversation(&app), before);
        let line = app.activity_line(80, Instant::now()).unwrap();
        assert!(texts(&[line], 80)[0].starts_with("● 1 agent "));
        let status = app
            .view(80, Instant::now(), app.screen())
            .status
            .to_string();
        assert!(status.starts_with("● working 0s · "), "{status}");
    }
}

#[test]
fn a_held_reply_shows_whole_when_its_turn_didnt_complete() {
    let text = "It's on its way.\n\nIt will take a minute.";
    let shown = ["", "It's on its way.", "", "It will take a minute.", ""];
    for reason in [TurnEnd::Cancelled, TurnEnd::Error] {
        let timeline = delegating(
            PermissionMode::Allow,
            vec![(1, reply(8, text)), (3, vec![ended(reason, "0.01")])],
        );
        let app = live(View::Minimal, &timeline);
        let rows = conversation(&app);
        assert!(
            rows.windows(shown.len()).any(|rows| rows == shown),
            "{rows:#?}"
        );
        assert!(!rows.concat().contains("ctrl+o"), "{rows:#?}");
        assert_eq!(rows, conversation(&resumed(View::Minimal, &timeline)));
    }
}

/// The conversation at the end of a turn that started an agent, then did
/// `then` and said `said`, live and resumed alike.
fn after_delegating(then: Vec<Event>, said: &str) -> Vec<String> {
    let timeline = delegating(
        PermissionMode::Allow,
        vec![
            (1, then),
            (2, reply(8, said)),
            (3, vec![ended(TurnEnd::Completed, "0.01")]),
        ],
    );
    let rows = conversation(&live(View::Minimal, &timeline));
    assert_eq!(rows, conversation(&resumed(View::Minimal, &timeline)));
    rows
}

#[test]
fn a_reply_after_the_agents_report_shows() {
    let rows = after_delegating(reported(CHILD, "worker-1"), "It's back.");
    assert!(rows.contains(&"It's back.".to_owned()), "{rows:#?}");
    assert!(!rows.concat().contains("ctrl+o"), "{rows:#?}");
}

#[test]
fn a_reply_to_more_than_starting_agents_shows_while_they_work() {
    let said = "Fixed the parser meanwhile.";
    let mut shell = Vec::from(call(6, "shell", &json!({ "command": "make" })));
    shell.insert(
        1,
        event(EventKind::Change {
            op: Seq(6),
            display: "$ make".to_owned(),
        }),
    );
    shell.push(outcome(6, Some(Exit::Code(0))));
    let rows = after_delegating(shell, said);
    assert!(rows.contains(&said.to_owned()), "{rows:#?}");
    assert!(!rows.concat().contains("ctrl+o"), "{rows:#?}");
    // Another agent started is no more than that.
    let rows = after_delegating(delegated(6, SECOND, "worker-2", "Fix the docs."), said);
    assert!(!rows.contains(&said.to_owned()), "{rows:#?}");
    assert!(rows.concat().contains("+1 reply (ctrl+o"), "{rows:#?}");
}

#[test]
fn an_agents_question_leaves_a_held_reply_unseen_and_whole() {
    let said = "It's on its way.\n\nIt will take a minute.\n\nMore then.";
    let whole = reply(8, said);
    let end = vec![ended(TurnEnd::Completed, "0.01")];
    let resumed = {
        let timeline = delegating(
            PermissionMode::Ask,
            vec![(1, whole.clone()), (3, end.clone())],
        );
        conversation(&resumed(View::Minimal, &timeline))
    };
    // While it's written, and once it's written but the turn runs on.
    for at in [2, whole.len()] {
        let (before, after) = whole.split_at(at);
        let timeline = delegating(
            PermissionMode::Ask,
            vec![
                (1, before.to_vec()),
                (1, asking(CHILD, "make test").to_vec()),
                (2, after.to_vec()),
                (3, end.clone()),
            ],
        );
        let mut rows = conversation(&live(View::Minimal, &timeline));
        let request = rows.iter().position(|row| row.contains("make test"));
        // Only its own blank rows and the request tell it from the resumed.
        rows.remove(request.unwrap());
        rows.retain(|row| !row.is_empty());
        let resumed: Vec<_> = resumed.iter().filter(|row| !row.is_empty()).collect();
        assert_eq!(rows.iter().collect::<Vec<_>>(), resumed, "asked at {at}");
        assert!(rows.concat().contains("+1 reply (ctrl+o"), "{rows:#?}");
    }
}

#[test]
fn a_reply_before_a_question_stays_while_agents_work() {
    let timeline = delegating(
        PermissionMode::Ask,
        vec![
            (1, reply(2, "I'll look at what changed first.")),
            (2, question()),
        ],
    );
    let rows = conversation(&live(View::Minimal, &timeline));
    let said = rows
        .iter()
        .position(|row| row == "I'll look at what changed first.");
    let asked = rows.iter().position(|row| row == "$ git status");
    assert!(said.is_some() && said < asked, "{rows:#?}");
}

#[test]
fn a_plan_you_are_asked_to_accept_stays_while_agents_work() {
    let plan = delegating(
        PermissionMode::Read,
        vec![
            (1, reply(8, "Plan: one flag, two tests.")),
            (2, vec![ended(TurnEnd::Completed, "0.01")]),
        ],
    );
    let rows = conversation(&live(View::Minimal, &plan));
    assert!(
        rows.iter().any(|row| row == "Plan: one flag, two tests."),
        "{rows:#?}"
    );
}

#[test]
fn the_closing_line_counts_the_replies_folded_since_the_last_one() {
    let closing = |app: &App| {
        conversation(app)
            .into_iter()
            .filter(|row| row.starts_with("● done"))
            .collect::<Vec<_>>()
    };
    let app = live(View::Minimal, &three_agents());
    assert_eq!(
        closing(&app),
        [
            "● done · 5s · $0.0078 · +1 reply (ctrl+o to expand)",
            "● done · 4s · $0.0102 · +2 replies (ctrl+o to expand)",
        ]
    );
    // Whole on its row, or not there.
    let narrow = texts(&app.transcript.units().concat(), 52);
    assert!(narrow.contains(&"● done · 5s · $0.0078 · +1 reply (ctrl+o to expand)".to_owned()));
    assert!(
        narrow.contains(&"● done · 4s · $0.0102".to_owned()),
        "{narrow:#?}"
    );
}

#[test]
fn the_todo_list_goes_to_ctrl_o_and_the_activity_line_keeps_its_count() {
    let mut app = app().with_view(View::Minimal);
    for event in [asked("Go."), turn(PermissionMode::Allow)] {
        app.apply(&event);
    }
    let before = conversation(&app);
    app.apply(&call(40, "todo", &json!({}))[0]);
    app.apply(&todo(40, &[("parse", "done"), ("wire", "in_progress")]));
    app.apply(&Event {
        session: id(PARENT),
        kind: EventKind::Change {
            op: Seq(40),
            display: "Todo\n[x] parse\n[~] wire".to_owned(),
        },
    });
    app.apply(&outcome(40, None));
    assert_eq!(conversation(&app), before);
    let line = app.activity_line(80, Instant::now()).unwrap();
    assert!(texts(&[line], 80)[0].contains("todo 1/2"));
    app.key(ctrl('o'));
    assert!(conversation(&app).ends_with(&[
        "Todo".to_owned(),
        "● parse".to_owned(),
        "● wire · working".to_owned(),
    ]));
}
