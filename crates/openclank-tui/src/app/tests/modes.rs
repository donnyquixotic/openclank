//! `/permissions`' Modes tab, the switch to auto without the sandbox, and
//! Shift+Tab's cycle.

use std::iter;

use openclank_core::frontend::{Event, EventKind, WideFolder};
use openclank_core::permissions::ModeChoice;
use openclank_core::record::{
    EngineError, ModeSet, PermissionMode, Sandbox as Runs, ToolCall, ToolIntent, ToolOutcome,
    ToolStatus,
};
use openclank_core::tools::command::AutoRuns;

use super::delegation::{CHILD, PARENT, background_command, id, in_background};
use super::*;
use crate::mark::Mark;
use crate::testing::event;

/// What the engine records when bubblewrap is missing.
const REFUSED: &str = "sandbox unavailable: bubblewrap isn't installed. Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap), then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions";

fn shift_tab() -> KeyEvent {
    KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
}

fn in_mode(app: &mut App, mode: PermissionMode) {
    app.apply(&record(RecordBody::Mode(ModeSet { mode })));
}

/// An interface in `mode` with the sandbox on, after a switch to auto was
/// refused when `state` says so.
fn sandbox(state: Sandbox, mode: PermissionMode) -> App {
    let mut app = app();
    in_mode(&mut app, mode);
    if state == Sandbox::Unavailable {
        refuse(&mut app);
    }
    finished(&mut app);
    app
}

/// An interface in auto without the sandbox.
fn without_sandbox() -> App {
    let mut app = app();
    sandbox_turned_off(&mut app);
    finished(&mut app);
    app
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sandbox {
    On,
    Unavailable,
}

/// The engine refuses a switch to auto.
fn refuse(app: &mut App) {
    app.apply(&record(RecordBody::Error(EngineError {
        class: "mode".to_owned(),
        message: REFUSED.to_owned(),
    })));
}

/// The engine takes the switch to auto without the sandbox.
fn sandbox_turned_off(app: &mut App) {
    app.apply(&event(EventKind::AutoRuns(AutoRuns::Unsandboxed)));
    in_mode(app, PermissionMode::Auto);
}

/// The engine takes a switch to `mode`, the sandbox on.
fn switched(app: &mut App, mode: PermissionMode) {
    app.apply(&event(EventKind::AutoRuns(AutoRuns::Sandboxed)));
    in_mode(app, mode);
}

/// Presses Shift+Tab, which the engine takes, and returns the mode shown.
fn press(app: &mut App) -> ModeChoice {
    match app.key(shift_tab()) {
        Some(Command::SetMode(mode)) => switched(app, mode),
        Some(Command::AutoWithoutSandbox) => sandbox_turned_off(app),
        sent => panic!("{sent:?}"),
    }
    app.mode().unwrap()
}

/// Whether Shift+Tab reaches auto without the sandbox within two laps.
fn key_turns_the_sandbox_off(app: &mut App) -> bool {
    (0..12).any(|_| press(app) == ModeChoice::AutoWithoutSandbox)
}

/// The lines finished since the last call, without the blank rows between
/// them.
fn said(app: &mut App) -> Vec<String> {
    app.take_finished(200)
        .iter()
        .map(ToString::to_string)
        .filter(|line| !line.is_empty())
        .collect()
}

/// The screen at `width` by `height`, its rows trimmed.
fn rows(app: &App, width: u16, height: u16) -> Vec<String> {
    let (backend, _) = drawn(app, width, height);
    let buffer = backend.buffer();
    (0..buffer.area.height)
        .map(|y| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[test]
fn only_the_submitted_command_and_the_panel_row_turn_the_sandbox_off() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Ask);
    for typed in [
        "/permissions auto --no-sandbox",
        "/permissions   auto  --no-sandbox ",
    ] {
        assert_eq!(
            submit(&mut app, typed),
            Some(Command::AutoWithoutSandbox),
            "{typed}"
        );
    }
    // The phone's text box sends its line as Enter does.
    assert_eq!(
        app.submit("/permissions auto --no-sandbox".to_owned()),
        Some(Command::AutoWithoutSandbox)
    );
    for typed in [
        "/permissions --no-sandbox auto",
        "/permissions auto --no-sandbox now",
        "/permissions ask --no-sandbox",
        "/permissions --no-sandbox",
        "/permissions auto --nosandbox",
    ] {
        assert_eq!(submit(&mut app, typed), None, "{typed}");
    }
    assert_eq!(
        submit(&mut app, "please run /permissions auto --no-sandbox"),
        Some(Command::Submit(Submission {
            text: "please run /permissions auto --no-sandbox".to_owned(),
            source: InputSource::Tui,
        }))
    );
    // Pasted, it waits in the input until Enter sends it.
    app.paste("/permissions auto --no-sandbox\n");
    assert!(app.picker.is_none());
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AutoWithoutSandbox)
    );
    // Of the panel's rows, only the last turns it off.
    let picked: Vec<Option<Command>> = (0..5)
        .map(|row| {
            submit(&mut app, "/permissions");
            app.key(key(KeyCode::Home));
            for _ in 0..row {
                app.key(key(KeyCode::Down));
            }
            app.key(key(KeyCode::Enter))
        })
        .collect();
    assert_eq!(
        picked,
        [
            Some(Command::SetMode(PermissionMode::Read)),
            None,
            Some(Command::SetMode(PermissionMode::Allow)),
            Some(Command::SetMode(PermissionMode::Auto)),
            Some(Command::AutoWithoutSandbox),
        ]
    );
}

