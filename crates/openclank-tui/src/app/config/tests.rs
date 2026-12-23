use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use openclank_core::frontend::{Command, EventKind, ModelRole, View};
use openclank_core::permissions::ModeChoice;
use openclank_core::provider::ModelRef;
use openclank_core::record::{Effort, ModeSet, PermissionMode, RecordBody};
use openclank_core::tools::command::AutoRuns;
use openclank_core::tools::mcp::CONTEXT7_KEY_HINT;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::App;
use crate::row::Row;
use crate::settings::{Change, Personal, Screen, ServersChanged, Values};
use crate::testing::{OP, event, header, record};

const MODEL: &str = "openrouter/vendor/model";
const NEXT: &str = "openrouter/vendor/next";
/// A model that reasons but isn't among the ones `/model` lists.
const OTHER: &str = "openrouter/vendor/other";

/// A configuration file in memory: what it holds, what was saved to it,
/// whether saving fails, and the words each change to its servers was
/// asked with.
#[derive(Clone)]
struct File {
    holds: Rc<RefCell<Result<Values, String>>>,
    saved: Rc<RefCell<Vec<Change>>>,
    refuses: Option<&'static str>,
    servers: Rc<RefCell<Vec<Vec<String>>>>,
}

impl File {
    fn holding(values: Values) -> Self {
        Self {
            holds: Rc::new(RefCell::new(Ok(values))),
            saved: Rc::default(),
            refuses: None,
            servers: Rc::default(),
        }
    }

    fn saved(&self) -> Vec<Change> {
        self.saved.borrow().clone()
    }
}

impl Personal for File {
    fn read(&self) -> Result<Values, String> {
        self.holds.borrow().clone()
    }

    fn save(&self, change: &Change) -> Result<(), String> {
        if let Some(reason) = self.refuses {
            return Err(reason.to_owned());
        }
        self.saved.borrow_mut().push(change.clone());
        let mut holds = self.holds.borrow_mut();
        let values = holds.as_mut().unwrap();
        match change.clone() {
            Change::Model(model) => values.model = Some(model),
            Change::Mode(mode) => values.mode = Some(mode),
            Change::Effort(effort) => values.effort = effort,
            Change::Output(view) => values.output = view,
            Change::Planner(model) => values.planner = model,
            Change::Reviewer(model) => values.reviewer = model,
            Change::Agents(model) => values.agents = model,
            Change::Fallback(model) => values.fallback = model,
            Change::Network(network) => values.network = network,
            Change::MaxAgents(count) => values.max_agents = count,
            Change::Screen(screen) => values.screen = screen,
            Change::Theme(theme) => values.theme = theme,
            Change::Usage(usage) => values.usage = usage,
        }
        Ok(())
    }

    /// Adds the server the second word names, or refuses as
    /// [`File::refuses`] says.
    fn change_servers(&self, words: &[String]) -> Result<ServersChanged, String> {
        self.servers.borrow_mut().push(words.to_vec());
        match self.refuses {
            Some(reason) => Err(reason.to_owned()),
            None => Ok(ServersChanged::Added {
                name: words[1].clone(),
                allowed: false,
                note: None,
            }),
        }
    }
}

fn model(name: &str) -> ModelRef {
    name.parse().unwrap()
}

/// A session on [`MODEL`], which reasons, that can switch to [`NEXT`],
/// which doesn't, with `file` as its configuration; [`OTHER`] reasons too.
fn app(file: &File) -> App {
    let mut app = App::new(Arc::default())
        .with_personal(Box::new(file.clone()))
        .with_models(vec![model(MODEL), model(NEXT)])
        .with_reasoning(|reasons| [model(MODEL), model(OTHER)].contains(reasons))
        .with_details(vec![
            "configuration: ~/.config/openclank/config.toml".to_owned(),
        ]);
    app.apply(&record(header("vendor/model")));
    app
}

fn press(app: &mut App, code: KeyCode) -> Option<Command> {
    app.key(KeyEvent::new(code, KeyModifiers::NONE))
}

