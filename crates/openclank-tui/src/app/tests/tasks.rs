use std::fs;
use std::time::{Duration, Instant};

use openclank_core::frontend::{ContextUse, Event, EventKind};
use openclank_core::record::{
    Answer, Applied, ApprovalAnswered, CommandEnding, Exit, ModeSet, Money, PermissionMode,
    RequestOutcome, RequestStarted, RequestStatus, Spending, ToolIntent, ToolStatus, TurnEnd,
    TurnFinished, Undone, Usage,
};
use ratatui::style::{Color, Modifier};
use serde_json::json;

use super::delegation::{
    CHILD, PARENT, SECOND, args, asking, background_command, command_ended, ctrl, finished_report,
    id, in_background, in_session, requested, tasked, writer_report,
};
use super::*;
use crate::testing::{event, header, texts, todo, turn_body};

const REVIEWER: &str = "019a6d0e-7c00-7000-8000-0000000000c3";
const WORKER: &str = "019a6d0e-7c00-7000-8000-0000000000c4";

/// Takes in each of `events` `seconds` after `start`, each record written
/// then as the interface sees it.
fn timed(app: &mut App, start: Instant, seconds: u64, events: impl IntoIterator<Item = Event>) {
    for event in events {
        let event = written(seconds, event);
        app.apply_at(&event, start + Duration::from_secs(seconds));
    }
}

/// `event`, its record written `seconds` into the hour.
fn written(seconds: u64, mut event: Event) -> Event {
    if let EventKind::Record(appended) = &mut event.kind {
        appended.record.at = format!("2026-11-23T10:{:02}:{:02}.000Z", seconds / 60, seconds % 60);
    }
    event
}

/// `child`'s request as op `op`, costing `usd`.
fn costing(child: &str, op: u64, usd: &str) -> [Event; 2] {
    [
        in_session(
            child,
            RecordBody::RequestStarted(RequestStarted {
                op: Seq(op),
                attempt: 1,
                endpoint: "openrouter".to_owned(),
                model: "anthropic/claude-haiku-5.5".to_owned(),
            }),
        ),
        in_session(
            child,
            RecordBody::RequestOutcome(RequestOutcome {
                op: Seq(op),
                attempt: 1,
                status: RequestStatus::Completed,
                error: None,
                usage: Usage::default(),
                cost_usd: Some(usd.parse::<Money>().unwrap()),
                stop_reason: None,
            }),
        ),
    ]
}

fn output(op: u64, text: &str) -> Event {
    Event {
        session: id(PARENT),
        kind: EventKind::CommandOutput {
            op: Seq(op),
            text: text.to_owned(),
        },
    }
}

/// The interface on a working tree whose `HEAD` names `branch`, as it
/// read it on opening.
fn on_branch(app: App, branch: &str) -> App {
    let root = std::env::temp_dir().join(format!("openclank-tui-tasks-{}", SessionId::generate()));
    let head = root.join(".git").join("HEAD");
    fs::create_dir_all(head.parent().unwrap()).unwrap();
    fs::write(&head, format!("ref: refs/heads/{branch}\n")).unwrap();
    let app = app.with_git_root(Some(root.clone()));
    fs::remove_dir_all(&root).unwrap();
    app
}

/// `child`'s `shell` call `op` starting `command`.
fn shell_step(child: &str, op: u64, command: &str) -> Event {
    in_session(
        child,
        RecordBody::ToolIntent(ToolIntent {
            op: Seq(op),
            tool: "shell".to_owned(),
            args: args(&json!({ "command": command })),
            sandbox: None,
        }),
    )
}

/// A5's todo list, two of its five steps done.
fn a5_todo() -> Event {
    todo(
        40,
        &[
            ("parse the flag", "done"),
            ("serialize the struct", "done"),
            ("wire up the CLI", "in_progress"),
            ("tests", "pending"),
            ("docs", "pending"),
        ],
    )
}

