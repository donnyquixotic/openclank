use std::sync::Arc;

use insta::assert_snapshot;
use oclank_core::frontend::{Command, Submission};
use oclank_core::record::{Binding, InputSource, InputState, RecordBody, TurnEnd, UserInput};
use oclank_core::redact::Redactor;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;

use super::App;
use crate::testing::{delta, header, record, switched, turn_finished, turn_started};

fn app() -> App {
    App::new(Arc::new(Redactor::new()))
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn queued(text: &str) -> RecordBody {
    RecordBody::UserInput(UserInput {
        text: text.to_owned(),
        source: InputSource::Tui,
        state: InputState::Queued,
    })
}

/// The viewport drawn at `width` by `height`, and where its cursor is.
fn drawn(app: &App, width: u16, height: u16) -> (TestBackend, Position) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame)).unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (terminal.backend().clone(), cursor)
}

#[test]
fn an_idle_viewport_is_the_rule_the_prompt_and_the_status() {
    let app = app();
    assert_eq!(app.height(20), 3);
    let (backend, cursor) = drawn(&app, 20, 3);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(2, 1));
}

#[test]
fn a_running_turn_shows_its_reply_and_queued_input_above_the_prompt() {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&delta(1, "Working on **it**"));
    app.apply(&record(queued("and then this")));
    for c in "typing".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    assert_eq!(app.height(30), 6);
    let (backend, cursor) = drawn(&app, 30, 6);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(8, 4));
}

#[test]
fn a_short_viewport_keeps_the_newest_live_rows() {
    let mut app = app();
    app.apply(&delta(1, "one\ntwo\nthree\nfour"));
    let (backend, _) = drawn(&app, 12, 4);
    assert_snapshot!(backend);
}

#[test]
fn a_tall_input_keeps_the_cursor_in_view() {
    let mut app = app();
    app.paste("1\n2\n3\n4\n5");
    let (backend, cursor) = drawn(&app, 12, 4);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(3, 2));
}

#[test]
fn finished_lines_are_wrapped_to_the_width() {
    let mut app = app();
    app.apply(&delta(1, "one two three\n\nnext"));
    let lines: Vec<String> = app
        .take_finished(8)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(lines, ["one two", "three"]);
    assert_eq!(app.take_finished(8).len(), 0);
}

#[test]
fn enter_submits_the_input_from_the_interface() {
    let mut app = app();
    app.paste("hello");
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Submit(Submission {
            text: "hello".to_owned(),
            source: InputSource::Tui,
        }))
    );
}

#[test]
fn ctrl_c_stops_a_turn_then_clears_the_input_then_quits() {
    let mut app = app();
    app.apply(&turn_started());
    app.paste("draft");
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    app.apply(&turn_finished(TurnEnd::Cancelled));
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(app.key(ctrl('d')), None);
    assert_eq!(app.key(ctrl('c')), None);
    assert_eq!(app.key(ctrl('c')), Some(Command::Quit));
    assert_eq!(app.key(ctrl('d')), Some(Command::Quit));
}

#[test]
fn the_drawn_input_never_shows_a_known_value() {
    let value = "abcdefgh-1234";
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(value), Ok(()));
    let mut app = App::new(Arc::new(redactor));
    let drawn_text = |app: &App| {
        let (backend, _) = drawn(app, 30, 3);
        backend
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>()
    };
    app.paste(value);
    assert!(!drawn_text(&app).contains(value));
    let sent = app.key(key(KeyCode::Enter));
    assert!(matches!(sent, Some(Command::Submit(Submission { ref text, .. })) if text == value));
    app.key(key(KeyCode::Up));
    assert!(!drawn_text(&app).contains(value));
}

#[test]
fn the_drawn_input_never_joins_a_known_value() {
    let value = "abcdefgh-1234";
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(value), Ok(()));
    let mut app = App::new(Arc::new(redactor));
    let pasted = "abcdefgh\u{200B}-1234";
    app.paste(pasted);
    let (backend, _) = drawn(&app, 30, 3);
    let text: String = backend
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(!text.contains(value), "{text:?}");
    let sent = app.key(key(KeyCode::Enter));
    assert!(matches!(sent, Some(Command::Submit(Submission { ref text, .. })) if text == pasted));
}

#[test]
fn the_cursor_stays_inside_the_viewport_at_any_size() {
    let mut app = app();
    app.paste("\u{754C}one\ntwo three four");
    for width in 1..8 {
        for height in 1..6 {
            let (_, cursor) = drawn(&app, width, height);
            assert!(
                cursor.x < width && cursor.y < height,
                "{width}x{height}: {cursor:?}"
            );
        }
    }
}