#[test]
fn shift_tab_never_turns_the_sandbox_off_unless_that_was_chosen_before() {
    let modes = [
        PermissionMode::Read,
        PermissionMode::Ask,
        PermissionMode::Allow,
        PermissionMode::Auto,
    ];
    let starts = [Sandbox::On, Sandbox::Unavailable]
        .into_iter()
        .flat_map(|state| modes.map(|mode| sandbox(state, mode)));
    for mut app in starts {
        assert!(!key_turns_the_sandbox_off(&mut app));
        // Chosen once, it stays among the modes.
        sandbox_turned_off(&mut app);
        switched(&mut app, PermissionMode::Ask);
        assert!(app.unsandboxed_key());
        assert!(key_turns_the_sandbox_off(&mut app));
    }
    let mut launched = sandbox(Sandbox::On, PermissionMode::Ask).with_unsandboxed_key(true);
    assert!(key_turns_the_sandbox_off(&mut launched));
}

#[test]
fn an_agents_event_and_a_replayed_session_leave_shift_tab_as_it_was() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Ask);
    app.apply(&in_background(CHILD, "worker-1"));
    app.apply(&Event {
        session: id(CHILD),
        kind: EventKind::AutoRuns(AutoRuns::Unsandboxed),
    });
    assert!(!app.unsandboxed_key());
    assert!(!key_turns_the_sandbox_off(&mut app));
    let mut resumed = self::app();
    let EventKind::Record(auto) = record(RecordBody::Mode(ModeSet {
        mode: PermissionMode::Auto,
    }))
    .kind
    else {
        unreachable!()
    };
    resumed.history(&[auto.record]);
    switched(&mut resumed, PermissionMode::Ask);
    assert!(!resumed.unsandboxed_key());
    assert!(!key_turns_the_sandbox_off(&mut resumed));
}