/// A5's session from `start`, as it stands five minutes in: the reviewer
/// running the command it was allowed, the writer's work left to apply, an explorer
/// and a command running, another explorer finished, and the todo list.
fn a5(start: Instant) -> App {
    let mut app = on_branch(
        app().with_model_names(|_| Some("Haiku 5.5".to_owned())),
        "feat/json-status",
    );
    app.apply(&record(header("anthropic/claude-haiku-5.5")));
    app.apply(&record(RecordBody::Mode(ModeSet {
        mode: PermissionMode::AutoEdit,
    })));
    app.apply(&event(EventKind::Meter(Spending {
        usd: "0.15".parse().unwrap(),
        unpriced: false,
    })));
    app.apply(&event(EventKind::Context(ContextUse {
        tokens: 33,
        window: 100,
    })));
    app.apply(&a5_todo());
    timed(
        &mut app,
        start,
        10,
        [
            in_background(REVIEWER, "reviewer-1"),
            tasked(REVIEWER, "review the current changes"),
        ],
    );
    timed(
        &mut app,
        start,
        20,
        [
            in_background(WORKER, "worker-1"),
            tasked(WORKER, "write tests/status_json.rs"),
        ],
    );
    let mut command = background_command(PARENT, 3, "npm run dev", ToolStatus::Ok);
    command.push(output(3, "compiling\nready on :3000\n"));
    timed(&mut app, start, 50, command);
    timed(
        &mut app,
        start,
        100,
        [writer_report(WORKER, "worker-1", &["tests/status_json.rs"])],
    );
    timed(
        &mut app,
        start,
        200,
        [
            in_background(SECOND, "explorer-2"),
            tasked(SECOND, "list who calls fetch"),
        ],
    );
    let nine = (0..9).flat_map(|op| costing(SECOND, op, if op == 0 { "0.02" } else { "0" }));
    timed(&mut app, start, 200, nine);
    timed(
        &mut app,
        start,
        248,
        [finished_report(SECOND, "explorer-2")],
    );
    timed(
        &mut app,
        start,
        238,
        [
            in_background(CHILD, "explorer-1"),
            tasked(CHILD, "find where retries are configured"),
        ],
    );
    let twelve = (10..22).flat_map(|op| costing(CHILD, op, if op == 10 { "0.03" } else { "0" }));
    timed(&mut app, start, 238, twelve);
    timed(
        &mut app,
        start,
        238,
        [shell_step(CHILD, 30, "grep \"retry\" src/")],
    );
    let six = (40..46).flat_map(|op| costing(REVIEWER, op, if op == 40 { "0.04" } else { "0" }));
    timed(&mut app, start, 10, six);
    timed(&mut app, start, 290, asking(REVIEWER, "npm test"));
    let answered = in_session(
        REVIEWER,
        RecordBody::ApprovalAnswered(ApprovalAnswered {
            op: Seq(7),
            answer: Answer::Yes,
            always: Vec::new(),
        }),
    );
    timed(
        &mut app,
        start,
        290,
        [answered, shell_step(REVIEWER, 7, "npm test")],
    );
    app.open_tasks();
    app
}

/// `/tasks` at `width`, five minutes into A5.
fn a5_tasks(width: u16) -> Vec<String> {
    let start = Instant::now();
    let app = a5(start);
    let rows = app
        .tasks_rows(width, start + Duration::from_secs(300))
        .unwrap();
    texts(&rows, width)
}

#[test]
fn tasks_lists_what_needs_you_then_what_runs_then_what_ended_as_d92_draws_it() {
    assert_eq!(
        a5_tasks(80),
        [
            "In the background, what needs you first:",
            "❯ ● worker-1    write tests/stat…  needs you · finished · 1 file changed",
            "  • reviewer-1  review the curre…  npm test · 6 steps · 4m 50s · $0.04",
            "  • explorer-1  find where retri…  grep \"retry\" src/ · 12 steps · 1m 02s · $0.03",
            "  • command-3   npm run dev        running 4m 10s · ready on :3000",
            "  ● explorer-2  list who calls f…  finished · 9 steps · 48s · $0.02",
            "Todo 2/5",
            "  ● parse the flag",
            "  ● serialize the struct",
            "  • wire up the CLI · working",
            "  ○ tests",
            "  ○ docs",
            "↑↓ move · Enter open · x stop · X stop the agents · v review · a apply",
            "d discard · Esc close",
        ]
    );
    assert_eq!(
        a5_tasks(120)[1..6],
        [
            "❯ ● worker-1    write tests/status_json.rs         needs you · finished · 1 file changed",
            "  • reviewer-1  review the current changes         npm test · 6 steps · 4m 50s · $0.04",
            "  • explorer-1  find where retries are configured  grep \"retry\" src/ · 12 steps · 1m 02s · $0.03",
            "  • command-3   npm run dev                        running 4m 10s · ready on :3000",
            "  ● explorer-2  list who calls fetch               finished · 9 steps · 48s · $0.02",
        ]
    );
    assert_eq!(
        a5_tasks(120).last().unwrap(),
        "↑↓ move · Enter open · x stop · X stop the agents · v review · a apply · d discard · Esc close"
    );
}

