//! Tab in `/model`'s list: the model picked for this session and saved as
//! the default for new ones.

use insta::assert_snapshot;
use openclank_core::record::Binding;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::*;
use crate::app::ModelDetails;
use crate::testing::switched;

/// Sends `line` as typed at the prompt, and forgets what it printed.
fn send(app: &mut App, line: &str) {
    app.paste(line);
    assert_eq!(press(app, KeyCode::Enter), None);
    notices(app);
}

fn switch(model: &str) -> Command {
    Command::SetModel(Binding {
        endpoint: "openrouter".to_owned(),
        model: model.to_owned(),
        effort: None,
    })
}

/// [`app`] on `file` with `/model` open: [`MODEL`], in force and selected,
/// then [`NEXT`].
fn listed(file: &File) -> App {
    let mut app = app(file).with_screen(Screen::Scrollback);
    send(&mut app, "/model");
    app
}

/// A file whose default is `name`.
fn defaulting_to(name: &str) -> File {
    File::holding(Values {
        model: Some(model(name)),
        ..Values::default()
    })
}

fn drawn(app: &App, width: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
    terminal
        .draw(|frame| {
            app.draw(frame, frame.area(), Screen::Scrollback);
        })
        .unwrap();
    terminal.backend().to_string()
}

#[test]
fn tab_on_another_model_switches_to_it_and_saves_it_as_the_default() {
    let file = defaulting_to(MODEL);
    let mut app = listed(&file);
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(press(&mut app, KeyCode::Tab), Some(switch("vendor/next")));
    assert!(app.picker.is_none(), "closed once picked");
    assert_eq!(file.saved(), [Change::Model(model(NEXT))]);
    app.apply(&record(switched("vendor/next")));
    assert_eq!(
        notices(&mut app),
        [
            "Default model for new sessions: openrouter/vendor/next.",
            "",
            "switched to openrouter/vendor/next, from the next turn"
        ]
    );
}

#[test]
fn tab_on_the_model_in_force_saves_it_and_names_the_same_model() {
    let file = defaulting_to(NEXT);
    let mut app = listed(&file);
    // The session records nothing for the model it is on, so nothing more
    // is said.
    assert_eq!(press(&mut app, KeyCode::Tab), Some(switch("vendor/model")));
    assert_eq!(file.saved(), [Change::Model(model(MODEL))]);
    assert_eq!(
        notices(&mut app),
        ["Default model for new sessions: openrouter/vendor/model."]
    );
}

#[test]
fn enter_and_a_typed_model_switch_without_saving() {
    let file = defaulting_to(MODEL);
    let mut app = listed(&file);
    assert_eq!(pick(&mut app, 1), Some(switch("vendor/next")));
    assert_eq!(file.saved(), []);
    app.paste("/model openrouter/vendor/next");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(switch("vendor/next")));
    assert_eq!(file.saved(), []);
}

#[test]
fn a_default_that_cant_be_saved_says_why_and_the_session_still_switches() {
    let file = File {
        refuses: Some("config.toml: Permission denied"),
        ..defaulting_to(MODEL)
    };
    let mut app = listed(&file);
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(press(&mut app, KeyCode::Tab), Some(switch("vendor/next")));
    assert_eq!(
        notices(&mut app),
        ["Not saved: config.toml: Permission denied"]
    );
}

#[test]
fn without_a_configuration_directory_tab_says_so_and_still_switches() {
    let mut app = App::new(Arc::default()).with_models(vec![model(NEXT)]);
    send(&mut app, "/model");
    assert_eq!(press(&mut app, KeyCode::Tab), Some(switch("vendor/next")));
    assert_eq!(
        notices(&mut app),
        ["There's no configuration directory to keep a default in."]
    );
}

#[test]
fn a_model_the_configuration_doesnt_list_cant_be_the_default() {
    let file = defaulting_to(MODEL);
    let mut app = app(&file);
    app.apply(&record(switched("vendor/other")));
    send(&mut app, "/model");
    assert_eq!(press(&mut app, KeyCode::Tab), Some(switch("vendor/other")));
    assert_eq!(file.saved(), []);
    assert_eq!(
        notices(&mut app),
        [
            "",
            "openrouter/vendor/other isn't in your configuration, so it can't be the default."
        ]
    );
}

#[test]
fn tab_picks_the_match_a_filter_selects_and_nothing_when_none_matches() {
    let file = defaulting_to(MODEL);
    let mut app = listed(&file);
    app.paste("nextx");
    assert_eq!(press(&mut app, KeyCode::Tab), None);
    assert!(app.picker.is_some(), "still open");
    assert_eq!(file.saved(), []);
    assert_eq!(press(&mut app, KeyCode::Backspace), None);
    assert_eq!(
        list(&app).last().unwrap(),
        "↑↓ to move, Enter to pick, Tab to pick as default, type to filter, Esc to clear"
    );
    assert_eq!(press(&mut app, KeyCode::Tab), Some(switch("vendor/next")));
    assert_eq!(file.saved(), [Change::Model(model(NEXT))]);
}

#[test]
fn the_list_marks_the_default_the_file_names_when_it_opens() {
    let file = defaulting_to(MODEL);
    let mut app = app(&file)
        .with_screen(Screen::Scrollback)
        .with_model_details(|of| {
            Some(ModelDetails {
                prices: Some(("2".parse().unwrap(), "10".parse().unwrap())),
                context: 200_000,
                recommended: *of == model(MODEL),
            })
        });
    send(&mut app, "/model");
    assert_eq!(
        list(&app)[2..],
        [
            "❯ ● openrouter/vendor/model  $2/$10  200k  recommended  default",
            "    openrouter/vendor/next   $2/$10  200k",
            "↑↓ to move, Enter to pick, Tab to pick as default, type to filter, Esc to close"
        ]
    );
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert!(press(&mut app, KeyCode::Tab).is_some());
    send(&mut app, "/model");
    assert_eq!(
        list(&app)[2..4],
        [
            "❯ ● openrouter/vendor/model  $2/$10  200k  recommended",
            "    openrouter/vendor/next   $2/$10  200k               default"
        ]
    );
    assert_snapshot!("the_model_list_at_80", drawn(&app, 80));
    assert_snapshot!("the_model_list_at_44", drawn(&app, 44));
}

#[test]
fn tab_in_the_other_lists_neither_picks_nor_saves() {
    let file = defaulting_to(MODEL);
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(list(&app)[0], "Default model");
    for command in ["", "/theme", "/fork"] {
        if !command.is_empty() {
            app.picker = None;
            send(&mut app, command);
        }
        let before = list(&app);
        assert_eq!(press(&mut app, KeyCode::Down), None);
        let moved = list(&app);
        assert_eq!(press(&mut app, KeyCode::Tab), None, "{command}");
        assert_eq!(list(&app), moved, "{command} stays as it was");
        assert!(!before.last().unwrap().contains("Tab"), "{before:?}");
        assert_eq!(file.saved(), []);
    }
}