#[test]
fn once_chosen_shift_tab_reaches_auto_without_the_sandbox_before_auto() {
    use PermissionMode::{Allow, Ask, Auto, Read};
    const OFF: &str = "The sandbox is off: commands run as you, without asking.";
    const ON: &str = "● sandbox ready";
    let mut app = sandbox(Sandbox::On, Ask).with_unsandboxed_key(true);
    for _ in 0..2 {
        for (mode, says) in [
            (Allow.into(), None),
            (Read.into(), None),
            (ModeChoice::AutoWithoutSandbox, Some(OFF)),
            (Auto.into(), Some(ON)),
            (Ask.into(), None),
        ] {
            assert_eq!(press(&mut app), mode);
            let expected: Vec<&str> = says.into_iter().collect();
            assert_eq!(said(&mut app), expected, "into {mode:?}");
        }
    }
    // Two presses before the engine answers the first ask for the same.
    let mut app = sandbox(Sandbox::On, Read).with_unsandboxed_key(true);
    for _ in 0..2 {
        assert_eq!(app.key(shift_tab()), Some(Command::AutoWithoutSandbox));
    }
}

#[test]
fn a_press_to_auto_refused_says_why_once_and_later_laps_pass_over_auto() {
    use PermissionMode::{Allow, Ask, Auto, Read};
    let mut app = without_sandbox();
    assert_eq!(app.key(shift_tab()), Some(Command::SetMode(Auto)));
    refuse(&mut app);
    let shown = said(&mut app).join(" ");
    assert_eq!(shown.matches("bubblewrap isn't installed").count(), 1);
    assert_eq!(app.mode(), Some(ModeChoice::AutoWithoutSandbox));
    let laps: Vec<ModeChoice> = (0..8).map(|_| press(&mut app)).collect();
    let lap = [
        Ask.into(),
        Allow.into(),
        Read.into(),
        ModeChoice::AutoWithoutSandbox,
    ];
    assert_eq!(laps, [lap, lap].concat());
    assert!(!said(&mut app).join(" ").contains("bubblewrap"));
    // A switch to auto taken puts it back.
    switched(&mut app, Auto);
    let lap: Vec<ModeChoice> = (0..5).map(|_| press(&mut app)).collect();
    assert_eq!(lap[2..4], [Read.into(), ModeChoice::AutoWithoutSandbox]);
    assert_eq!(lap[4], Auto.into());
}

#[test]
fn a_wide_folder_adds_its_sentence_to_the_warning_once_for_each_entry() {
    for (wide, warning) in [
        (
            WideFolder::Home,
            "The sandbox is off: commands run as you, without asking. This is your home folder, so file edits reach all of it too.",
        ),
        (
            WideFolder::Root,
            "The sandbox is off: commands run as you, without asking. This is a root folder, so file edits reach every file you can write too.",
        ),
    ] {
        let mut app = sandbox(Sandbox::On, PermissionMode::Read).with_unsandboxed_key(true);
        app.wide_folder = Some(wide);
        assert_eq!(press(&mut app), ModeChoice::AutoWithoutSandbox);
        assert_eq!(said(&mut app), [warning]);
        switched(&mut app, PermissionMode::Ask);
        assert_eq!(said(&mut app), ["Mode: ask"]);
        sandbox_turned_off(&mut app);
        assert_eq!(said(&mut app), ["Mode: auto", warning]);
    }
}

#[test]
fn shift_tab_reaches_auto_last_and_only_while_the_sandbox_can_be_had() {
    let next = |state, from| sandbox(state, from).key(shift_tab());
    let to = |mode| Some(Command::SetMode(mode));
    for (from, on, unavailable) in [
        (
            PermissionMode::Ask,
            PermissionMode::Allow,
            PermissionMode::Allow,
        ),
        (
            PermissionMode::Allow,
            PermissionMode::Read,
            PermissionMode::Read,
        ),
        (
            PermissionMode::Read,
            PermissionMode::Auto,
            PermissionMode::Ask,
        ),
        (
            PermissionMode::Auto,
            PermissionMode::Ask,
            PermissionMode::Ask,
        ),
    ] {
        assert_eq!(next(Sandbox::On, from), to(on), "{from:?}");
        assert_eq!(
            next(Sandbox::Unavailable, from),
            to(unavailable),
            "{from:?}"
        );
    }
    // A press that finds the sandbox unavailable says why once and stays;
    // the next passes over auto.
    let mut app = sandbox(Sandbox::On, PermissionMode::Read);
    assert_eq!(app.key(shift_tab()), to(PermissionMode::Auto));
    refuse(&mut app);
    let shown = finished(&mut app).join("\n");
    assert!(shown.contains("bubblewrap isn't installed"), "{shown}");
    assert!(!shown.contains("Mode:"), "{shown}");
    assert_eq!(app.key(shift_tab()), to(PermissionMode::Ask));
    // A switch typed later says so, as one Shift+Tab didn't make.
    submit(&mut app, "/permissions auto");
    in_mode(&mut app, PermissionMode::Auto);
    assert!(finished(&mut app).contains(&"Mode: auto".to_owned()));
}