#[test]
fn tasks_in_its_plain_forms_is_ascii_as_d92_draws_it() {
    crate::mark::use_plain_forms();
    assert_eq!(
        a5_tasks(80),
        [
            "In the background, what needs you first:",
            "> * worker-1    write tests/st...  needs you | finished | 1 file changed",
            "  o reviewer-1  review the cur...  npm test | 6 steps | 4m 50s | $0.04",
            "  o explorer-1  find where ret...  grep \"retry\" src/ | 12 steps | 1m 02s | $0.03",
            "  o command-3   npm run dev        running 4m 10s | ready on :3000",
            "  * explorer-2  list who calls...  finished | 9 steps | 48s | $0.02",
            "Todo 2/5",
            "  * parse the flag",
            "  * serialize the struct",
            "  o wire up the CLI | working",
            "  o tests",
            "  o docs",
            "Up/Down move | Enter open | x stop | X stop the agents | v review | a apply",
            "d discard | Esc close",
        ]
    );
}

#[test]
fn each_row_of_tasks_has_its_states_mark_and_the_running_ones_move_each_second() {
    let start = Instant::now();
    let app = a5(start);
    let marks = |seconds| {
        let rows = app
            .tasks_rows(80, start + Duration::from_secs(seconds))
            .unwrap();
        let buffer = crate::testing::draw(&rows, 80);
        (1..=5)
            .map(|y| (buffer[(2, y)].fg, buffer[(2, y)].modifier))
            .collect::<Vec<_>>()
    };
    let even = marks(300);
    assert_eq!(even[0].0, Color::Yellow);
    for running in &even[1..4] {
        assert!(running.1.contains(Modifier::BOLD), "{even:?}");
    }
    assert_eq!(even[4].0, Color::Green);
    let odd = marks(301);
    for running in &odd[1..4] {
        assert!(running.1.contains(Modifier::DIM), "{odd:?}");
    }
}

#[test]
fn the_status_line_needs_you_for_an_agents_request_and_a_writers_work_waits_on_the_activity_line() {
    let start = Instant::now();
    let mut app = a5(start);
    let line = |app: &App| {
        app.view(80, start + Duration::from_secs(300), app.screen())
            .status
            .to_string()
    };
    // The writer's work waits on the activity line; no question is open.
    assert!(line(&app).starts_with("○ auto-edit · "), "{}", line(&app));
    let rows: Vec<String> = app
        .view(80, start + Duration::from_secs(300), app.screen())
        .live
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(rows.iter().any(|row| row.contains("needs you")), "{rows:?}");
    app.apply(&in_session(
        PARENT,
        RecordBody::Applied(Applied {
            child: id(WORKER),
            label: "worker-1".to_owned(),
            files: vec!["tests/status_json.rs".to_owned()],
        }),
    ));
    assert!(line(&app).starts_with("○ auto-edit · "), "{}", line(&app));
    for event in asking(REVIEWER, "npm run lint") {
        app.apply(&event);
    }
    assert!(line(&app).starts_with("● needs you · "), "{}", line(&app));
    app.tasks = None;
    assert!(app.key(key(KeyCode::Char('y'))).is_some());
    assert!(line(&app).starts_with("○ auto-edit · "), "{}", line(&app));
}

/// A2's session as its turn runs: two agents and a command in the
/// background, and two of the todo list's five steps done.
fn a2() -> App {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&a5_todo());
    app.apply(&in_background(CHILD, "explorer-1"));
    app.apply(&in_background(SECOND, "worker-1"));
    for event in background_command(PARENT, 3, "npm run dev", ToolStatus::Ok) {
        app.apply(&event);
    }
    app
}

/// The activity line at `width`, if there is one.
fn activity(app: &App, width: u16) -> Option<String> {
    app.activity_line(width, Instant::now())
        .map(|line| texts(&[line], width).concat())
}

#[test]
fn the_activity_line_counts_what_runs_and_the_todo_list_as_a2_draws_it() {
    let app = a2();
    assert_eq!(
        activity(&app, 80).unwrap(),
        "• todo 2/5 · 2 agents · 1 command                                   ctrl+t tasks"
    );
    assert_eq!(
        activity(&app, 120).unwrap(),
        format!(
            "• todo 2/5 · 2 agents · 1 command{}ctrl+t tasks",
            " ".repeat(75)
        )
    );
    let screen = screen(&app);
    let line = screen.find("• todo 2/5").unwrap();
    assert!(line < screen.find('─').unwrap(), "{screen}");
}