/// Opens `/config`.
fn open(app: &mut App) {
    app.paste("/config");
    assert_eq!(press(app, KeyCode::Enter), None);
}

/// Moves `down` lines in the open list and presses Enter.
fn pick(app: &mut App, down: usize) -> Option<Command> {
    for _ in 0..down {
        assert_eq!(press(app, KeyCode::Down), None);
    }
    press(app, KeyCode::Enter)
}

/// The open list, as drawn.
fn list(app: &App) -> Vec<String> {
    match &app.picker {
        Some(super::Open::Picker(picker, _)) => picker
            .rows(80, app.typing_reaches_input(), &app.redactor)
            .iter()
            .map(Row::text)
            .collect(),
        _ => Vec::new(),
    }
}

fn notices(app: &mut App) -> Vec<String> {
    app.take_finished(100)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn config_opens_its_config_tab_of_the_thirteen_settings_ten_at_a_time_printing_nothing() {
    let file = File::holding(Values {
        model: Some(model(MODEL)),
        agents: Some(model(NEXT)),
        ..Values::default()
    });
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(notices(&mut app), Vec::<String>::new(), "nothing printed");
    assert_eq!(
        list(&app),
        [
            " Config   Status ",
            "❯ Default model    openrouter/vendor/model",
            "  Default mode     ask",
            "  Effort           model default",
            "  Output           normal",
            "  Planner          use fallback: session model",
            "  Reviewer         use fallback: agents model (openrouter/vendor/next)",
            "  Agents           openrouter/vendor/next",
            "  Fallback model   none",
            "  Sandbox network  off",
            "  Screen           fullscreen",
            "↑↓ to move, Enter to pick, Tab switches, Esc or type to close (1 of 13)",
        ]
    );
    assert_eq!(press(&mut app, KeyCode::End), None);
    let shown = list(&app);
    assert_eq!(shown[10], "❯ Agents at once   6");
    assert_eq!(
        shown[11],
        "↑↓ to move, Enter to pick, Tab switches, Esc or type to close (13 of 13)"
    );
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(press(&mut app, KeyCode::Home), None);
    assert_eq!(pick(&mut app, 2), None);
    assert_eq!(
        file.saved(),
        [Change::MaxAgents(std::num::NonZeroUsize::new(3).unwrap())]
    );
}

#[test]
fn a_picked_value_is_saved_and_shown_and_esc_closes_the_choices_then_the_panel() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(list(&app)[1], "❯ Default model    not set");
    assert_eq!(pick(&mut app, 1), None);
    assert_eq!(
        list(&app),
        [
            "Default mode",
            "Applies from the next start. The mode in force stays, also after /clear.",
            "  read",
            "❯ ask",
            "  allow",
            "  auto",
            "  auto (no sandbox)",
            "↑↓ to move, Enter to pick, Esc or type to close",
        ]
    );
    assert_eq!(pick(&mut app, 3), None, "the session keeps its mode");
    assert_eq!(file.saved(), [Change::Mode(ModeChoice::AutoWithoutSandbox)]);
    assert_eq!(list(&app)[2], "❯ Default mode     auto (no sandbox)");
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(list(&app)[0], "Default mode");
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert_eq!(list(&app)[2], "❯ Default mode     auto (no sandbox)");
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.picker.is_none());
    assert_eq!(file.saved().len(), 1);
}

#[test]
fn effort_offers_the_levels_of_a_model_that_reasons_and_applies_from_the_next_turn() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 2), None);
    assert_eq!(
        list(&app)[1..6],
        ["❯ model default", "  low", "  medium", "  high", "  max"]
    );
    assert_eq!(
        pick(&mut app, 3),
        Some(Command::SetEffort(Some(Effort::High)))
    );
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(press(&mut app, KeyCode::Home), None);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SetEffort(None))
    );
    assert_eq!(
        file.saved(),
        [Change::Effort(Some(Effort::High)), Change::Effort(None)]
    );
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    app.apply(&record(header("vendor/next")));
    open(&mut app);
    assert_eq!(pick(&mut app, 2), None);
    assert_eq!(
        list(&app)[1..],
        [
            "❯ model default",
            "↑↓ to move, Enter to pick, Esc or type to close"
        ]
    );
}