#[test]
fn shift_tab_from_read_to_auto_says_nothing_and_leaves_the_sandbox_checked() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Read);
    assert_eq!(
        app.key(shift_tab()),
        Some(Command::SetMode(PermissionMode::Auto))
    );
    in_mode(&mut app, PermissionMode::Auto);
    assert_eq!(finished(&mut app), Vec::<String>::new());
    app.open_status();
    assert!(
        rows(&app, 80, 24)
            .iter()
            .any(|row| row == "  Sandbox  ready"),
        "{:#?}",
        rows(&app, 80, 24)
    );
}

#[test]
fn only_the_switch_shift_tab_asked_for_goes_without_a_line() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Ask);
    app.key(shift_tab());
    in_mode(&mut app, PermissionMode::Allow);
    in_mode(&mut app, PermissionMode::Ask);
    finished(&mut app);
    in_mode(&mut app, PermissionMode::Allow);
    assert!(finished(&mut app).contains(&"Mode: allow".to_owned()));
    // A press the engine refused is over too.
    let mut app = sandbox(Sandbox::On, PermissionMode::Read);
    app.key(shift_tab());
    refuse(&mut app);
    finished(&mut app);
    in_mode(&mut app, PermissionMode::Auto);
    assert!(finished(&mut app).contains(&"Mode: auto".to_owned()));
}

#[test]
fn the_switch_shows_auto_without_the_sandbox_and_hands_on_that_it_is_off() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Ask);
    sandbox_turned_off(&mut app);
    assert_eq!(app.mode(), Some(ModeChoice::AutoWithoutSandbox));
    assert_eq!(
        finished(&mut app)
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>(),
        [
            "Mode: auto",
            "The sandbox is off: commands run as you, without asking."
        ]
    );
    // From auto in the sandbox, the switch says only that it's off.
    let mut app = sandbox(Sandbox::On, PermissionMode::Auto);
    sandbox_turned_off(&mut app);
    assert_eq!(
        finished(&mut app)
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>(),
        ["The sandbox is off: commands run as you, without asking."]
    );
    app.open_status();
    assert!(
        rows(&app, 80, 24)
            .iter()
            .any(|row| row == "  Sandbox  off: auto runs commands as you"),
        "{:#?}",
        rows(&app, 80, 24)
    );
}

#[test]
fn the_footer_always_shows_auto_without_the_sandbox_in_the_warning_color() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Ask);
    sandbox_turned_off(&mut app);
    let now = std::time::Instant::now();
    for width in 12..=120 {
        let line = app.status.line(width, false, now);
        let warned: Vec<&str> = line
            .spans
            .iter()
            .filter(|span| span.style == Mark::NeedsYou.style())
            .map(|span| span.content.as_ref())
            .collect();
        assert!(
            warned == ["auto (no sandbox)"] || warned == ["no sandbox"],
            "{width}: {line}"
        );
    }
}