#[test]
fn the_activity_line_leads_with_what_needs_you_and_never_leaves_it_out_as_a3_draws_it() {
    let mut app = app();
    app.apply(&todo(
        40,
        &[
            ("parse the flag", "done"),
            ("serialize the struct", "done"),
            ("wire up the CLI", "done"),
            ("tests", "done"),
            ("docs", "in_progress"),
        ],
    ));
    app.apply(&in_background(CHILD, "explorer-1"));
    app.apply(&in_background(SECOND, "worker-1"));
    for event in asking(PARENT, "cargo publish --dry-run") {
        app.apply(&event);
    }
    assert_eq!(
        activity(&app, 80).unwrap(),
        "• todo 4/5 · 2 agents                                               ctrl+t tasks",
        "the approval open is on screen already"
    );
    for event in asking(CHILD, "cargo test") {
        app.apply(&event);
    }
    assert_eq!(
        activity(&app, 80).unwrap(),
        "● needs you 1 · todo 4/5 · 2 agents                                 ctrl+t tasks"
    );
    assert_eq!(activity(&app, 30).unwrap(), "● needs you 1 · todo 4/5");
    assert_eq!(activity(&app, 14).unwrap(), "● needs you 1");
    // Below the approval, as A3 draws it.
    let screen = screen(&app);
    assert!(
        screen.find("No (n)").unwrap() < screen.find("● needs you 1").unwrap(),
        "{screen}"
    );
    let line = app.activity_line(80, Instant::now()).unwrap();
    let buffer = crate::testing::draw(&[line], 80);
    assert_eq!(buffer[(0, 0)].fg, Color::Yellow);
    assert_eq!(buffer[(2, 0)].fg, Color::Yellow);
}

#[test]
fn the_activity_line_shows_only_while_something_needs_you_runs_or_is_left_to_do() {
    let mut app = app();
    app.apply(&turn_started());
    assert_eq!(activity(&app, 80), None, "the status line shows a turn");
    app.apply(&todo(40, &[("one", "done"), ("two", "pending")]));
    assert_eq!(
        activity(&app, 80).unwrap().split("  ").next(),
        Some("• todo 1/2")
    );
    app.apply(&turn_finished(TurnEnd::Completed));
    // Waiting, with nothing running.
    assert!(activity(&app, 80).unwrap().starts_with("○ todo 1/2"));
    app.apply(&todo(40, &[("one", "done"), ("two", "done")]));
    assert_eq!(activity(&app, 80), None);
    app.apply(&in_background(CHILD, "explorer-1"));
    assert!(activity(&app, 80).unwrap().starts_with("• 1 agent "));
    app.apply(&finished_report(CHILD, "explorer-1"));
    assert_eq!(activity(&app, 80), None);
    // Not while `/tasks` shows the same.
    app.apply(&in_background(SECOND, "explorer-2"));
    app.open_tasks();
    assert!(!screen(&app).contains("ctrl+t tasks"));
}

#[test]
fn ctrl_t_opens_tasks_and_with_only_a_todo_list_tasks_shows_it() {
    let mut app = app();
    assert_eq!(app.key(ctrl(KeyCode::Char('t'))), None);
    let text = finished(&mut app).join("\n");
    assert!(text.contains("Nothing has run in the background"), "{text}");
    app.apply(&todo(40, &[("one", "done"), ("two", "in_progress")]));
    app.key(ctrl(KeyCode::Char('t')));
    let rows = texts(&app.tasks_rows(80, Instant::now()).unwrap(), 80);
    assert_eq!(
        rows,
        ["Todo 1/2", "  ● one", "  • two · working", "Esc close"]
    );
    assert_eq!(app.key(key(KeyCode::Char('x'))), None);
    app.key(key(KeyCode::Esc));
    assert!(app.tasks.is_none());
    // Ctrl+C still quits while it's open.
    app.key(ctrl(KeyCode::Char('t')));
    assert_eq!(app.key(ctrl(KeyCode::Char('c'))), None);
    assert_eq!(app.key(ctrl(KeyCode::Char('c'))), Some(Command::Quit));
}

#[test]
fn ctrl_t_under_the_slash_menu_closes_the_menu_the_keys_would_pass() {
    let mut app = app();
    app.apply(&todo(40, &[("one", "in_progress")]));
    app.paste("/mo");
    assert!(app.menu_typed().is_some(), "the menu is open");
    app.key(ctrl(KeyCode::Char('t')));
    assert!(app.tasks.is_some());
    assert!(app.menu_typed().is_none(), "what shows takes the keys");
}

#[test]
fn a_rejected_todo_call_keeps_the_last_list_and_an_empty_one_is_no_list() {
    let mut app = app();
    app.apply(&todo(40, &[("one", "done"), ("two", "pending")]));
    // The tool refuses a step without text.
    app.apply(&todo(41, &[("", "pending")]));
    assert_eq!(
        activity(&app, 30).as_deref(),
        Some("○ todo 1/2        ctrl+t tasks")
    );
    app.apply(&todo(42, &[]));
    assert_eq!(activity(&app, 80), None);
    app.key(ctrl(KeyCode::Char('t')));
    assert!(app.tasks.is_none());
    let text = finished(&mut app).join("\n");
    assert!(text.contains("Nothing has run in the background"), "{text}");
}

