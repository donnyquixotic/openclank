//! `/permissions`' Modes tab, the switch to auto without the sandbox, and
//! Shift+Tab's cycle.

use openclank_core::frontend::EventKind;
use openclank_core::record::{EngineError, ModeSet, PermissionMode};
use openclank_core::tools::command::AutoRuns;

use super::*;
use crate::mark::Mark;
use crate::testing::event;

/// What the engine records when bubblewrap is missing.
const REFUSED: &str = "sandbox unavailable: bubblewrap isn't installed. Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap), then switch to auto again; or run auto without the sandbox, as you: /permissions auto --no-sandbox in a session, or --no-sandbox at the start";

fn shift_tab() -> KeyEvent {
    KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
}

fn in_mode(app: &mut App, mode: PermissionMode) {
    app.apply(&record(RecordBody::Mode(ModeSet { mode })));
}

/// An interface whose sandbox is on, off or found unavailable, in `mode`.
fn sandbox(state: Sandbox, mode: PermissionMode) -> App {
    let mut app = match state {
        Sandbox::Off => app().with_auto(AutoRuns::Unsandboxed),
        Sandbox::On | Sandbox::Unavailable => app(),
    };
    in_mode(&mut app, mode);
    if state == Sandbox::Unavailable {
        refuse(&mut app);
    }
    finished(&mut app);
    app
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sandbox {
    On,
    Unavailable,
    Off,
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
fn of_what_is_typed_or_picked_only_the_command_and_the_last_row_turn_the_sandbox_off() {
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

/// Presses Shift+Tab, and takes in what the engine answers when it can do
/// what was asked: what was asked.
fn press(app: &mut App) -> Command {
    let sent = app.key(shift_tab()).unwrap();
    match &sent {
        Command::SetModeInSandbox(mode) => {
            app.apply(&event(EventKind::AutoRuns(AutoRuns::Sandboxed)));
            in_mode(app, *mode);
        }
        Command::AutoWithoutSandbox => sandbox_turned_off(app),
        other => panic!("{other:?}"),
    }
    sent
}

fn to(mode: PermissionMode) -> Command {
    Command::SetModeInSandbox(mode)
}

#[test]
fn shift_tab_goes_through_all_five_and_only_the_last_has_the_sandbox_off() {
    use PermissionMode::{Allow, Ask, Auto, Read};
    let lap = [
        to(Allow),
        to(Read),
        to(Auto),
        Command::AutoWithoutSandbox,
        to(Ask),
    ];
    let mut app = sandbox(Sandbox::On, Ask);
    for _ in 0..2 {
        for step in &lap {
            assert_eq!(&press(&mut app), step);
            assert_eq!(app.sandbox_off(), *step == lap[3], "{step:?}");
        }
    }
    // Launched without the sandbox, or switched to auto without it, the
    // first press turns it back on, wherever it starts.
    for (from, first) in [(Ask, Allow), (Allow, Read), (Read, Auto), (Auto, Ask)] {
        let mut app = sandbox(Sandbox::Off, from);
        assert_eq!(press(&mut app), to(first), "{from:?}");
        assert!(!app.sandbox_off());
    }
}

#[test]
fn shift_tab_passes_over_auto_while_the_sandbox_is_unavailable() {
    use PermissionMode::{Allow, Ask, Auto, Read};
    let mut app = sandbox(Sandbox::On, Read);
    // The press that finds out says why and stays.
    assert_eq!(app.key(shift_tab()), Some(to(Auto)));
    refuse(&mut app);
    let shown = finished(&mut app).join("\n");
    assert!(shown.contains("bubblewrap isn't installed"), "{shown}");
    for _ in 0..2 {
        for step in [Command::AutoWithoutSandbox, to(Ask), to(Allow), to(Read)] {
            assert_eq!(press(&mut app), step);
        }
    }
    let shown = finished(&mut app).join("\n");
    assert!(!shown.contains("Mode:"), "{shown}");
    // A switch typed later says so, as one Shift+Tab didn't make.
    submit(&mut app, "/permissions auto");
    in_mode(&mut app, Auto);
    assert!(finished(&mut app).contains(&"Mode: auto".to_owned()));
}

#[test]
fn the_sandbox_shows_as_off_in_every_mode_while_it_cannot_be_turned_back_on() {
    let mut app = sandbox(Sandbox::Off, PermissionMode::Auto);
    // The engine switches the mode, and says nothing of the sandbox.
    for mode in [
        PermissionMode::Ask,
        PermissionMode::Allow,
        PermissionMode::Read,
    ] {
        assert_eq!(app.key(shift_tab()), Some(to(mode)));
        in_mode(&mut app, mode);
        app.open_status();
        assert!(
            rows(&app, 80, 24).contains(&"  Sandbox  off: auto runs commands as you".to_owned()),
            "{:#?}",
            rows(&app, 80, 24)
        );
        app.key(key(KeyCode::Esc));
    }
    assert_eq!(app.key(shift_tab()), Some(to(PermissionMode::Auto)));
    refuse(&mut app);
    assert_eq!(app.key(shift_tab()), Some(Command::AutoWithoutSandbox));
}

#[test]
fn shift_tab_goes_on_to_ask_where_auto_never_starts() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Read);
    // Your home directory refuses auto in the sandbox and without it.
    assert_eq!(app.key(shift_tab()), Some(to(PermissionMode::Auto)));
    refuse(&mut app);
    assert_eq!(app.key(shift_tab()), Some(Command::AutoWithoutSandbox));
    refuse(&mut app);
    for step in [
        PermissionMode::Ask,
        PermissionMode::Allow,
        PermissionMode::Read,
        PermissionMode::Ask,
    ] {
        assert_eq!(press(&mut app), to(step));
    }
}

#[test]
fn shift_tab_says_the_sandbox_is_off_once_each_time_it_turns_it_off() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Auto);
    for _ in 0..2 {
        press(&mut app);
        assert_eq!(
            finished(&mut app)
                .into_iter()
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>(),
            ["The sandbox is off: commands run as you, without asking."]
        );
        for _ in 0..4 {
            press(&mut app);
        }
        assert_eq!(finished(&mut app), Vec::<String>::new());
    }
}