#[test]
fn effort_offers_the_levels_of_a_session_model_that_reasons_outside_the_model_list() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    app.apply(&record(header("vendor/other")));
    open(&mut app);
    assert_eq!(pick(&mut app, 2), None);
    assert_eq!(list(&app)[5], "  max");
    assert_eq!(
        pick(&mut app, 4),
        Some(Command::SetEffort(Some(Effort::Max)))
    );
}

#[test]
fn theme_picks_from_the_files_theme_saves_the_choice_and_applies_it_at_once() {
    use crate::theme::{self, Role, Theme};
    let file = File::holding(Values {
        theme: Theme::Light,
        ..Values::default()
    });
    let mut app = app(&file);
    app.paste("/theme");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(
        list(&app),
        [
            "Theme:",
            "    auto",
            "    dark",
            "❯ ● light",
            "    terminal",
            "↑↓ to move, Enter to pick, Esc or type to close"
        ]
    );
    assert_eq!(press(&mut app, KeyCode::Down), None);
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(file.saved(), [Change::Theme(Theme::Terminal)]);
    assert!(app.picker.is_none(), "closed once picked");
    assert_eq!(
        theme::style(Role::Finished).fg,
        Some(ratatui::style::Color::Green),
        "the terminal's own colours, at once"
    );
}

#[test]
fn the_view_applies_at_once() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 3), None);
    assert_eq!(pick(&mut app, 1), None);
    assert_eq!(file.saved(), [Change::Output(View::Verbose)]);
    app.apply(&event(EventKind::ReasoningDelta {
        op: OP,
        attempt: 1,
        text: "Checking the tests.".to_owned(),
    }));
    let live = app.transcript.live();
    assert_eq!(live[0].last().unwrap().text(), "Checking the tests.");
}

#[test]
fn a_role_set_to_its_fallback_has_its_key_removed() {
    let file = File::holding(Values {
        agents: Some(model(NEXT)),
        ..Values::default()
    });
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 6), None);
    assert_eq!(
        list(&app)[1..5],
        [
            "Filter: ",
            "  use fallback: session model",
            "  openrouter/vendor/model",
            "❯ openrouter/vendor/next"
        ]
    );
    assert_eq!(press(&mut app, KeyCode::Home), None);
    assert_eq!(pick(&mut app, 0), Some(set(ModelRole::Agents, None)));
    assert_eq!(file.saved(), [Change::Agents(None)]);
    assert_eq!(
        list(&app)[6],
        "❯ Agents           use fallback: session model"
    );
}

/// What sets `role` to the model `name` in the running session.
fn set(role: ModelRole, name: Option<&str>) -> Command {
    let model = name.map(model);
    Command::SetRole { role, model }
}

#[test]
fn a_planner_or_reviewer_picked_is_saved_and_applies_to_this_session() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 4), None);
    assert_eq!(pick(&mut app, 2), Some(set(ModelRole::Planner, Some(NEXT))));
    assert_eq!(pick(&mut app, 1), None);
    assert_eq!(
        pick(&mut app, 1),
        Some(set(ModelRole::Reviewer, Some(MODEL)))
    );
    assert_eq!(
        file.saved(),
        [
            Change::Planner(Some(model(NEXT))),
            Change::Reviewer(Some(model(MODEL)))
        ]
    );
}