/// The rows of `/tasks` that list tasks, without the heading and the
/// rest.
fn task_lines(app: &App) -> Vec<String> {
    let rows = texts(&app.tasks_rows(120, Instant::now()).unwrap(), 120);
    rows.into_iter()
        .skip(1)
        .take_while(|row| {
            ["❯ ", "  ●", "  •"]
                .iter()
                .any(|lead| row.starts_with(lead))
        })
        .collect()
}

#[test]
fn an_agent_that_asks_keeps_its_last_step_until_the_command_runs() {
    let mut app = app();
    app.apply(&in_background(CHILD, "explorer-1"));
    app.apply(&in_session(
        CHILD,
        RecordBody::ToolIntent(ToolIntent {
            op: Seq(3),
            tool: "grep".to_owned(),
            args: args(&json!({ "pattern": "retry" })),
            sandbox: None,
        }),
    ));
    for event in asking(CHILD, "npm test") {
        app.apply(&event);
    }
    app.open_tasks();
    let rows = task_lines(&app);
    assert!(rows[0].contains("  grep retry · 0 steps · "), "{rows:?}");
}

#[test]
fn when_tasks_reorders_the_selected_row_keeps_its_target() {
    let mut app = app();
    app.apply(&in_background(CHILD, "explorer-1"));
    app.apply(&in_background(REVIEWER, "explorer-2"));
    app.apply(&in_background(SECOND, "worker-1"));
    app.submitted("/tasks".to_owned());
    app.key(key(KeyCode::Down));
    assert!(
        task_lines(&app)[1].starts_with("❯ • explorer-2"),
        "{:?}",
        task_lines(&app)
    );
    // The writer's work moves it first; explorer-2 stays selected.
    app.apply(&writer_report(SECOND, "worker-1", &["a.txt"]));
    let lines = task_lines(&app);
    assert!(lines[0].starts_with("  ● worker-1"), "{lines:?}");
    assert!(lines[2].starts_with("❯ • explorer-2"), "{lines:?}");
    assert_eq!(
        app.key(key(KeyCode::Char('x'))),
        Some(Command::StopAgent(id(REVIEWER)))
    );
    app.submitted("/tasks".to_owned());
    assert!(task_lines(&app)[0].starts_with("❯ ● worker-1"));
    app.key(key(KeyCode::End));
    app.apply(&finished_report(CHILD, "explorer-1"));
    assert!(task_lines(&app)[1].starts_with("❯ • explorer-2"));
    app.key(key(KeyCode::Enter));
    assert!(screen(&app).contains("explorer-2 · "), "{}", screen(&app));
    app.key(key(KeyCode::Esc));
    app.submitted("/tasks".to_owned());
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Up));
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::ApplyAgent(id(SECOND)))
    );
}

#[test]
fn an_open_tasks_list_advances_a_background_commands_time_and_mark_each_second() {
    let start = Instant::now();
    let mut app = app();
    timed(
        &mut app,
        start,
        0,
        background_command(PARENT, 9, "npm run dev", ToolStatus::Ok),
    );
    app.open_tasks();
    let row = |app: &App, seconds| {
        let now = start + Duration::from_secs(seconds);
        let rows = app.tasks_rows(80, now).unwrap();
        let mark = crate::testing::draw(&rows, 80)[(2, 1)].modifier;
        (texts(&rows, 80)[1].clone(), mark)
    };
    let (one, odd) = row(&app, 1);
    let (three, _) = row(&app, 3);
    let (_, even) = row(&app, 4);
    assert_eq!(one, "❯ • command-9  npm run dev  running 1s");
    assert_eq!(three, "❯ • command-9  npm run dev  running 3s");
    assert!(odd.contains(Modifier::DIM) && even.contains(Modifier::BOLD));
    let seconds = |at| app.running_time(at).map(|time| time.as_secs());
    assert_eq!(seconds(start + Duration::from_secs(3)), Some(3));
    timed(
        &mut app,
        start,
        5,
        [command_ended(
            PARENT,
            9,
            CommandEnding::Exited,
            Some(Exit::Code(0)),
        )],
    );
    assert_eq!(app.running_time(start + Duration::from_secs(8)), None);
    assert_eq!(
        row(&app, 8).0,
        "❯ ● command-9  npm run dev  exited (0) · 5s"
    );
}