fn submit(app: &mut App, text: &str) -> Option<Command> {
    app.paste(text);
    app.key(key(KeyCode::Enter))
}

fn finished(app: &mut App) -> Vec<String> {
    app.take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn model_switches_the_session_model_through_the_engine() {
    let mut app = app();
    assert_eq!(
        submit(&mut app, "/model openrouter/vendor/other"),
        Some(Command::SetModel(Binding {
            endpoint: "openrouter".to_owned(),
            model: "vendor/other".to_owned(),
            effort: None,
        }))
    );
    // The switch is shown once the engine records it, and the session's
    // starting model is not a switch.
    app.apply(&record(header("vendor/model")));
    assert_eq!(finished(&mut app), Vec::<String>::new());
    app.apply(&record(switched("vendor/other")));
    assert_eq!(
        finished(&mut app),
        ["switched to openrouter/vendor/other, from the next turn"]
    );
}

#[test]
fn model_alone_lists_the_models_and_sends_nothing() {
    let mut alone = app();
    let mut app = app().with_models(vec![
        "openrouter/vendor/model".parse().unwrap(),
        "local/qwen".parse().unwrap(),
    ]);
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(
        finished(&mut app),
        [
            "models:",
            "  openrouter/vendor/model",
            "  local/qwen",
            "switch with /model endpoint/model",
        ]
    );
    assert_eq!(submit(&mut app, "/model qwen"), None);
    assert_eq!(
        finished(&mut app),
        ["", "switch with /model endpoint/model"]
    );
    // A second listing comes after a blank row, as every later entry does.
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(finished(&mut app)[..2], ["", "models:"]);
    assert_eq!(submit(&mut alone, "/model"), None);
    assert_eq!(
        finished(&mut alone),
        [
            "no model to switch to is configured",
            "switch with /model endpoint/model",
        ]
    );
}

#[test]
fn a_note_made_during_a_turn_waits_below_the_reply_until_the_turn_ends() {
    let mut app = app().with_models(vec!["local/qwen".parse().unwrap()]);
    app.apply(&turn_started());
    app.apply(&delta(1, "Still **going**"));
    assert_eq!(submit(&mut app, "/model"), None);
    app.apply(&record(switched("vendor/other")));
    assert_eq!(app.take_finished(80).len(), 0);
    let (backend, _) = drawn(&app, 60, 12);
    assert_snapshot!(backend);
    app.apply(&delta(1, ", done."));
    app.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(
        finished(&mut app),
        [
            "Still going, done.",
            "",
            "models:",
            "  local/qwen",
            "switch with /model endpoint/model",
            "",
            "switched to openrouter/vendor/other, from the next turn",
        ]
    );
}

fn listed(id: &str, input: &str) -> oclank_core::record::Listed {
    oclank_core::record::Listed {
        id: id.parse().unwrap(),
        workspace: "/work".to_owned(),
        started_at: "2026-11-16T10:00:00.000Z".to_owned(),
        first_input: Some(input.to_owned()),
    }
}

#[test]
fn resume_lists_the_folders_sessions_and_picks_one_by_its_number() {
    let older = "019a6d0e-7c00-7000-8000-000000000001";
    let newer = "019a6d0e-7c00-7000-8000-000000000002";
    let mut app = app().with_sessions(vec![listed(older, "the parser"), listed(newer, "the docs")]);
    assert_eq!(submit(&mut app, "/resume"), None);
    let shown = finished(&mut app);
    assert_eq!(shown[1], "  1  2026-11-16 10:00  the docs");
    assert_eq!(submit(&mut app, "/resume 3"), None);
    assert_eq!(app.resume_picked(), None);
    assert_eq!(submit(&mut app, "/resume 2"), Some(Command::Quit));
    assert_eq!(app.resume_picked(), Some(older.parse().unwrap()));
}

#[test]
fn a_resumed_sessions_history_is_shown_without_reopening_its_prompts() {
    use oclank_core::provider::ContentBlock;
    use oclank_core::record::{ApprovalRequested, ModelOutput, Record, Seq, SessionId};

    let session = SessionId::generate();
    let at = |seq, body| Record {
        seq: Seq(seq),
        session,
        at: String::new(),
        body,
    };
    let mut app = app();
    app.history(&[
        at(1, header("vendor/model")),
        at(
            2,
            RecordBody::UserInput(UserInput {
                text: "the earlier question".to_owned(),
                source: InputSource::Tui,
                state: InputState::Immediate,
            }),
        ),
        at(
            3,
            RecordBody::ModelOutput(ModelOutput {
                op: Seq(3),
                attempt: 1,
                content: vec![ContentBlock::Text {
                    text: "An answer of **its own**.".to_owned(),
                }],
                partial: false,
                truncated_output: false,
            }),
        ),
        at(
            4,
            RecordBody::ApprovalRequested(ApprovalRequested {
                op: Seq(4),
                display: "$ make".to_owned(),
                for_session: None,
                always: Vec::new(),
            }),
        ),
    ]);
    assert!(
        finished(&mut app)
            .join("\n")
            .contains("the earlier question")
    );
    assert_eq!(app.answer_context(), None);
    let (backend, _) = drawn(&app, 60, 4);
    assert!(format!("{backend:?}").contains("openrouter/vendor/model"));
}

#[test]
fn a_listed_model_holding_a_known_value_is_screened() {
    let value = "abcdefgh-1234";
    let mut redactor = Redactor::new();
    assert_eq!(redactor.add_known_value(value), Ok(()));
    let mut app =
        App::new(Arc::new(redactor)).with_models(vec![format!("local/{value}").parse().unwrap()]);
    assert_eq!(submit(&mut app, "/model"), None);
    let shown = finished(&mut app).join("\n");
    assert!(!shown.contains(value), "{shown}");
}

mod prompt {
    use oclank_core::frontend::{EventKind, PromptAnswer};
    use oclank_core::record::{
        Answer, ApprovalAnswered, ApprovalRequested, Seq, ToolCall, ToolOutcome, ToolStatus,
    };

    use super::*;
    use crate::testing::event;

    const DISPLAY: &str = "edit src/lib.rs\n@@ -1 +1 @@\n-one\n+two\n";

    fn call(tool: &str) -> RecordBody {
        RecordBody::ToolCall(ToolCall {
            op: Seq(5),
            call_id: "c".to_owned(),
            tool: tool.to_owned(),
            args_display: String::new(),
        })
    }

    fn requested() -> RecordBody {
        RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(5),
            display: DISPLAY.to_owned(),
            for_session: Some(oclank_core::record::ForSession::Edits),
            always: Vec::new(),
        })
    }

    fn finished_text(app: &mut App) -> String {
        app.take_finished(80)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn screen(app: &App) -> String {
        let (backend, _) = drawn(app, 80, 12);
        format!("{backend:?}")
    }

    fn command_requested(always: &[&str]) -> RecordBody {
        RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(5),
            display: "$ cargo test --release".into(),
            for_session: None,
            always: always.iter().map(|&rule| rule.to_owned()).collect(),
        })
    }

    #[test]
    fn a_command_prompt_shows_the_command_and_offers_always_with_its_rules() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(command_requested(&["cargo test"])));
        assert!(finished_text(&mut app).contains("$ cargo test --release"));
        let menu = screen(&app);
        assert!(menu.contains("Run this command?"), "{menu}");
        assert!(menu.contains("don't ask again for `cargo test`"), "{menu}");
        assert_eq!(app.key(key(KeyCode::Char('a'))), None);
        assert!(screen(&app).contains("Save these rules?"));
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::AnswerAlways {
                op: Seq(5),
                rules: "cargo test".to_owned(),
            })
        );
        assert!(!screen(&app).contains("Save these rules?"), "answered once");
    }

    #[test]
    fn paste_goes_to_the_rules_being_edited() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(command_requested(&["cargo test"])));
        app.key(key(KeyCode::Char('a')));
        app.paste(" --release");
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::AnswerAlways {
                op: Seq(5),
                rules: "cargo test --release".to_owned(),
            })
        );
    }

    #[test]
    fn a_command_prompt_without_rules_offers_only_yes_and_no() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(command_requested(&[])));
        assert!(!screen(&app).contains("don't ask again"));
        assert_eq!(app.key(key(KeyCode::Char('a'))), None);
        assert_eq!(app.key(key(KeyCode::Down)), None);
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::No,
            })
        );
    }

    #[test]
    fn answer_keys_wait_for_the_display_while_control_keys_pass() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(command_requested(&[])));
        app.block_answers(true);
        assert_eq!(app.key(key(KeyCode::Char('y'))), None);
        assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
        app.block_answers(false);
        assert_eq!(
            app.key(key(KeyCode::Char('y'))),
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::Yes,
            })
        );
    }

    #[test]
    fn shell_capture_result_lines_are_displayed_separately() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(5),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: Some(oclank_core::record::Exit::Code(0)),
            duration_ms: 1,
            result: "Command exited with code 0.\nstdout:\nfirst\nsecond\nstderr:\nwarning".into(),
            edit: None,
        })));
        let shown = finished_text(&mut app);
        assert!(
            shown.contains("first\n") && shown.contains("second\n"),
            "{shown}"
        );
        assert!(shown.contains("stderr:") && shown.contains("warning"));
    }

    #[test]
    fn an_approval_shows_the_change_and_a_menu_the_keys_answer() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("edit")));
        app.apply(&record(requested()));
        let shown = finished_text(&mut app);
        assert!(shown.contains("edit src/lib.rs"), "{shown}");
        assert!(shown.contains("+two"), "{shown}");
        let menu = screen(&app);
        assert!(menu.contains("Make this change?"), "{menu}");
        assert!(menu.contains("› Yes (y)"), "{menu}");
        assert_eq!(app.key(key(KeyCode::Char('x'))), None);
        assert_eq!(app.key(key(KeyCode::Down)), None);
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::ForSession,
            })
        );
        assert!(!screen(&app).contains("Make this change?"), "answered once");
        assert_eq!(
            app.key(key(KeyCode::Char('y'))),
            None,
            "typed into the input"
        );
    }

    #[test]
    fn a_cancel_still_reaches_the_turn_while_the_prompt_is_open() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("write")));
        app.apply(&record(requested()));
        assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
        app.apply(&record(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op: Seq(5),
            answer: Answer::No,
            always: Vec::new(),
        })));
        assert!(!screen(&app).contains("Make this change?"));
    }

    #[test]
    fn an_allowed_change_is_shown_once_then_its_result() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("edit")));
        app.apply(&event(EventKind::Change {
            op: Seq(5),
            display: DISPLAY.to_owned(),
        }));
        app.apply(&event(EventKind::Change {
            op: Seq(5),
            display: DISPLAY.to_owned(),
        }));
        app.apply(&record(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(5),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: None,
            duration_ms: 1,
            result: "Applied edit to src/lib.rs: 1 line removed, 1 line added.".to_owned(),
            edit: None,
        })));
        let shown = finished_text(&mut app);
        assert_eq!(shown.matches("edit src/lib.rs").count(), 1, "{shown}");
        assert!(shown.contains("Applied edit to src/lib.rs"), "{shown}");
        assert!(!screen(&app).contains("Make this change?"));
    }

    #[test]
    fn calls_of_other_tools_show_nothing() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("read")));
        app.apply(&event(EventKind::Change {
            op: Seq(5),
            display: DISPLAY.to_owned(),
        }));
        assert_eq!(finished_text(&mut app), "");
    }
}