#[test]
fn the_modes_tab_opens_on_the_mode_in_force_and_enter_there_changes_nothing() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Allow);
    assert_eq!(submit(&mut app, "/permissions"), None);
    let shown = rows(&app, 80, 24);
    assert!(
        shown
            .iter()
            .any(|row| row
                == "❯ ● allow  Edits the workspace without asking; most commands still ask"),
        "{shown:#?}"
    );
    assert_eq!(app.key(key(KeyCode::Enter)), None);
    assert!(app.picker.is_none());
    assert_eq!(finished(&mut app), Vec::<String>::new());
}

#[test]
fn auto_found_unavailable_is_passed_over_and_auto_without_the_sandbox_stays() {
    let mut app = sandbox(Sandbox::Unavailable, PermissionMode::Allow);
    submit(&mut app, "/permissions");
    let shown = rows(&app, 80, 24);
    assert!(
        shown
            .iter()
            .any(|row| row == "    auto   sandbox unavailable: bubblewrap isn't installed"),
        "{shown:#?}"
    );
    app.key(key(KeyCode::Down));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AutoWithoutSandbox)
    );
    // A switch taken makes it available again.
    let mut app = sandbox(Sandbox::Unavailable, PermissionMode::Allow);
    in_mode(&mut app, PermissionMode::Auto);
    in_mode(&mut app, PermissionMode::Read);
    assert_eq!(
        app.key(shift_tab()),
        Some(Command::SetMode(PermissionMode::Auto))
    );
}

#[test]
fn from_auto_without_the_sandbox_the_auto_row_and_the_typed_mode_turn_it_on() {
    let mut app = without_sandbox();
    submit(&mut app, "/permissions");
    let shown = rows(&app, 80, 24);
    for row in [
        "    auto   Edits and runs commands in the sandbox unasked; asks to leave it",
        "❯ ● auto (no sandbox)  Edits the workspace and runs commands as you, unasked",
    ] {
        assert!(shown.iter().any(|shown| shown == row), "{shown:#?}");
    }
    app.key(key(KeyCode::Up));
    let auto = Some(Command::SetMode(PermissionMode::Auto));
    assert_eq!(app.key(key(KeyCode::Enter)), auto);
    assert_eq!(submit(&mut app, "/permissions auto"), auto);
    switched(&mut app, PermissionMode::Auto);
    assert_eq!(said(&mut app), ["Mode: auto", "● sandbox ready"]);
    assert_eq!(app.mode(), Some(PermissionMode::Auto.into()));
}

#[test]
fn a_refused_switch_back_leaves_the_mode_shown_and_is_remembered_past_it() {
    let mut app = without_sandbox();
    submit(&mut app, "/permissions auto");
    refuse(&mut app);
    assert!(!said(&mut app).join("\n").contains("Mode:"));
    assert_eq!(app.mode(), Some(ModeChoice::AutoWithoutSandbox));
    let status = |app: &mut App| {
        app.open_status();
        let shown = rows(app, 80, 24).join("\n");
        app.key(key(KeyCode::Esc));
        shown
    };
    assert!(status(&mut app).contains("Sandbox  off: auto runs commands as you"));
    // Entered again, the reason still dims the row, which the keys pass.
    sandbox_turned_off(&mut app);
    submit(&mut app, "/permissions");
    let shown = rows(&app, 80, 24).join("\n");
    assert!(
        shown.contains("    auto   sandbox unavailable: bubblewrap isn't installed"),
        "{shown}"
    );
    app.key(key(KeyCode::Up));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::SetMode(PermissionMode::Allow))
    );
    switched(&mut app, PermissionMode::Allow);
    let shown = status(&mut app);
    assert!(shown.contains("sandbox unavailable"), "{shown}");
}

/// A command the turn waits for, running where `sandbox` says.
fn foreground_command(sandbox: Runs) -> Vec<Event> {
    vec![
        record(RecordBody::ToolCall(ToolCall {
            op: Seq(50),
            call_id: "c".to_owned(),
            tool: "shell".to_owned(),
            args_display: String::new(),
        })),
        record(RecordBody::ToolIntent(ToolIntent {
            op: Seq(50),
            tool: "shell".to_owned(),
            args: serde_json::Map::new(),
            sandbox: Some(sandbox),
        })),
    ]
}