#[test]
fn x_stops_the_selected_task_and_capital_x_all_the_agents() {
    let mut app = app();
    app.apply(&in_background(CHILD, "explorer-1"));
    app.apply(&tasked(CHILD, "Find the retries.\nAll of them."));
    app.apply(&in_background(SECOND, "explorer-2"));
    app.apply(&tasked(SECOND, "List the callers."));
    app.submitted("/tasks".to_owned());
    let lines = task_lines(&app);
    assert!(
        lines[0].starts_with("❯ • explorer-1  Find the retries.  0 steps · "),
        "{lines:?}"
    );
    assert!(
        lines[1].starts_with("  • explorer-2  List the callers.  0 steps"),
        "{lines:?}"
    );
    app.key(key(KeyCode::Down));
    assert_eq!(
        app.key(key(KeyCode::Char('x'))),
        Some(Command::StopAgent(id(SECOND)))
    );
    app.submitted("/tasks".to_owned());
    assert_eq!(app.key(key(KeyCode::Char('X'))), Some(Command::StopAgents));
    // An agent that ended has nothing to stop.
    app.apply(&finished_report(CHILD, "explorer-1"));
    app.submitted("/tasks".to_owned());
    app.key(key(KeyCode::End));
    assert!(task_lines(&app)[1].starts_with("❯ ● explorer-1  Find the retries.  finished"));
    assert_eq!(app.key(key(KeyCode::Char('x'))), None);
}

#[test]
fn a_in_tasks_applies_a_finished_writers_work_and_only_then() {
    let mut app = app();
    app.apply(&in_background(CHILD, "worker-1"));
    app.apply(&in_background(SECOND, "worker-2"));
    app.submitted("/tasks".to_owned());
    let keys = screen(&app);
    assert!(
        keys.contains("v review") && keys.contains("a apply"),
        "{keys}"
    );
    // Still running: nothing to apply.
    assert_eq!(app.key(key(KeyCode::Char('a'))), None);
    app.apply(&writer_report(CHILD, "worker-1", &["a.txt", "b.txt"]));
    app.apply(&writer_report(SECOND, "worker-2", &[]));
    app.submitted("/tasks".to_owned());
    assert!(task_lines(&app)[0].contains("needs you · finished · 2 files changed"));
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::ApplyAgent(id(CHILD)))
    );
    // One that changed nothing has nothing to apply.
    app.submitted("/tasks".to_owned());
    app.key(key(KeyCode::Down));
    assert_eq!(app.key(key(KeyCode::Char('a'))), None);
    app.apply(&in_session(
        PARENT,
        RecordBody::Applied(Applied {
            child: id(CHILD),
            label: "worker-1".to_owned(),
            files: vec!["a.txt".to_owned(), "b.txt".to_owned()],
        }),
    ));
    let text = finished(&mut app).join("\n");
    assert!(
        text.contains("Applied worker-1's changes to your folder: 2 files · /undo takes them back"),
        "{text}"
    );
    app.submitted("/tasks".to_owned());
    assert!(screen(&app).contains("· applied"));
    assert_eq!(app.key(key(KeyCode::Char('a'))), None);
}

#[test]
fn an_apply_that_undo_took_back_is_listed_as_undone() {
    let mut app = app();
    app.apply(&in_background(CHILD, "worker-1"));
    app.apply(&writer_report(CHILD, "worker-1", &["a.txt"]));
    app.apply(&in_session(PARENT, turn_body()));
    app.apply(&in_session(
        PARENT,
        RecordBody::Applied(Applied {
            child: id(CHILD),
            label: "worker-1".to_owned(),
            files: vec!["a.txt".to_owned()],
        }),
    ));
    let undone = |failed: Vec<String>| {
        in_session(
            PARENT,
            RecordBody::Undone(Undone {
                turn: 1,
                input: "applying worker-1's changes".to_owned(),
                restored: vec!["a.txt".to_owned()],
                deleted: Vec::new(),
                skipped: Vec::new(),
                failed,
                commands: 0,
                agents: Vec::new(),
            }),
        )
    };

    // An undo that couldn't change a file leaves the apply as it was.
    app.apply(&undone(vec!["a.txt: busy".to_owned()]));
    app.submitted("/tasks".to_owned());
    assert!(
        task_lines(&app)[0].ends_with("· applied"),
        "{:?}",
        task_lines(&app)
    );
    app.apply(&undone(Vec::new()));
    app.submitted("/tasks".to_owned());

    assert!(
        task_lines(&app)[0].contains("· applied, then undone"),
        "{:?}",
        task_lines(&app)
    );
}