#[test]
fn shift_tab_into_auto_says_nothing_and_leaves_the_sandbox_checked() {
    let mut app = sandbox(Sandbox::On, PermissionMode::Read);
    assert_eq!(app.key(shift_tab()), Some(to(PermissionMode::Auto)));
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
    assert!(!app.sandbox_off());
    sandbox_turned_off(&mut app);
    assert!(app.sandbox_off());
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
    assert_eq!(app.key(shift_tab()), Some(to(PermissionMode::Auto)));
}

#[test]
fn without_the_sandbox_auto_is_one_row_that_says_it_runs_as_you() {
    let mut app = sandbox(Sandbox::Off, PermissionMode::Ask);
    submit(&mut app, "/permissions");
    let shown = rows(&app, 80, 24);
    assert!(
        shown
            .iter()
            .any(|row| row == "    auto   Edits the workspace and runs commands as you, unasked"),
        "{shown:#?}"
    );
    assert!(!shown.iter().any(|row| row.contains("auto (no sandbox)  ")));
    app.key(key(KeyCode::End));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::SetMode(PermissionMode::Auto))
    );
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
    for (name, state) in [
        ("on", Sandbox::On),
        ("unavailable", Sandbox::Unavailable),
        ("off", Sandbox::Off),
    ] {
        let mut app = sandbox(state, PermissionMode::Ask);
        submit(&mut app, "/permissions");
        for (width, height) in [(80, 24), (40, 16)] {
            assert_snapshot!(
                format!("modes_{name}_{width}x{height}"),
                rows(&app, width, height).join("\n")
            );
        }
    }
}