#[test]
fn the_fallback_model_is_none_until_one_is_picked() {
    let file = File::holding(Values {
        model: Some(model(MODEL)),
        ..Values::default()
    });
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 7), None);
    assert_eq!(
        list(&app)[1..4],
        ["Filter: ", "❯ none", "  openrouter/vendor/model"]
    );
    assert_eq!(
        pick(&mut app, 1),
        Some(set(ModelRole::Fallback, Some(MODEL)))
    );
    assert_eq!(file.saved(), [Change::Fallback(Some(model(MODEL)))]);
    assert!(list(&app).contains(&"❯ Fallback model   openrouter/vendor/model".to_owned()));
}

#[test]
fn turning_the_network_on_reaches_the_next_sandboxed_command_and_the_status_line() {
    let file = File::holding(Values::default());
    let mut app = app(&file).with_auto(AutoRuns::Sandboxed);
    app.apply(&record(RecordBody::Mode(ModeSet {
        mode: PermissionMode::Auto,
    })));
    open(&mut app);
    assert_eq!(pick(&mut app, 8), None);
    assert_eq!(pick(&mut app, 1), Some(Command::SetNetwork(true)));
    assert_eq!(file.saved(), [Change::Network(true)]);
    app.apply(&event(EventKind::AutoRuns(AutoRuns::SandboxedWithNetwork)));
    assert!(
        app.status
            .line(120, false, std::time::Instant::now())
            .to_string()
            .contains("auto (network)")
    );
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(press(&mut app, KeyCode::Home), None);
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(Command::SetNetwork(false))
    );
    app.apply(&event(EventKind::AutoRuns(AutoRuns::Sandboxed)));
    assert!(
        !app.status
            .line(120, false, std::time::Instant::now())
            .to_string()
            .contains("network")
    );
}

#[test]
fn a_failed_save_changes_nothing_and_says_why() {
    let file = File {
        refuses: Some("config.toml: Permission denied"),
        ..File::holding(Values::default())
    };
    let mut app = app(&file).with_auto(AutoRuns::Sandboxed);
    open(&mut app);
    notices(&mut app);
    assert_eq!(pick(&mut app, 8), None);
    assert_eq!(pick(&mut app, 1), None, "the network isn't turned on");
    assert_eq!(app.status.auto, AutoRuns::Sandboxed);
    assert_eq!(
        notices(&mut app),
        ["Not saved: config.toml: Permission denied"]
    );
    assert!(
        list(&app).contains(&"❯ Sandbox network  off".to_owned()),
        "{:?}",
        list(&app)
    );
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(pick(&mut app, 2), None);
    app.apply(&event(EventKind::ReasoningDelta {
        op: OP,
        attempt: 1,
        text: "Checking.".to_owned(),
    }));
    assert!(app.transcript.live().is_empty(), "the view stays normal");
}

#[test]
fn the_screen_switches_at_once() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 9), None);
    assert_eq!(pick(&mut app, 1), None);
    assert_eq!(file.saved(), [Change::Screen(Screen::Scrollback)]);
    assert_eq!(app.screen(), Screen::Scrollback);
    let refusing = File {
        refuses: Some("config.toml: Permission denied"),
        ..File::holding(Values::default())
    };
    let mut refused = self::app(&refusing);
    open(&mut refused);
    assert_eq!(pick(&mut refused, 8), None);
    assert_eq!(pick(&mut refused, 1), None);
    assert_eq!(
        refused.screen(),
        Screen::Fullscreen,
        "a failed save doesn't switch"
    );
}

#[test]
fn a_file_that_cant_be_read_is_reported_and_nothing_opens() {
    let file = File::holding(Values::default());
    *file.holds.borrow_mut() = Err("config.toml, line 3: expected `=`".to_owned());
    let mut app = app(&file);
    open(&mut app);
    assert!(app.picker.is_none());
    assert!(notices(&mut app).contains(
        &"The settings can't be changed until the file is fixed: config.toml, line 3: expected `=`"
            .to_owned()
    ));
}

