//! `/permissions`' Modes tab, the switch to auto without the sandbox, and
//! Shift+Tab's cycle.

use openclank_core::frontend::EventKind;
use openclank_core::record::{EngineError, ModeSet, PermissionMode};
use openclank_core::tools::command::AutoRuns;

use super::*;
use crate::mark::Mark;
use crate::testing::event;

/// What the engine records when bubblewrap is missing.
const REFUSED: &str = "sandbox unavailable: bubblewrap isn't installed. Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap), then switch to auto again; or run auto without the sandbox, as you: start with --no-sandbox, or pick auto (no sandbox) in /permissions";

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
    app.apply(&event(EventKind::SandboxOff));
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
fn shift_tab_never_turns_the_sandbox_off_from_any_mode() {
    for state in [Sandbox::On, Sandbox::Unavailable, Sandbox::Off] {
        for start in [
            PermissionMode::Read,
            PermissionMode::Ask,
            PermissionMode::Allow,
            PermissionMode::Auto,
        ] {
            let mut app = sandbox(state, start);
            for _ in 0..12 {
                let sent = app.key(shift_tab());
                let Some(Command::SetMode(mode)) = sent else {
                    panic!("{state:?} from {start:?}: {sent:?}");
                };
                in_mode(&mut app, mode);
            }
        }
    }
}

#[test]
fn shift_tab_reaches_auto_last_and_only_while_the_sandbox_can_be_had() {
    let next = |state, from| sandbox(state, from).key(shift_tab());
    let to = |mode| Some(Command::SetMode(mode));
    for (from, on, unavailable, off) in [
        (
            PermissionMode::Ask,
            PermissionMode::Allow,
            PermissionMode::Allow,
            PermissionMode::Allow,
        ),
        (
            PermissionMode::Allow,
            PermissionMode::Read,
            PermissionMode::Read,
            PermissionMode::Read,
        ),
        (
            PermissionMode::Read,
            PermissionMode::Auto,
            PermissionMode::Ask,
            PermissionMode::Ask,
        ),
        (
            PermissionMode::Auto,
            PermissionMode::Ask,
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
        assert_eq!(next(Sandbox::Off, from), to(off), "{from:?}");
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
fn shift_tab_into_auto_says_nothing_and_leaves_the_sandbox_checked() {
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
    assert_eq!(
        app.key(shift_tab()),
        Some(Command::SetMode(PermissionMode::Auto))
    );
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