#[test]
fn an_open_tasks_list_shows_the_agents_as_they_are_now() {
    let start = Instant::now();
    let mut app = app();
    timed(
        &mut app,
        start,
        0,
        [
            in_background(CHILD, "explorer-1"),
            tasked(CHILD, "Find the retries."),
        ],
    );
    app.open_tasks();
    let row = |app: &App| {
        let rows = app.tasks_rows(80, start + Duration::from_secs(9)).unwrap();
        texts(&rows, 80)[1].clone()
    };
    assert_eq!(
        row(&app),
        "❯ • explorer-1  Find the retries.  0 steps · 9s · $0"
    );
    timed(&mut app, start, 0, requested(CHILD, "vendor/cheap", 4));
    assert_eq!(
        row(&app),
        "❯ • explorer-1  Find the retries.  1 step · 9s · $0.01"
    );
}

#[test]
fn enter_in_tasks_opens_an_agents_thread_with_its_text_and_esc_returns() {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&in_background(CHILD, "explorer-1"));
    app.apply(&tasked(CHILD, "Find the retries."));
    app.submitted("/tasks".to_owned());
    assert!(screen(&app).contains("Enter open"));
    app.key(key(KeyCode::Enter));
    app.apply(&Event {
        session: id(CHILD),
        kind: EventKind::TextDelta {
            op: Seq(4),
            attempt: 1,
            text: "Looking under src/net.".to_owned(),
        },
    });
    let thread = screen(&app);
    assert!(
        thread.contains(
            "Esc returns, Ctrl-C stops it · explorer-1 · 0 steps · $0 · Find the retries."
        ),
        "{thread}"
    );
    assert!(thread.contains("Looking under src/net."), "{thread}");
    // The agent's text shows only in its thread.
    assert!(!finished(&mut app).join("\n").contains("Looking under"));
    // Typing goes nowhere while the thread is open.
    assert_eq!(app.key(key(KeyCode::Char('a'))), None);
    app.key(key(KeyCode::Esc));
    let main = screen(&app);
    assert!(!main.contains("Looking under src/net."), "{main}");
    assert!(main.contains("• 1 agent"), "{main}");
}

#[test]
fn tasks_lists_a_command_beside_the_agents_enter_shows_its_output_and_x_stops_it() {
    let mut app = app();
    app.apply(&in_background(CHILD, "explorer-1"));
    for event in background_command(PARENT, 9, "npm run dev\n--port 3000", ToolStatus::Ok) {
        app.apply(&event);
    }
    app.apply(&output(9, "compiling\nready on :3000\n"));
    assert!(screen(&app).contains("• 1 agent · 1 command"));
    app.submitted("/tasks".to_owned());
    let lines = task_lines(&app);
    assert!(
        lines[1].starts_with("  • command-9   npm run dev  running "),
        "{lines:?}"
    );
    assert!(lines[1].ends_with(" · ready on :3000"), "{lines:?}");
    app.key(key(KeyCode::Down));
    let stop = Command::StopCommand {
        session: Some(id(PARENT)),
        op: Seq(9),
    };
    assert_eq!(app.key(key(KeyCode::Char('x'))), Some(stop.clone()));
    app.submitted("/tasks".to_owned());
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    let view = screen(&app);
    assert!(
        view.contains("Esc returns, Ctrl-C stops it · command-9 · running · npm run dev"),
        "{view}"
    );
    assert!(view.contains("compiling"), "{view}");
    assert_eq!(app.key(ctrl(KeyCode::Char('c'))), Some(stop));
    // Output past what is kept goes in whole lines, never part of one.
    let filler = (0..5000).fold(String::new(), |all, n| {
        all + &format!("filler line {n:05}\n")
    });
    app.apply(&output(9, &filler));
    let units = app.thread_units().unwrap();
    let first = units[1][0].text();
    assert!(
        first.starts_with("filler line ") && first.len() == 17,
        "{first:?}"
    );
    // The view holds all the output kept, not only its last lines.
    let lines = (1..=300).fold(String::new(), |all, n| all + &format!("line {n}\n"));
    app.apply(&output(9, &lines));
    let units = app.thread_units().unwrap();
    assert!(units[1].len() > 300, "{}", units[1].len());
}