mod permissions {
    use oclank_core::frontend::{EventKind, ListedRule, Permissions};
    use oclank_core::permissions::Decision;
    use oclank_core::record::PermissionMode;

    use super::*;
    use crate::testing::event;

    #[test]
    fn permissions_asks_for_the_listing_or_switches_the_mode() {
        let mut app = app();
        assert_eq!(
            submit(&mut app, "/permissions"),
            Some(Command::ShowPermissions)
        );
        assert_eq!(
            submit(&mut app, "/permissions auto-edit"),
            Some(Command::SetMode(PermissionMode::AutoEdit))
        );
        assert_eq!(submit(&mut app, "/permissions everything"), None);
        assert!(
            finished(&mut app)
                .join("\n")
                .contains("switch with /permissions")
        );
    }

    #[test]
    fn the_listing_shows_the_mode_and_each_rule_with_its_source() {
        let mut app = app();
        app.apply(&event(EventKind::Permissions(Permissions {
            mode: PermissionMode::Ask,
            rules: vec![
                ListedRule {
                    decision: Decision::Ask,
                    rule: "git push".to_owned(),
                    source: None,
                },
                ListedRule {
                    decision: Decision::Allow,
                    rule: "cargo test".to_owned(),
                    source: Some("/work/config/rules.toml".to_owned()),
                },
            ],
            problems: vec!["/repo/.oclank/config.toml, line 2: unknown field `allow`".to_owned()],
        })));
        let shown = finished(&mut app).join("\n");
        assert!(shown.contains("Mode: ask"), "{shown}");
        assert!(shown.contains("ask   git push  (built in)"), "{shown}");
        assert!(
            shown.contains("allow cargo test  (/work/config/rules.toml)"),
            "{shown}"
        );
        assert!(
            shown.contains("! /repo/.oclank/config.toml, line 2"),
            "{shown}"
        );
    }
}