#[test]
fn tab_switches_to_the_status_tab_of_the_version_model_sandbox_and_files() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(press(&mut app, KeyCode::Tab), None);
    let status = list(&app);
    assert_eq!(status[0], " Config   Status ");
    assert_eq!(
        status[1],
        format!("  Version  {}", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(status[2], "  Model    openrouter/vendor/model");
    assert_eq!(status[3], "  Sandbox  checked when you switch to auto");
    assert_eq!(
        status[4],
        "  configuration: ~/.config/openclank/config.toml"
    );
    assert_eq!(press(&mut app, KeyCode::Enter), None, "nothing to pick");
    assert_eq!(press(&mut app, KeyCode::Left), None);
    assert!(list(&app)[1].starts_with("❯ Default model"));
    assert_eq!(press(&mut app, KeyCode::Right), None);
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert!(app.picker.is_none());
}

#[test]
fn the_selection_stays_in_view_at_44_by_14() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    let shown = |app: &App| {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(44, 14)).unwrap();
        terminal
            .draw(|frame| {
                app.draw(frame, frame.area(), Screen::Scrollback);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<String>>()
    };
    for (key, selected) in [
        (None, "❯ Default model"),
        (Some(KeyCode::Down), "❯ Default mode"),
        (Some(KeyCode::End), "❯ Agents at once"),
    ] {
        if let Some(key) = key {
            assert_eq!(press(&mut app, key), None);
        }
        let rows = shown(&app);
        assert!(
            rows.iter().any(|row| row.starts_with(selected)),
            "{selected}: {rows:#?}"
        );
    }
}

/// What's kept for later sessions.
struct Kept(Rc<RefCell<Vec<String>>>);

impl crate::settings::Prompts for Kept {
    fn keep(&self, text: &str) -> Result<(), String> {
        self.0.borrow_mut().push(text.to_owned());
        Ok(())
    }
}

#[test]
fn mcp_changes_your_servers_then_opens_this_session_again_keeping_an_env_line_nowhere() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    // What the model writes or what's given back to the input changes
    // nothing.
    app.apply(&crate::testing::delta(1, "/mcp add files -- run\n"));
    app.apply(&record(RecordBody::InputReturned(
        openclank_core::record::InputReturned {
            inputs: Vec::new(),
            text: "/mcp add files -- run".to_owned(),
        },
    )));
    app.apply(&crate::testing::turn_started());
    app.paste("\n");
    assert_eq!(press(&mut app, KeyCode::Enter), None, "a turn runs");
    assert!(file.servers.borrow().is_empty());

    let kept = Rc::new(RefCell::new(Vec::new()));
    let mut app = self::app(&file).with_prompts(Box::new(Kept(Rc::clone(&kept))), Vec::new());
    app.paste("/mcp add files --env TOKEN=s3cret -- run");
    assert_eq!(press(&mut app, KeyCode::Enter), Some(Command::Quit));
    assert_eq!(
        *file.servers.borrow(),
        [["add", "files", "--env", "TOKEN=s3cret", "--", "run"]]
    );
    let added = ServersChanged::Added {
        name: "files".to_owned(),
        allowed: false,
        note: None,
    };
    assert_eq!(app.next(), Some(&crate::app::Next::Reopen(added)));
    app.paste("/mcp add web --url https://mcp.example.com/mcp?token=s3cret");
    press(&mut app, KeyCode::Enter);
    assert!(kept.borrow().is_empty(), "{:?}", kept.borrow());
    press(&mut app, KeyCode::Up);
    assert!(!format!("{:?}", app.input.text()).contains("s3cret"));
}