#[test]
fn a_resumed_session_shows_the_times_its_records_give_as_they_were_shown_live() {
    let start = Instant::now();
    let events = || {
        let mut turn = TurnFinished {
            turn: 1,
            reason: TurnEnd::Completed,
            steps: 1,
            usage: Usage::default(),
            cost_usd: Spending::default(),
        };
        turn.cost_usd.usd = "0.31".parse().unwrap();
        [
            (0, record(turn_body())),
            (0, in_background(SECOND, "explorer-2")),
            (0, tasked(SECOND, "list who calls fetch")),
            (48, finished_report(SECOND, "explorer-2")),
        ]
        .into_iter()
        .chain(
            background_command(PARENT, 9, "make", ToolStatus::Ok)
                .into_iter()
                .chain(background_command(
                    PARENT,
                    12,
                    "npm run dev",
                    ToolStatus::Ok,
                ))
                .map(|event| (0, event)),
        )
        .chain([
            (65, command_ended(PARENT, 9, CommandEnding::Stopped, None)),
            (252, record(RecordBody::TurnFinished(turn))),
            // Written as the session resumes, an hour on.
            (
                3599,
                command_ended(PARENT, 12, CommandEnding::Interrupted, None),
            ),
        ])
        .map(|(seconds, event)| written(seconds, event))
    };
    let shown = |app: &mut App| {
        app.open_tasks();
        let rows = task_lines(app);
        let done = finished(app)
            .into_iter()
            .find(|row| row.starts_with("● done"));
        (rows, done)
    };
    let mut live = app();
    for event in events() {
        live.apply_at(&event, start);
    }
    let mut resumed = app();
    let records: Vec<Record> = events()
        .map(|event| match event.kind {
            EventKind::Record(appended) => appended.record,
            _ => unreachable!(),
        })
        .collect();
    resumed.history(&records);
    let (rows, done) = shown(&mut resumed);
    assert_eq!(
        rows,
        [
            "❯ ● explorer-2  list who calls fetch  finished · 0 steps · 48s · $0",
            "  ● command-9   make                  stopped · 1m 05s",
            "  ● command-12  npm run dev           interrupted · may still be running",
        ]
    );
    assert_eq!(done.as_deref(), Some("● done · 4m 12s · $0.31"));
    assert_eq!(shown(&mut live), (rows, done));
}

#[test]
fn a_commands_end_shows_a_line_and_a_resume_shows_one_without_an_end_interrupted() {
    let mut app = app();
    for event in background_command(PARENT, 9, "make", ToolStatus::Ok) {
        app.apply(&event);
    }
    app.apply(&command_ended(
        PARENT,
        9,
        CommandEnding::Exited,
        Some(Exit::Code(1)),
    ));
    assert!(
        finished(&mut app)
            .join("\n")
            .contains("command-9 exited (1)")
    );
    assert_eq!(activity(&app, 80), None);
    let mut resumed = super::app();
    let records: Vec<Record> = background_command(PARENT, 9, "make", ToolStatus::Ok)
        .into_iter()
        // A start whose outcome a crash lost.
        .chain(background_command(PARENT, 12, "npm run dev", ToolStatus::Ok).into_iter().take(1))
        .chain([command_ended(PARENT, 9, CommandEnding::Stopped, None)])
        .map(|event| match event.kind {
            EventKind::Record(appended) => appended.record,
            _ => unreachable!(),
        })
        .collect();
    resumed.history(&records);
    resumed.submitted("/tasks".to_owned());
    assert_eq!(
        task_lines(&resumed),
        [
            "❯ ● command-9   make         stopped",
            "  ● command-12  npm run dev  interrupted · may still be running",
        ]
    );
    let rows = resumed.tasks_rows(120, Instant::now()).unwrap();
    let buffer = crate::testing::draw(&rows, 120);
    assert!(buffer[(2, 1)].modifier.contains(Modifier::DIM));
}

#[test]
fn in_a_fading_theme_the_status_line_and_the_activity_line_fade_in_step() {
    crate::theme::use_theme(crate::theme::Theme::Dark, crate::theme::Overrides::new());
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&todo(40, &[("one", "done"), ("two", "pending")]));
    let marks = |after| {
        let at = Instant::now() + Duration::from_millis(after);
        let status = app.status.line(80, false, at).spans[0].style.fg;
        let activity =
            Some(crate::testing::draw(&[app.activity_line(80, at).unwrap()], 80)[(0, 0)].fg);
        (status, activity)
    };
    let (start, middle) = (marks(0), marks(1_000));
    assert_eq!(start.0, start.1);
    assert_eq!(middle.0, middle.1);
    assert_ne!(
        start.0, middle.0,
        "the mark fades toward the middle of its two seconds"
    );
}

#[test]
fn esc_closes_a_tasks_list_a_question_opened_over_and_leaves_the_question_to_answer() {
    let start = Instant::now();
    let mut app = a5(start);
    app.submitted("/tasks".to_owned());
    for event in asking(REVIEWER, "npm run lint") {
        app.apply(&event);
    }

    assert_eq!(
        app.key(key(KeyCode::Esc)),
        None,
        "the list closes; nothing is answered"
    );
    assert!(app.tasks.is_none());
    assert!(app.prompt.is_some(), "the question still waits");
    assert!(matches!(
        app.key(key(KeyCode::Char('y'))),
        Some(Command::Answer {
            answer: openclank_core::frontend::PromptAnswer::Yes,
            ..
        })
    ));
}