#[test]
fn leaving_auto_without_the_sandbox_says_what_still_runs_outside_it() {
    const PROJECT: &str = "Commands already running finish outside the sandbox; agents use it from their next command.";
    const WIDE: &str = "Commands already running finish outside the sandbox. Here, agents' next commands are refused; their file edits go on.";
    let agent = vec![in_background(CHILD, "worker-1")];
    let mut app = sandbox(Sandbox::On, PermissionMode::Auto);
    app.apply(&agent[0]);
    said(&mut app);
    switched(&mut app, PermissionMode::Ask);
    assert_eq!(said(&mut app), ["Mode: ask"], "it ran in the sandbox");
    let command = background_command(PARENT, 40, "npm run dev", ToolStatus::Ok);
    let mut ended = foreground_command(Runs::Outside);
    ended.push(record(RecordBody::ToolOutcome(ToolOutcome {
        op: Seq(50),
        status: ToolStatus::Ok,
        reason: None,
        error: None,
        exit: None,
        duration_ms: 1,
        result: String::new(),
        edit: None,
    })));
    let works = [
        (agent, true),
        (command, true),
        (foreground_command(Runs::Outside), true),
        (foreground_command(Runs::Sandboxed), false),
        (ended, false),
        (Vec::new(), false),
    ];
    for (wide, line) in [
        (None, PROJECT),
        (Some(WideFolder::Home), WIDE),
        (Some(WideFolder::Root), WIDE),
    ] {
        for ((work, says), by_key) in works.iter().flat_map(|work| [(work, false), (work, true)]) {
            let mut app = without_sandbox();
            app.wide_folder = wide;
            for event in work {
                app.apply(event);
            }
            said(&mut app);
            let first = if by_key {
                assert_eq!(press(&mut app), PermissionMode::Auto.into());
                "● sandbox ready"
            } else {
                switched(&mut app, PermissionMode::Ask);
                "Mode: ask"
            };
            let expected: Vec<&str> = iter::once(first).chain(says.then_some(line)).collect();
            assert_eq!(said(&mut app), expected, "by key: {by_key}");
            // Said once, and never on the way in.
            sandbox_turned_off(&mut app);
            assert!(!said(&mut app).contains(&line.to_owned()));
        }
    }
}

#[test]
fn tab_reads_the_rules_and_comes_back_to_the_modes() {
    use openclank_core::frontend::Permissions;

    let mut app = sandbox(Sandbox::On, PermissionMode::Ask);
    submit(&mut app, "/permissions");
    assert_eq!(app.key(key(KeyCode::Tab)), Some(Command::ShowPermissions));
    app.apply(&event(EventKind::Permissions(Permissions {
        mode: PermissionMode::Ask,
        rules: Vec::new(),
        problems: Vec::new(),
        switches: Vec::new(),
    })));
    assert!(
        rows(&app, 80, 24)
            .iter()
            .any(|row| row.starts_with("Rules"))
    );
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    assert!(
        rows(&app, 80, 24)
            .iter()
            .any(|row| row.starts_with("❯ ● ask")),
        "{:#?}",
        rows(&app, 80, 24)
    );
}

#[test]
fn the_modes_tab_as_drawn() {
    for (name, mut app) in [
        ("on", sandbox(Sandbox::On, PermissionMode::Ask)),
        (
            "unavailable",
            sandbox(Sandbox::Unavailable, PermissionMode::Ask),
        ),
        ("off", without_sandbox()),
    ] {
        submit(&mut app, "/permissions");
        for (width, height) in [(80, 24), (40, 16)] {
            assert_snapshot!(
                format!("modes_{name}_{width}x{height}"),
                rows(&app, width, height).join("\n")
            );
        }
    }
}