#[test]
fn mcp_says_why_nothing_changed_and_what_the_session_opened_again_found() {
    let mut file = File::holding(Values::default());
    file.refuses = Some("`--env` takes KEY=VALUE.");
    let mut app = app(&file);
    app.paste("/mcp add files --env TOKEN -- run");
    assert_eq!(press(&mut app, KeyCode::Enter), None);
    assert_eq!(app.next(), None);
    assert_eq!(notices(&mut app), ["`--env` takes KEY=VALUE."]);

    let failed = crate::app::McpStart::Failed("npx: not found".to_owned());
    let mut app = App::new(Arc::default()).with_start(&crate::app::Start {
        folder: "~/src/demo".to_owned(),
        model: openclank_core::record::Binding {
            endpoint: "echo".to_owned(),
            model: "echo".to_owned(),
            effort: None,
        },
        model_note: None,
        offer_init: false,
        mcp: vec![
            ("files".to_owned(), crate::app::McpStart::Started(14)),
            ("jira".to_owned(), failed),
        ],
        sandbox: crate::app::SandboxCheck::NotChecked,
        wide_folder: None,
        copied: None,
    });
    app.take_finished(300);
    let added = |name: &str| ServersChanged::Added {
        name: name.to_owned(),
        allowed: false,
        note: None,
    };
    app.servers_changed(&added("files"));
    app.servers_changed(&added("jira"));
    app.servers_changed(&ServersChanged::Removed {
        name: "notes".to_owned(),
        rule: true,
    });
    let said: Vec<String> = app
        .take_finished(300)
        .iter()
        .map(ToString::to_string)
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(
        said,
        [
            "Added MCP server `files`: started, 14 tools.",
            "Added MCP server `jira`; it didn't start: npx: not found. /mcp remove jira takes it out. The other MCP servers started again.",
            "Removed MCP server `notes`, and the rule that allowed its tools. The other MCP servers started again.",
        ]
    );
}

#[test]
fn mcp_context7_without_a_key_says_where_the_key_goes() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    app.servers_changed(&ServersChanged::Added {
        name: "context7".to_owned(),
        allowed: true,
        note: Some(CONTEXT7_KEY_HINT),
    });
    let said = notices(&mut app).join(" ");
    assert!(
        said.starts_with("Added MCP server `context7`, and allowed its tools")
            && said.ends_with(&format!(" {CONTEXT7_KEY_HINT}")),
        "{said}"
    );
}

#[test]
fn a_model_lines_choices_narrow_as_you_type_and_other_lines_close() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 7), None);
    for typed in "NEXT".chars() {
        assert_eq!(press(&mut app, KeyCode::Char(typed)), None);
    }
    assert_eq!(
        list(&app),
        [
            "Fallback model · 1 of 3 match",
            "Filter: NEXT",
            "❯ openrouter/vendor/next",
            "↑↓ to move, Enter to pick, type to filter, Esc to clear"
        ]
    );
    assert_eq!(
        press(&mut app, KeyCode::Enter),
        Some(set(ModelRole::Fallback, Some(NEXT)))
    );
    assert_eq!(file.saved(), [Change::Fallback(Some(model(NEXT)))]);
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(press(&mut app, KeyCode::Char('z')), None);
    assert_eq!(list(&app)[2], "No model matches");
    assert_eq!(press(&mut app, KeyCode::Enter), None, "nothing to pick");
    assert_eq!(list(&app)[2], "No model matches", "still open");
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert_eq!(list(&app)[1], "Filter: ", "Esc cleared the filter");
    assert_eq!(press(&mut app, KeyCode::Esc), None);
    assert_eq!(list(&app)[0], " Config   Status ", "Esc again went back");
    assert_eq!(pick(&mut app, 0), None);
    assert_eq!(press(&mut app, KeyCode::Char('/')), None);
    assert!(app.picker.is_none(), "/ closed the choices");
    assert!(app.menu_typed().is_some(), "and opened the / menu");
}

#[test]
fn a_line_whose_choices_are_not_models_still_closes_when_you_type() {
    let file = File::holding(Values::default());
    let mut app = app(&file);
    open(&mut app);
    assert_eq!(pick(&mut app, 3), None);
    assert!(list(&app).last().unwrap().ends_with("Esc or type to close"));
    assert_eq!(press(&mut app, KeyCode::Char('v')), None);
    assert!(app.picker.is_none(), "the Output line's choices closed");
    assert_eq!(app.input.text().0, "v");
    assert_eq!(file.saved(), []);
}

mod default_model;
