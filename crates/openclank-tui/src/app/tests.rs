use std::sync::Arc;

use insta::assert_snapshot;
use openclank_core::frontend::{Command, Submission};
use openclank_core::record::{
    Binding, CommandRan, CommandStarted, Exit, FileAttached, InputDelivered, InputReturned,
    InputSource, InputState, ModelSet, Record, RecordBody, Seq, SessionId, SkillLoaded, TurnEnd,
    UserInput,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Position;

use super::{App, ModelDetails};
use crate::testing::{delta, header, record, switched, turn_finished, turn_started};

/// An interface drawn in the inline viewport, whose live area holds the
/// reply still arriving.
fn app() -> App {
    App::new(Arc::default()).with_screen(crate::settings::Screen::Scrollback)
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
    terminal
        .draw(|frame| {
            app.draw(frame, frame.area(), app.screen());
        })
        .unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (terminal.backend().clone(), cursor)
}

fn returned(text: &str) -> RecordBody {
    RecordBody::InputReturned(InputReturned {
        inputs: vec![Seq(5)],
        text: text.to_owned(),
    })
}

#[test]
fn input_given_back_on_resume_waits_in_the_input_box_unsent() {
    let mut app = app();
    app.history(&[Record {
        seq: Seq(9),
        session: SessionId::generate(),
        at: String::new(),
        body: returned("Given back before."),
    }]);
    assert_eq!(app.key(key(KeyCode::Enter)), None, "history fills nothing");
    app.apply(&record(returned("Also this.")));
    let sent = app.key(key(KeyCode::Enter));
    assert!(
        matches!(sent, Some(Command::Submit(Submission { ref text, .. })) if text == "Also this."),
        "{sent:?}"
    );
}

#[test]
fn a_loaded_skill_shows_as_a_note_not_as_its_text() {
    let mut app = app();
    app.apply(&record(RecordBody::SkillLoaded(SkillLoaded {
        input: Seq(4),
        name: "deploy".to_owned(),
        path: Some("/skills/deploy/SKILL.md".to_owned()),
        text: "Ship it carefully.".to_owned(),
    })));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        shown
            .iter()
            .any(|line| line.contains("skill deploy loaded from /skills/deploy/SKILL.md")),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("Ship it")),
        "{shown:?}"
    );
    app.apply(&record(RecordBody::SkillLoaded(SkillLoaded {
        input: Seq(6),
        name: "commit".to_owned(),
        path: None,
        text: "Commit the changes.".to_owned(),
    })));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        shown
            .iter()
            .any(|line| line.contains("built-in skill commit loaded")),
        "{shown:?}"
    );
}

#[test]
fn a_command_you_ran_shows_its_output_and_how_it_ended_only_when_it_failed() {
    let mut app = app();
    let ran = |exit, text: &str| {
        record(RecordBody::CommandRan(CommandRan {
            input: Seq(4),
            exit: Some(Exit::Code(exit)),
            text: text.to_owned(),
        }))
    };
    app.apply(&ran(0, "Exit code 0.\nclean\n"));
    app.apply(&ran(2, "Exit code 2.\nno such file\n"));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(shown, ["clean", "", "Exit code 2.", "no such file"]);
}

#[test]
fn a_running_command_holds_what_is_queued_and_esc_stops_it() {
    let mut app = app();
    app.apply(&record(RecordBody::CommandStarted(CommandStarted {
        input: Seq(4),
    })));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    app.apply(&record(queued("!pwd")));
    let ran = |input| {
        record(RecordBody::CommandRan(CommandRan {
            input: Seq(input),
            exit: Some(Exit::Code(0)),
            text: "Exit code 0. No output.".to_owned(),
        }))
    };
    app.apply(&ran(4));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(shown.iter().any(|line| line.contains("!pwd")), "{shown:?}");
    assert!(!app.working());
}

#[test]
fn an_attached_file_shows_as_a_note_not_as_its_text() {
    let mut app = app();
    app.apply(&record(RecordBody::FileAttached(FileAttached {
        input: Seq(4),
        path: "notes.md".to_owned(),
        text: "The user attached notes.md:\nsecret plan".to_owned(),
    })));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        shown.iter().any(|line| line.contains("attached notes.md")),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("secret plan")),
        "{shown:?}"
    );
    app.apply(&record(RecordBody::ImageAttached(
        openclank_core::record::ImageAttached {
            input: Seq(4),
            path: "shot.png".to_owned(),
            kind: openclank_core::provider::ImageKind::Png,
            data: "iVBORw0K".to_owned(),
        },
    )));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        shown
            .iter()
            .any(|line| line.contains("attached image shot.png")),
        "{shown:?}"
    );
    assert!(
        !shown.iter().any(|line| line.contains("iVBOR")),
        "{shown:?}"
    );
}

#[test]
fn an_idle_viewport_is_a_blank_row_the_rule_the_prompt_and_the_status() {
    let app = app();
    assert_eq!(app.height(20, app.screen()), 4);
    let (backend, cursor) = drawn(&app, 20, 4);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(2, 2));
}

#[test]
fn up_during_a_turn_takes_queued_input_back_ahead_of_the_draft() {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&record(queued("and then this")));
    for c in "draft".chars() {
        app.key(key(KeyCode::Char(c)));
    }
    assert_eq!(app.key(key(KeyCode::Up)), Some(Command::TakeBack));
    app.apply(&record(returned("and then this")));
    assert!(!screen(&app).contains("(queued)"), "{}", screen(&app));
    let sent = app.key(key(KeyCode::Enter));
    assert!(
        matches!(sent, Some(Command::Submit(Submission { ref text, .. })) if text == "and then this\ndraft"),
        "{sent:?}"
    );
}

#[test]
fn a_turn_takes_queued_input_into_the_transcript_at_its_next_step() {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&record(queued("and then this")));
    app.apply(&record(RecordBody::InputDelivered(InputDelivered {
        inputs: vec![Seq(5)],
    })));
    let shown: Vec<String> = app
        .take_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        shown.iter().any(|line| line.contains("and then this")),
        "{shown:?}"
    );
    assert_ne!(app.key(key(KeyCode::Up)), Some(Command::TakeBack));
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
    assert_eq!(app.height(30, app.screen()), 7);
    let (backend, cursor) = drawn(&app, 30, 7);
    assert_snapshot!(backend);
    assert_eq!(cursor, Position::new(8, 5));
}

#[test]
fn a_short_viewport_keeps_the_newest_live_rows() {
    let mut app = app();
    app.apply(&delta(1, "one\ntwo\nthree\nfour"));
    let (backend, _) = drawn(&app, 12, 5);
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
fn up_reaches_prompts_sent_earlier_and_what_is_sent_is_kept_redacted() {
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Kept(Rc<RefCell<Vec<String>>>);
    impl crate::settings::Prompts for Kept {
        fn keep(&self, text: &str) -> Result<(), String> {
            self.0.borrow_mut().push(text.to_owned());
            Ok(())
        }
    }
    let mut redactor = openclank_core::redact::Redactor::new();
    redactor.add_key("abcdefgh-1234").unwrap();
    let kept = Rc::new(RefCell::new(Vec::new()));
    let earlier = vec!["older".to_owned(), "newest".to_owned()];
    let mut app = App::new(Arc::new(redactor))
        .with_screen(crate::settings::Screen::Scrollback)
        .with_prompts(Box::new(Kept(Rc::clone(&kept))), earlier);
    app.key(key(KeyCode::Up));
    assert!(screen(&app).contains("❯ newest"), "{}", screen(&app));
    app.key(key(KeyCode::Up));
    assert!(screen(&app).contains("❯ older"));
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Esc));
    app.paste("use abcdefgh-1234");
    assert!(matches!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Submit(_))
    ));
    app.paste("/compact");
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::Compact(String::new()))
    );
    let kept = kept.borrow();
    assert_eq!(kept.len(), 2, "a command the menu sends is kept too");
    assert!(!kept[0].contains("abcdefgh-1234"), "{kept:?}");
    assert_eq!(kept[1], "/compact");
}

#[test]
fn up_reaches_a_resumed_sessions_newest_message_then_the_projects_history_after_it() {
    struct Dropped;
    impl crate::settings::Prompts for Dropped {
        fn keep(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }
    let sent = |text: &str| Record {
        seq: Seq(3),
        session: SessionId::generate(),
        at: String::new(),
        body: RecordBody::UserInput(UserInput {
            text: text.to_owned(),
            source: InputSource::Tui,
            state: InputState::Immediate,
        }),
    };
    let mut older = app();
    older.history(&[sent("one"), sent("two"), sent("one")]);
    older.key(key(KeyCode::Up));
    assert!(screen(&older).contains("❯ one"), "the last one sent");
    let mut resumed = app();
    resumed.history(&[sent("sent in the older one")]);
    let earlier = vec!["sent in the older one".to_owned(), "sent since".to_owned()];
    let mut resumed = resumed.with_prompts(Box::new(Dropped), earlier);
    resumed.key(key(KeyCode::Up));
    assert!(
        screen(&resumed).contains("❯ sent since"),
        "{}",
        screen(&resumed)
    );
}

#[test]
fn ctrl_c_stops_a_turn_then_clears_the_input_then_quits_on_a_second_press() {
    let mut app = app();
    app.apply(&turn_started());
    app.paste("draft");
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    app.apply(&turn_finished(TurnEnd::Cancelled));
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(app.key(ctrl('d')), None);
    assert_eq!(app.key(ctrl('c')), None, "it clears the draft");
    let status = |app: &App| {
        drawn(app, 60, 6)
            .0
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect::<String>()
    };
    assert!(!status(&app).contains("Press Ctrl+C again to exit"));
    assert_eq!(app.key(ctrl('c')), None, "it asks for a second press");
    assert!(status(&app).contains("Press Ctrl+C again to exit"));
    assert_eq!(app.key(key(KeyCode::Left)), None);
    assert!(!status(&app).contains("Press Ctrl+C again to exit"));
    assert_eq!(app.key(ctrl('c')), None, "another key started over");
    assert_eq!(app.key(ctrl('c')), Some(Command::Quit));
    assert_eq!(app.key(ctrl('d')), Some(Command::Quit));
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

fn screen(app: &App) -> String {
    let (backend, _) = drawn(app, 80, 12);
    format!("{backend:?}")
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
fn a_hook_shows_when_it_refuses_or_fails_and_every_run_only_in_verbose() {
    use openclank_core::record::{HookRan, HookResult};
    let ran = |result| {
        record(RecordBody::HookRan(HookRan {
            op: Some(Seq(4)),
            event: "PreToolUse".to_owned(),
            command: "guard.sh".to_owned(),
            result,
            duration_ms: 12,
        }))
    };
    let said = |app: &mut App| -> Vec<String> {
        finished(app)
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect()
    };
    let mut app = app();
    app.apply(&ran(HookResult::Nothing));
    assert_eq!(said(&mut app), Vec::<String>::new());
    app.apply(&ran(HookResult::Refused {
        reason: "no force pushes".to_owned(),
    }));
    app.apply(&ran(HookResult::Failed {
        why: "exited 127".to_owned(),
    }));
    assert_eq!(
        said(&mut app),
        [
            "● hook `guard.sh` refused it: no force pushes",
            "● hook `guard.sh` failed: exited 127"
        ]
    );
    let mut verbose = App::new(Arc::default()).with_view(openclank_core::frontend::View::Verbose);
    verbose.apply(&ran(HookResult::Nothing));
    assert_eq!(
        said(&mut verbose),
        ["● PreToolUse hook `guard.sh` ran in 12 ms"]
    );
}

#[test]
fn goal_sets_clears_with_any_of_its_words_and_alone_shows_the_goal() {
    use openclank_core::record::{Goal, GoalStop, Verdict};
    let mut app = app();
    let said = |app: &mut App| -> Vec<String> {
        finished(app)
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect()
    };
    assert_eq!(
        submit(&mut app, "/goal cargo test exits 0"),
        Some(Command::SetGoal(Submission {
            text: "cargo test exits 0".to_owned(),
            source: InputSource::Tui,
        }))
    );
    for word in ["clear", "STOP", "cancel"] {
        assert_eq!(
            submit(&mut app, &format!("/goal {word}")),
            Some(Command::ClearGoal)
        );
    }
    assert_eq!(submit(&mut app, "/goal"), None);
    assert_eq!(
        said(&mut app),
        ["No goal is set: /goal <condition> sets one."]
    );
    app.apply(&record(RecordBody::Goal(Goal::Set {
        condition: "cargo test exits 0".to_owned(),
    })));
    assert!(screen(&app).contains("goal 0s"), "{}", screen(&app));
    app.apply(&record(RecordBody::Goal(Goal::Verdict {
        op: Seq(9),
        verdict: Verdict::NotMet,
        reason: "two tests still fail".to_owned(),
    })));
    assert_eq!(said(&mut app), ["● goal not yet met: two tests still fail"]);
    app.apply(&record(RecordBody::Goal(Goal::Stopped {
        why: GoalStop::NoProgress,
    })));
    assert_eq!(
        said(&mut app),
        ["● goal paused: no tool was called in 8 turns; say what to do next"]
    );
    assert!(screen(&app).contains("goal paused"));
    assert_eq!(submit(&mut app, "/goal"), None);
    let shown = said(&mut app);
    assert_eq!(shown[0], "goal: cargo test exits 0");
    assert!(
        shown[1].starts_with("paused for ") && shown[1].ends_with(", 0 turns"),
        "{shown:?}"
    );
    assert_eq!(shown[2], "last verdict: two tests still fail");
    app.apply(&turn_started());
    app.apply(&turn_finished(TurnEnd::Completed));
    said(&mut app);
    submit(&mut app, "/goal");
    assert!(said(&mut app)[1].ends_with(", 1 turn"));
}

#[test]
fn the_transcript_written_again_keeps_its_newest_ten_thousand_rows_then_says_so() {
    let mut app = app();
    for n in 0..6_000 {
        app.apply(&delta(1, &format!("paragraph {n}\n\n")));
    }
    app.apply(&delta(1, "next"));
    let early = app.take_finished(100).len();
    let lines: Vec<String> = app
        .take_all_finished(100)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(lines.len(), 10_001, "{early} rows taken before");
    assert_eq!(lines[9_999], "paragraph 5999");
    assert_eq!(
        lines[10_000],
        "Earlier conversation isn't redrawn after a resize; openclank --continue shows it all."
    );
    assert!(app.take_finished(100).is_empty(), "every row was taken");
}

#[test]
fn the_transcript_written_again_is_all_of_it_when_it_fits() {
    let mut app = app();
    app.apply(&delta(1, "first\n\nsecond\n\n"));
    let taken = finished(&mut app);
    app.apply(&delta(1, "third\n\nnext"));
    let all: Vec<String> = app
        .take_all_finished(80)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(all[..taken.len()], taken);
    assert_eq!(all[taken.len()..], ["", "second", "", "third"]);
    assert_eq!(finished(&mut app), Vec::<String>::new());
}

#[test]
fn init_asks_the_model_to_draft_an_agents_md() {
    let mut app = app();
    let Some(Command::Submit(submission)) = submit(&mut app, "/init") else {
        panic!("/init sent nothing");
    };
    assert!(
        submission.text.starts_with("Write an AGENTS.md"),
        "{}",
        submission.text
    );
    let Some(Command::Submit(submission)) = submit(&mut app, "/init skip the vendored code") else {
        panic!("/init sent nothing");
    };
    assert!(
        submission
            .text
            .ends_with("\n\nThe user adds: skip the vendored code"),
        "{}",
        submission.text
    );
}

#[test]
fn esc_and_ctrl_c_cancel_a_running_summary() {
    let mut app = app();
    app.apply(&record(RecordBody::RequestStarted(
        openclank_core::record::RequestStarted {
            op: Seq(9),
            attempt: 1,
            endpoint: "openrouter".to_owned(),
            model: "vendor/model".to_owned(),
        },
    )));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.key(ctrl_c), Some(Command::Cancel), "not a quit");
}

#[test]
fn compact_asks_the_engine_and_the_record_is_noted() {
    let mut app = app();
    assert_eq!(
        submit(&mut app, "/compact"),
        Some(Command::Compact(String::new()))
    );
    app.apply(&record(RecordBody::Compacted(
        openclank_core::record::Compacted {
            op: Seq(9),
            kept_from: 4,
            summary: "The summary.".to_owned(),
        },
    )));
    let shown = finished(&mut app);
    assert!(
        shown
            .iter()
            .any(|line| line == "compacted: turns 1 to 3 are now a summary"),
        "{shown:?}"
    );
    app.apply(&record(RecordBody::Compacted(
        openclank_core::record::Compacted {
            op: Seq(12),
            kept_from: 2,
            summary: "The summary.".to_owned(),
        },
    )));
    let shown = finished(&mut app);
    assert!(
        shown.contains(&"compacted: turn 1 is now a summary".to_owned()),
        "{shown:?}"
    );
}

#[test]
fn a_compaction_inside_a_turn_is_noted_as_this_turns_earlier_steps() {
    let mut app = app();
    app.apply(&record(RecordBody::CompactedInTurn(
        openclank_core::record::CompactedInTurn {
            op: Seq(12),
            kept_reply: Seq(9),
            summary: "The summary.".to_owned(),
        },
    )));
    let shown = finished(&mut app);
    assert!(
        shown
            .iter()
            .any(|line| line == "compacted: this turn's earlier steps are now a summary"),
        "{shown:?}"
    );
}

#[test]
fn config_without_a_configuration_directory_opens_its_status_tab_and_prints_nothing() {
    let mut app = app().with_details(vec!["configuration: /c/config.toml".to_owned()]);
    assert_eq!(submit(&mut app, "/config"), None);
    assert_eq!(finished(&mut app), Vec::<String>::new());
    let menu = screen(&app);
    assert!(menu.contains(" Config   Status "), "{menu}");
    assert!(menu.contains("configuration: /c/config.toml"), "{menu}");
}

#[test]
fn effort_picks_this_sessions_level_or_says_the_model_takes_none() {
    let mut plain = app();
    plain.apply(&record(header("vendor/model")));
    assert_eq!(submit(&mut plain, "/effort"), None);
    assert_eq!(
        finished(&mut plain),
        ["openrouter/vendor/model takes no effort level."]
    );
    let mut app = app().with_reasoning(|_| true);
    app.apply(&record(header("vendor/model")));
    assert_eq!(submit(&mut app, "/effort"), None);
    let menu = screen(&app);
    assert!(menu.contains("❯ ● model default"), "{menu}");
    for _ in 0..3 {
        app.key(key(KeyCode::Down));
    }
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::SetEffort(Some(
            openclank_core::record::Effort::High
        )))
    );
}

#[test]
fn clear_ends_this_session_for_a_new_one() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/clear"), Some(Command::Quit));
    assert_eq!(app.next(), Some(&super::Next::New));
}

#[test]
fn setup_runs_only_from_a_line_you_submit_while_nothing_runs() {
    let mut app = app();
    // What the model writes, what a session recorded and what's given back
    // or pasted into the input never runs it.
    app.apply(&delta(1, "/setup\n"));
    app.apply(&record(RecordBody::UserInput(UserInput {
        text: "/setup".to_owned(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    })));
    app.apply(&record(returned("/setup")));
    app.paste("\n/setup\n");
    assert_eq!(app.next(), None);

    let mut working = self::app();
    working.apply(&turn_started());
    assert_eq!(submit(&mut working, "/setup"), None);
    assert_eq!(working.next(), None);
    let shown = screen(&working);
    assert!(shown.contains("then /setup again"), "{shown}");
    // Nor while a message waits to be sent.
    let mut waiting = self::app();
    waiting.apply(&record(queued("after this")));
    assert_eq!(submit(&mut waiting, "/setup"), None);
    assert_eq!(waiting.next(), None);
}

#[test]
fn help_and_cost_show_notes_and_send_nothing() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/help"), None);
    let help = finished(&mut app);
    assert!(help.iter().any(|line| line == "commands:"), "{help:?}");
    assert!(help.iter().any(|line| line.contains("/cost")), "{help:?}");
    assert_eq!(submit(&mut app, "/cost"), None);
    let cost = finished(&mut app);
    assert!(
        cost.iter().any(|line| line == "spent this session: $0"),
        "{cost:?}"
    );
}

#[test]
fn only_a_submitted_permissions_add_or_remove_line_changes_a_rule() {
    let mut app = app();
    // Pasted, it waits in the input until Enter sends it.
    app.paste("/permissions add rm");
    assert_eq!(app.key(key(KeyCode::End)), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AddAllowRule("rm".to_owned()))
    );
    // `allow` names the mode; with words after it, or `add` alone, the
    // line is refused and names every form.
    for line in ["/permissions allow cargo build", "/permissions add"] {
        assert_eq!(submit(&mut app, line), None, "{line}");
        let said = finished(&mut app).join(" ");
        assert!(
            said.contains(&format!("`{line}` isn't one of its forms. Use /permissions alone for the panel, /permissions read, ask, allow, auto or auto --no-sandbox to switch the mode, or /permissions add or remove <words> to change an allow rule.")),
            "{said}"
        );
    }
    assert_eq!(
        submit(&mut app, "/permissions remove git add"),
        Some(Command::RemoveAllowRule("git add".to_owned()))
    );
    let help = {
        assert_eq!(submit(&mut app, "/help"), None);
        finished(&mut app)
    };
    assert!(
        help.contains(
            &"  /permissions [mode]  pick a mode; add or remove <words> for an allow rule"
                .to_owned()
        ),
        "{help:?}"
    );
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
fn the_model_list_shows_each_models_details_and_leaves_nothing_behind() {
    let mut redactor = openclank_core::redact::Redactor::new();
    redactor.add_key("secret-model-0123456789").unwrap();
    let mut app = App::new(Arc::new(redactor))
        .with_screen(crate::settings::Screen::Scrollback)
        .with_models(vec![
            "openrouter/vendor/model".parse().unwrap(),
            "local/secret-model-0123456789".parse().unwrap(),
        ])
        .with_model_details(|model| {
            let priced = model.endpoint.as_str() == "openrouter";
            Some(ModelDetails {
                prices: priced.then(|| ("2".parse().unwrap(), "10".parse().unwrap())),
                context: if priced { 1_048_576 } else { 32_768 },
                recommended: priced,
            })
        });
    app.apply(&record(header("vendor/model")));
    assert_eq!(submit(&mut app, "/model"), None);
    let menu = screen(&app);
    for row in [
        "Switch the model  prices per million tokens, in/out",
        "❯ ● openrouter/vendor/model      $2/$10  1.05M  recommended",
        "    local/[REDACTED:credential]          32k",
    ] {
        assert!(menu.contains(row), "{row} in {menu}");
    }
    assert!(!menu.contains("secret-model-0123456789"), "{menu}");
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(!screen(&app).contains("Switch the model"), "{menu}");
    assert_eq!(finished(&mut app), Vec::<String>::new());
}

#[test]
fn esc_with_the_search_open_closes_it_and_a_second_stops_the_turn() {
    let mut app = app();
    app.apply(&turn_started());
    app.key(ctrl('r'));
    assert!(app.input.searching());
    assert_eq!(app.key(key(KeyCode::Esc)), None, "the search takes it");
    assert!(!app.input.searching());
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
}

#[test]
fn model_alone_opens_a_list_that_the_arrows_pick_from() {
    let mut alone = app();
    let mut app = app().with_models(vec![
        "local/qwen".parse().unwrap(),
        "openrouter/vendor/model".parse().unwrap(),
    ]);
    app.apply(&record(header("vendor/model")));
    assert_eq!(submit(&mut app, "/model"), None);
    let menu = screen(&app);
    assert!(menu.contains("Switch the model"), "{menu}");
    assert!(
        menu.contains("❯ ● openrouter/vendor/model"),
        "the current model first: {menu}"
    );
    assert_eq!(app.key(key(KeyCode::Up)), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::SetModel(Binding {
            endpoint: "local".to_owned(),
            model: "qwen".to_owned(),
            effort: None,
        }))
    );
    assert!(
        !screen(&app).contains("Switch the model"),
        "closed once picked"
    );
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(!screen(&app).contains("Switch the model"), "closed by Esc");
    assert_eq!(submit(&mut app, "/model qwen"), None);
    assert!(finished(&mut app).contains(&"switch with /model endpoint/model".to_owned()));
    assert_eq!(submit(&mut alone, "/model"), None);
    assert_eq!(
        finished(&mut alone),
        ["no model to switch to is configured"]
    );
}

#[test]
fn the_model_in_force_is_offered_even_when_no_switch_lists_it() {
    let echo = Binding {
        endpoint: "echo".to_owned(),
        model: "echo".to_owned(),
        effort: None,
    };
    let mut app = app().with_models(vec!["local/qwen".parse().unwrap()]);
    app.apply(&record(RecordBody::Model(ModelSet {
        model: echo.clone(),
    })));
    assert_eq!(submit(&mut app, "/model"), None);
    let menu = screen(&app);
    assert!(menu.contains("❯ ● echo/echo"), "{menu}");
    assert_eq!(app.key(key(KeyCode::Enter)), Some(Command::SetModel(echo)));

    app.apply(&record(switched("vendor/model")));
    assert_eq!(submit(&mut app, "/model"), None);
    let menu = screen(&app);
    assert!(!menu.contains("echo/echo"), "{menu}");
    assert!(menu.contains("● openrouter/vendor/model"), "{menu}");
}

#[test]
fn the_model_in_force_is_the_one_its_records_name_last_effort_and_all() {
    let mut app = app();
    assert_eq!(app.model(), None);
    let set = Binding {
        endpoint: "openrouter".to_owned(),
        model: "vendor/model".to_owned(),
        effort: Some(openclank_core::record::Effort::High),
    };
    app.apply(&record(RecordBody::Model(ModelSet { model: set })));
    assert_eq!(
        app.model(),
        Some((
            "openrouter/vendor/model".to_owned(),
            Some(openclank_core::record::Effort::High)
        ))
    );
}

#[test]
fn model_names_an_endpoint_added_since_the_session_started_and_how_to_use_it() {
    let mut app = app()
        .with_models(vec!["local/qwen".parse().unwrap()])
        .with_added_endpoints(|| vec!["openrouter".parse().unwrap()]);
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert_eq!(
        finished(&mut app).join(" "),
        "Added openrouter. Start a new session to use it; `openclank --continue` picks this conversation up there."
    );
    let mut app =
        app.with_added_endpoints(|| vec!["openrouter".parse().unwrap(), "local2".parse().unwrap()]);
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(
        finished(&mut app)
            .join(" ")
            .contains("Added openrouter, local2. Start a new session to use them;")
    );
    let mut app = app.with_added_endpoints(Vec::new);
    assert_eq!(submit(&mut app, "/model"), None);
    assert_eq!(app.key(key(KeyCode::Esc)), None);
    assert!(!finished(&mut app).join(" ").contains("Added"));
}

#[test]
fn tab_completes_the_model_a_model_line_names() {
    let mut app = app().with_models(vec![
        "openrouter/vendor/alpha".parse().unwrap(),
        "openrouter/vendor/alpine".parse().unwrap(),
    ]);
    app.paste("/model open");
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    let listed = finished(&mut app);
    assert!(
        listed.contains(&"  openrouter/vendor/alpine".to_owned()),
        "{listed:?}"
    );
    app.paste("h");
    assert_eq!(app.key(key(KeyCode::Tab)), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::SetModel(Binding {
            endpoint: "openrouter".to_owned(),
            model: "vendor/alpha".to_owned(),
            effort: None,
        }))
    );
}

#[test]
fn tab_completes_an_at_path_then_lists_what_matches() {
    let mut app = app().with_path_entries(Box::new(|directory, typed| {
        let names = if directory == "src/" {
            ["app.rs", "app/"].as_slice()
        } else {
            ["notes.txt", "src/"].as_slice()
        };
        let matching = names.iter().filter(|name| name.starts_with(typed));
        matching.map(|&name| name.to_owned()).collect()
    }));
    let tab = |app: &mut App| {
        assert_eq!(app.key(key(KeyCode::Tab)), None);
        app.input.text().0.to_owned()
    };
    app.paste("read @s");
    assert_eq!(tab(&mut app), "read @src/");
    assert_eq!(tab(&mut app), "read @src/app");
    assert!(finished(&mut app).is_empty(), "nothing is listed yet");
    assert_eq!(tab(&mut app), "read @src/app");
    assert_eq!(finished(&mut app), ["  app.rs", "  app/"]);
    app.paste("x");
    assert_eq!(tab(&mut app), "read @src/appx");
    assert!(finished(&mut app).is_empty(), "no match says nothing");

    // Not before the end of the input, in Ctrl+R's search or for `/model`.
    for (draft, first) in [("@s", KeyCode::Left), ("/model @s", KeyCode::End)] {
        app.key(ctrl('u'));
        app.paste(draft);
        app.key(key(first));
        assert_eq!(tab(&mut app), draft);
        app.key(key(KeyCode::End));
    }
    app.key(ctrl('u'));
    app.paste("@s");
    app.key(ctrl('r'));
    assert_eq!(tab(&mut app), "@s");
}

#[test]
fn a_note_made_during_a_turn_waits_below_the_reply_until_the_turn_ends() {
    let mut app = app().with_models(vec!["local/qwen".parse().unwrap()]);
    app.apply(&turn_started());
    app.apply(&delta(1, "Still **going**"));
    assert_eq!(submit(&mut app, "/model qwen"), None);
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
            "● done · $0",
            "",
            "switch with /model endpoint/model",
            "",
            "switched to openrouter/vendor/other, from the next turn",
        ]
    );
}

#[test]
fn a_resumed_sessions_history_is_shown_without_reopening_its_prompts() {
    use openclank_core::provider::ContentBlock;
    use openclank_core::record::{ApprovalRequested, ModelOutput, Record, Seq, SessionId};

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
                outside_sandbox: false,
                reason: String::new(),
                call: 0,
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
    assert!(format!("{backend:?}").contains("○ vendor/model · "));
}

#[test]
fn a_listed_model_holding_a_key_is_drawn_redacted() {
    let mut redactor = openclank_core::redact::Redactor::new();
    redactor.add_key("abcdefgh-1234").unwrap();
    let mut app = App::new(Arc::new(redactor))
        .with_screen(crate::settings::Screen::Scrollback)
        .with_models(vec!["local/abcdefgh-1234".parse().unwrap()]);
    assert_eq!(submit(&mut app, "/model"), None);
    let shown = screen(&app);
    assert!(shown.contains("local/[REDACTED:credential]"), "{shown}");
    assert!(!shown.contains("abcdefgh-1234"), "{shown}");
}

mod prompt {
    use openclank_core::frontend::{EventKind, PromptAnswer};
    use openclank_core::record::{
        Answer, ApprovalAnswered, ApprovalRequested, JsonObject, Seq, ToolCall, ToolIntent,
        ToolOutcome, ToolStatus,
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
            for_session: Some(openclank_core::record::ForSession::Edits),
            always: Vec::new(),
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        })
    }

    fn finished_text(app: &mut App) -> String {
        app.take_finished(80)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn command_requested(always: &[&str]) -> RecordBody {
        RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(5),
            display: "$ cargo test --release".into(),
            for_session: None,
            always: always.iter().map(|&rule| rule.to_owned()).collect(),
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        })
    }

    #[test]
    fn a_command_prompt_shows_the_command_once_and_dont_ask_again_saves_its_rules() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(command_requested(&["cargo test"])));
        assert!(finished_text(&mut app).contains("$ cargo test --release"));
        let menu = screen(&app);
        assert!(menu.contains("Run this command?"), "{menu}");
        assert!(!menu.contains("--release"), "shown once, above: {menu}");
        assert!(
            menu.contains("Yes, and don't ask again for `cargo test` (a)"),
            "{menu}"
        );
        assert!(!menu.contains("needs you 1"), "{menu}");
        assert_eq!(
            app.key(key(KeyCode::Char('a'))),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(5),
                rules: "cargo test".to_owned(),
            })
        );
        assert!(!screen(&app).contains("Run this command?"), "answered once");
    }

    #[test]
    fn why_a_command_asks_shows_with_its_question_and_leaves_with_the_answer() {
        let why = "`cargo test` needs approval; the rest of the command would run without asking.";
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        let mut requested = command_requested(&[]);
        if let RecordBody::ApprovalRequested(asked) = &mut requested {
            why.clone_into(&mut asked.reason);
        }
        app.apply(&record(requested));
        let request = finished_text(&mut app);
        assert!(
            request.contains("$ cargo test --release") && !request.contains("needs approval"),
            "{request}"
        );
        assert!(screen(&app).contains("needs approval"), "{}", screen(&app));
        app.apply(&record(RecordBody::ApprovalAnswered(ApprovalAnswered {
            op: Seq(5),
            answer: Answer::Yes,
            always: Vec::new(),
        })));
        assert!(!screen(&app).contains("needs approval"), "{}", screen(&app));
        assert!(!finished_text(&mut app).contains("needs approval"));
    }

    /// What the session says was saved, once `code` answers the prompt
    /// `asked` and the engine records `then`.
    fn said_after(asked: RecordBody, code: char, then: &[RecordBody]) -> Vec<String> {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(asked));
        app.key(key(KeyCode::Char(code)));
        for body in then {
            app.apply(&record(body.clone()));
        }
        app.apply(&turn_finished(TurnEnd::Completed));
        let mut shown = finished(&mut app);
        shown.retain(|line| line.starts_with("Added"));
        shown
    }

    /// The call `op` starts.
    fn starts(op: u64) -> RecordBody {
        RecordBody::ToolIntent(ToolIntent {
            op: Seq(op),
            tool: "shell".to_owned(),
            args: JsonObject::new(),
            sandbox: None,
        })
    }

    #[test]
    fn dont_ask_again_says_which_rules_it_saved() {
        let one = said_after(command_requested(&["cargo test"]), 'a', &[starts(5)]);
        assert_eq!(one, ["Added allow rule: cargo test"]);
        let both = command_requested(&["cargo test", "npm test"]);
        assert_eq!(
            said_after(both, 'a', &[starts(5)]),
            ["Added allow rules: cargo test, npm test"]
        );
    }

    #[test]
    fn an_answer_that_saved_nothing_says_nothing() {
        let nothing = Vec::<String>::new();
        let command = || command_requested(&["cargo test"]);
        assert_eq!(said_after(command(), 'y', &[starts(5)]), nothing);
        assert_eq!(said_after(command(), 'n', &[starts(5)]), nothing);
        // An edit's `a` is yes for this session.
        assert_eq!(said_after(requested(), 'a', &[starts(5)]), nothing);
        let failed = RecordBody::Error(openclank_core::record::EngineError {
            class: openclank_core::frontend::RULES_REFUSED.to_owned(),
            message: "The rule was not saved: disk full".to_owned(),
        });
        assert_eq!(said_after(command(), 'a', &[failed, starts(5)]), nothing);
        // The call never started; a later one did.
        assert_eq!(said_after(command(), 'a', &[starts(9)]), nothing);
    }

    #[test]
    fn a_fetch_prompt_offers_always_for_its_host() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("web_fetch")));
        app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(5),
            display: "Fetch https://example.com/".into(),
            for_session: None,
            always: vec!["example.com".to_owned()],
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        })));
        let menu = screen(&app);
        assert!(menu.contains("Fetch this page?"), "{menu}");
        assert_eq!(
            app.key(key(KeyCode::Char('a'))),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(5),
                rules: "example.com".to_owned(),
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
                session: None,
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
                session: None,
                op: Seq(5),
                answer: PromptAnswer::Yes,
            })
        );
    }

    #[test]
    fn a_long_result_shows_its_first_lines_until_ctrl_o_expands_it() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("shell")));
        app.apply(&record(RecordBody::ToolOutcome(ToolOutcome {
            op: Seq(5),
            status: ToolStatus::Ok,
            reason: None,
            error: None,
            exit: Some(Exit::Code(0)),
            duration_ms: 1,
            result: "Exit code 0.\nstdout:\nfirst\nsecond\nstderr:\nwarning".into(),
            edit: None,
        })));
        let shown = finished_text(&mut app);
        assert!(
            shown.contains("stdout:\n") && shown.contains("first\n"),
            "{shown}"
        );
        assert!(shown.contains("… +2 lines (ctrl+o to expand)"), "{shown}");
        assert!(!shown.contains("warning"), "{shown}");
        assert!(!shown.contains("Exit code"), "{shown}");
        app.key(ctrl('o'));
        let whole = text_of(&app.take_all_finished(80));
        assert!(
            whole.contains("second\n") && whole.contains("warning"),
            "{whole}"
        );
        assert!(!whole.contains("ctrl+o to expand"), "{whole}");
        app.key(ctrl('o'));
        assert!(text_of(&app.take_all_finished(80)).contains("ctrl+o to expand"));
    }

    fn text_of(lines: &[ratatui::text::Line<'static>]) -> String {
        lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn a_servers_tool_asks_to_be_used_and_always_saves_its_servers_rule() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("mcp__github__search")));
        app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
            op: Seq(5),
            display: "mcp__github__search {\"query\":\"bug\"}".to_owned(),
            for_session: None,
            always: vec!["mcp__github".to_owned()],
            outside_sandbox: false,
            reason: String::new(),
            call: 0,
        })));
        let menu = screen(&app);
        assert!(menu.contains("Use this tool?"), "{menu}");
        assert!(
            menu.contains("Yes, and don't ask again for this server's tools (`mcp__github`)"),
            "{menu}"
        );
        assert_eq!(
            app.key(key(KeyCode::Char('a'))),
            Some(Command::AnswerAlways {
                session: None,
                op: Seq(5),
                rules: "mcp__github".to_owned(),
            })
        );
    }

    #[test]
    fn an_approval_shows_the_change_and_a_menu_the_keys_answer() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&record(call("edit")));
        app.apply(&record(requested()));
        let shown = finished_text(&mut app);
        assert!(shown.contains("edit src/lib.rs"), "{shown}");
        assert!(shown.contains("+ two"), "{shown}");
        let menu = screen(&app);
        assert!(menu.contains("Make this change?"), "{menu}");
        assert!(menu.contains("❯ Yes (y)"), "{menu}");
        assert_eq!(app.key(key(KeyCode::Char('x'))), None);
        assert_eq!(app.key(key(KeyCode::Down)), None);
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Answer {
                session: None,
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
    fn an_allowed_change_is_shown_once_and_its_plain_result_left_to_verbose() {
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
        // The display said what changed, so its result is left to verbose.
        assert!(!shown.contains("Applied edit to src/lib.rs"), "{shown}");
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

mod history {
    use super::*;

    /// What the input holds.
    fn draft(app: &App) -> &str {
        app.input.text().0
    }

    #[test]
    fn esc_twice_and_ctrl_c_clear_a_draft_into_the_history() {
        let mut app = app();
        app.paste("first draft");
        app.key(key(KeyCode::Esc));
        assert_eq!(draft(&app), "first draft", "one Esc keeps it");
        app.key(key(KeyCode::Esc));
        assert_eq!(draft(&app), "");
        app.paste("second draft");
        app.key(key(KeyCode::Esc));
        app.key(key(KeyCode::Char('!')));
        app.key(key(KeyCode::Esc));
        assert_eq!(draft(&app), "second draft!", "another key between");
        app.key(ctrl('c'));
        assert_eq!(draft(&app), "");
        app.key(key(KeyCode::Up));
        assert_eq!(draft(&app), "second draft!");
        app.key(key(KeyCode::Up));
        assert_eq!(draft(&app), "first draft");
    }

    #[test]
    fn an_esc_that_stops_a_turn_is_not_the_first_of_two() {
        let mut app = app();
        app.apply(&turn_started());
        app.paste("next");
        assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
        app.apply(&turn_finished(TurnEnd::Cancelled));
        app.key(key(KeyCode::Esc));
        assert_eq!(draft(&app), "next");
    }

    #[test]
    fn a_resumed_sessions_messages_are_in_the_history_for_up_and_ctrl_r() {
        let mut app = app();
        let input = |text: &str, source| Record {
            seq: Seq(1),
            session: SessionId::generate(),
            at: String::new(),
            body: RecordBody::UserInput(UserInput {
                text: text.to_owned(),
                source,
                state: InputState::Immediate,
            }),
        };
        app.history(&[
            input("fix the parser", InputSource::Tui),
            input("add tests", InputSource::Tui),
            input("a task piped in", InputSource::Stdin),
            input(
                &crate::command::plan_prompt("split the parser"),
                InputSource::Tui,
            ),
            input(&crate::command::init_prompt(""), InputSource::Tui),
            input(openclank_core::session::IMPLEMENT, InputSource::Tui),
        ]);
        app.key(key(KeyCode::Up));
        assert_eq!(draft(&app), "add tests", "what OpenClank wrote is left out");
        app.key(key(KeyCode::Down));
        app.key(ctrl('r'));
        for c in "pars".chars() {
            app.key(key(KeyCode::Char(c)));
        }
        assert_eq!(app.key(key(KeyCode::Enter)), None, "taken unsent");
        assert_eq!(draft(&app), "fix the parser");
    }
}

mod menu {
    use super::*;
    use crate::menu::Menu;

    fn typing(app: &mut App, text: &str) {
        for c in text.chars() {
            app.key(key(KeyCode::Char(c)));
        }
    }

    fn draft(app: &App) -> &str {
        app.input.text().0
    }

    /// The viewport's lines at `width` by `height`, trimmed.
    fn lines(app: &App, width: u16, height: u16) -> Vec<String> {
        let (backend, _) = drawn(app, width, height);
        let buffer = backend.buffer();
        (0..height)
            .map(|y| {
                let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                line.trim_end().to_owned()
            })
            .collect()
    }

    #[test]
    fn a6_typing_re_lists_the_names_that_start_with_it_above_the_input() {
        let mut app = app();
        app.menu = Menu::new(vec![(
            "release-notes".to_owned(),
            "draft release notes from the merged pull requests".to_owned(),
        )]);
        typing(&mut app, "/re");
        assert_eq!(
            lines(&app, 80, 10)[..9],
            [
                "Session",
                "❯ /remote [line]    use this session from your phone",
                "  /resume [number]  pick one of this folder's other sessions to resume",
                "Skills",
                "  /review [text]    have the reviewer agent review the current changes",
                "  /release-notes    draft release notes from the merged pull requests",
                "↑↓ move · Tab complete · Enter run · Esc close",
                &"─".repeat(80),
                "❯ /re",
            ]
        );
    }

    #[test]
    fn a_skill_written_during_the_session_is_found_as_the_menu_opens_or_its_name_is_sent() {
        let found = Arc::new(std::sync::Mutex::new(Vec::new()));
        let finds = Arc::clone(&found);
        let mut app = app().with_skills(Box::new(move || finds.lock().unwrap().clone()));
        let skill = |name: &str| (name.to_owned(), format!("what {name} does"));
        found.lock().unwrap().push(skill("notes"));
        assert!(
            matches!(submit(&mut app, "/notes today"), Some(Command::Submit(_))),
            "sent, not called no command"
        );
        found.lock().unwrap().push(skill("deploy"));
        typing(&mut app, "/de");
        assert!(
            lines(&app, 80, 10).contains(&"❯ /deploy  what deploy does".to_owned()),
            "{:?}",
            lines(&app, 80, 10)
        );
    }

    #[test]
    fn enter_sends_the_selected_command_into_the_history() {
        let mut app = app();
        typing(&mut app, "/co");
        app.key(key(KeyCode::Down));
        assert_eq!(app.key(key(KeyCode::Enter)), None, "/cost shows a note");
        typing(&mut app, "/comp");
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Compact(String::new()))
        );
        assert_eq!(draft(&app), "");
        app.key(key(KeyCode::Up));
        assert_eq!(draft(&app), "/compact");
    }

    #[test]
    fn enter_on_plan_waits_for_its_task_and_tab_completes_a_name() {
        let mut app = app();
        typing(&mut app, "/pl");
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        assert_eq!(draft(&app), "/plan ");
        typing(&mut app, "fix it");
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Plan(crate::command::plan_prompt("fix it")))
        );
        typing(&mut app, "/perm");
        app.key(key(KeyCode::Tab));
        assert_eq!(draft(&app), "/permissions ");
    }

    #[test]
    fn up_walks_the_history_past_a_command() {
        let mut app = app();
        for line in ["first message", "/cost", "last message"] {
            submit(&mut app, line);
        }
        for _ in 0..3 {
            app.key(key(KeyCode::Up));
        }
        assert_eq!(draft(&app), "first message");
    }

    #[test]
    fn down_past_a_recalled_command_gives_the_draft_back() {
        let mut app = app();
        submit(&mut app, "/cost");
        typing(&mut app, "my draft");
        app.key(key(KeyCode::Up));
        assert_eq!(draft(&app), "/cost");
        app.key(key(KeyCode::Down));
        assert_eq!(draft(&app), "my draft");
    }

    #[test]
    fn an_edit_to_a_recalled_command_opens_the_menu() {
        let mut app = app();
        submit(&mut app, "/cost");
        app.key(key(KeyCode::Up));
        assert!(app.menu_typed().is_none(), "recalled, not typed");
        app.key(key(KeyCode::Backspace));
        assert_eq!(app.menu_typed(), Some("/cos"));
    }

    #[test]
    fn esc_closes_the_menu_and_keeps_the_text_until_it_changes() {
        let mut app = app();
        app.apply(&turn_started());
        typing(&mut app, "/re");
        assert_eq!(app.key(key(KeyCode::Esc)), None, "not a cancel");
        assert_eq!(draft(&app), "/re");
        assert!(!lines(&app, 80, 7).iter().any(|line| line == "Session"));
        typing(&mut app, "s");
        assert!(lines(&app, 80, 7).iter().any(|line| line == "Session"));
    }
}

mod permissions {
    use openclank_core::frontend::{EventKind, ListedRule, Permissions};
    use openclank_core::permissions::Decision;
    use openclank_core::record::PermissionMode;

    use super::*;
    use crate::testing::event;
    use crate::theme::{self, Role};

    #[test]
    fn permissions_opens_the_modes_or_switches_the_mode() {
        let mut app = app();
        assert_eq!(submit(&mut app, "/permissions"), None);
        assert!(app.picker.is_some());
        app.key(key(KeyCode::Esc));
        assert_eq!(
            submit(&mut app, "/permissions allow"),
            Some(Command::SetMode(PermissionMode::Allow))
        );
        assert_eq!(submit(&mut app, "/permissions everything"), None);
        assert!(
            finished(&mut app)
                .join("\n")
                .contains("`/permissions everything` isn't one of its forms.")
        );
    }

    fn shift_tab() -> KeyEvent {
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
    }

    fn in_mode(app: &mut App, mode: PermissionMode) {
        app.apply(&record(RecordBody::Mode(openclank_core::record::ModeSet {
            mode,
        })));
    }

    #[test]
    fn shift_tab_has_no_mode_to_switch_from_before_the_records_name_one() {
        assert_eq!(app().key(shift_tab()), None);
    }

    #[test]
    fn shift_tab_is_ignored_while_a_question_is_open() {
        let mut app = app();
        in_mode(&mut app, PermissionMode::Ask);
        app.apply(&turn_started());
        app.apply(&record(RecordBody::ToolCall(
            openclank_core::record::ToolCall {
                op: Seq(5),
                call_id: "c".to_owned(),
                tool: "shell".to_owned(),
                args_display: String::new(),
            },
        )));
        app.apply(&record(RecordBody::ApprovalRequested(
            openclank_core::record::ApprovalRequested {
                op: Seq(5),
                display: "$ make".to_owned(),
                for_session: None,
                always: Vec::new(),
                outside_sandbox: false,
                reason: String::new(),
                call: 0,
            },
        )));
        assert_eq!(app.key(shift_tab()), None);
        assert!(screen(&app).contains("Run this command?"));
        app.apply(&record(RecordBody::ApprovalAnswered(
            openclank_core::record::ApprovalAnswered {
                op: Seq(5),
                answer: openclank_core::record::Answer::No,
                always: Vec::new(),
            },
        )));
        app.apply(&turn_finished(TurnEnd::Completed));
        submit(&mut app, "/undo");
        app.apply(&event(EventKind::UndoAsks {
            turn: 1,
            text: "Undo turn 1?".to_owned(),
        }));
        assert_eq!(app.key(shift_tab()), None);
        assert!(app.picker.is_some());
    }

    /// The viewport drawn tall enough for the whole panel, its rows
    /// trimmed.
    fn panel(app: &App) -> Vec<String> {
        let (backend, _) = drawn(app, 100, 40);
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
    fn add_and_remove_say_what_they_did_and_a_refused_one_says_nothing_later() {
        let mut app = app();
        let rules = || {
            event(EventKind::Permissions(Permissions {
                mode: PermissionMode::Ask,
                rules: vec![],
                problems: vec![],
                switches: vec![],
            }))
        };
        for (line, said) in [
            (
                "/permissions add git status",
                "Added allow rule: git status",
            ),
            (
                "/permissions remove git status",
                "Removed allow rule: git status",
            ),
        ] {
            submit(&mut app, line);
            app.apply(&rules());
            assert!(app.picker.is_none(), "{line}");
            let shown = finished(&mut app);
            assert!(shown.contains(&said.to_owned()), "{shown:?}");
        }
        submit(&mut app, "/permissions remove npm test");
        app.apply(&record(RecordBody::Error(
            openclank_core::record::EngineError {
                class: openclank_core::frontend::RULES_REFUSED.to_owned(),
                message: "No allow rule of yours reads `npm test`.".to_owned(),
            },
        )));
        finished(&mut app);
        // The Rules tab, from the Modes tab's Tab.
        app.apply(&rules());
        assert!(app.picker.is_some());
        assert_eq!(finished(&mut app), Vec::<String>::new());
    }

    #[test]
    fn an_added_rule_says_so_with_what_is_wrong_with_a_rules_file() {
        let mut app = app();
        submit(&mut app, "/permissions add git status");
        app.apply(&event(EventKind::Permissions(Permissions {
            mode: PermissionMode::Ask,
            rules: vec![],
            problems: vec!["/rules.toml, line 2: unknown field `x`".to_owned()],
            switches: vec![],
        })));
        assert!(app.picker.is_none());
        let shown = finished(&mut app);
        let said = [
            "Added allow rule: git status",
            "! /rules.toml, line 2: unknown field `x`; using the rules read before it broke",
        ];
        assert!(shown.ends_with(&said.map(str::to_owned)), "{shown:?}");
    }

    #[test]
    fn a_changed_rule_and_a_turned_switch_are_each_said_once() {
        use openclank_core::permissions::Autonomy;

        let shown = |git| {
            event(EventKind::Permissions(Permissions {
                mode: PermissionMode::Ask,
                rules: vec![],
                problems: vec![],
                switches: vec![
                    (Autonomy::Git, git),
                    (Autonomy::PushOrigin, false),
                    (Autonomy::FetchAny, false),
                ],
            }))
        };
        let mut app = app();
        submit(&mut app, "/permissions add git status");
        app.apply(&shown(false));
        finished(&mut app);
        app.apply(&shown(false));
        assert!(app.picker.is_some());
        assert_eq!(finished(&mut app), Vec::<String>::new());
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Enter));
        app.apply(&shown(true));
        assert!(finished(&mut app).contains(&"Turned on: Git without asking".to_owned()));
        app.apply(&shown(true));
        assert_eq!(finished(&mut app), Vec::<String>::new());
    }

    #[test]
    fn the_rules_tab_shows_each_rule_with_its_source_and_esc_leaves_nothing() {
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
            problems: vec!["/repo/config.toml, line 2: unknown field `allow`".to_owned()],
            switches: vec![],
        })));
        let shown = panel(&app);
        for line in [
            " Modes   Rules",
            "In full at https://openclank.ai/docs/permissions",
            "Rules  in auto, allow rules let commands leave the sandbox",
            "  ask    git push  built in",
            "  allow  cargo test  /work/config/rules.toml",
            "  /permissions add <words> adds an allow rule; remove <words> takes one out",
            "  ! /repo/config.toml, line 2: unknown field `allow`; using the rules read before it broke",
            "Tab switches, Esc or type to close",
        ] {
            assert!(shown.iter().any(|row| row == line), "{line}: {shown:#?}");
        }
        // A phone's width keeps the heading on one row.
        let (narrow, _) = drawn(&app, 60, 40);
        assert!(
            format!("{narrow:?}")
                .contains("\"Rules  in auto, allow rules let commands leave the sandbox  \""),
            "{narrow:?}"
        );
        assert!(
            !shown.iter().any(|row| row.contains("Autonomy")),
            "none without a configuration directory"
        );
        let rule = shown
            .iter()
            .position(|row| row == "  ask    git push  built in")
            .unwrap();
        let (backend, _) = drawn(&app, 100, 40);
        let rule_cell = &backend.buffer()[(9, u16::try_from(rule).unwrap())];
        assert_eq!(rule_cell.style().fg, theme::style(Role::Accent).fg);
        assert_eq!(app.key(key(KeyCode::Esc)), None);
        assert!(app.picker.is_none());
        assert_eq!(finished(&mut app), Vec::<String>::new());
    }

    #[test]
    fn the_panel_names_each_switch_opens_on_keeping_them_and_turning_one_leaves_one_line() {
        use openclank_core::permissions::Autonomy;

        let switches = |git| {
            event(EventKind::Permissions(Permissions {
                mode: PermissionMode::Auto,
                rules: vec![],
                problems: vec![],
                switches: vec![
                    (Autonomy::Git, git),
                    (Autonomy::PushOrigin, true),
                    (Autonomy::FetchAny, false),
                ],
            }))
        };
        let mut app = app();
        app.apply(&switches(false));
        let shown = panel(&app);
        for line in [
            "Autonomy  off by default; turning one off removes its rules, yours too",
            "  on   Push to origin without asking: allows `git push origin`",
            "       Your commits reach origin unasked, force pushes included.",
            "  off  Fetch any site without asking in auto mode: fetches `*`",
            "❯ Keep as it is",
            "  Turn on: Git without asking",
            "  Turn off: Push to origin without asking",
        ] {
            assert!(shown.iter().any(|row| row == line), "{line}: {shown:#?}");
        }
        assert!(
            shown
                .iter()
                .any(|row| row
                    .starts_with("  off  Git without asking: allows `git add`, `git commit`")),
            "{shown:#?}"
        );
        assert_eq!(app.key(key(KeyCode::Down)), None);
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::SetAutonomy {
                switch: Autonomy::Git,
                on: true
            })
        );
        app.apply(&switches(true));
        assert_eq!(finished(&mut app), ["Turned on: Git without asking"]);
        // A switch that didn't turn leaves no line.
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Enter));
        app.apply(&switches(true));
        assert_eq!(finished(&mut app), Vec::<String>::new());
        assert!(
            panel(&app)
                .iter()
                .any(|row| row == "  Turn off: Git without asking")
        );
        // Enter at once keeps every switch as it is, and leaves nothing.
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        app.apply(&switches(true));
        assert_eq!(app.key(key(KeyCode::Esc)), None);
        assert_eq!(finished(&mut app), Vec::<String>::new());
    }

    #[test]
    fn the_panel_fits_80_by_24_with_the_built_in_hosts_as_a_count() {
        use openclank_core::permissions::Autonomy;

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
                    rule: "web_fetch from 41 documentation hosts, listed at https://openclank.ai/docs/tools".to_owned(),
                    source: None,
                },
            ],
            problems: vec![],
            switches: vec![
                (Autonomy::Git, false),
                (Autonomy::PushOrigin, false),
                (Autonomy::FetchAny, false),
            ],
        })));
        let (backend, _) = drawn(&app, 80, 24);
        assert_snapshot!(format!("{backend:?}"));
    }

    #[test]
    fn a_mode_change_leaves_one_line_auto_the_sandboxs_check_and_a_refusal_none() {
        use openclank_core::tools::command::AutoRuns;

        let mut app = app();
        in_mode(&mut app, PermissionMode::Ask);
        assert_eq!(finished(&mut app), Vec::<String>::new(), "the start's mode");
        in_mode(&mut app, PermissionMode::Allow);
        assert_eq!(finished(&mut app), ["Mode: allow"]);
        in_mode(&mut app, PermissionMode::Allow);
        assert_eq!(finished(&mut app), Vec::<String>::new(), "no change");
        assert_eq!(
            submit(&mut app, "/permissions auto"),
            Some(Command::SetMode(PermissionMode::Auto))
        );
        app.apply(&record(RecordBody::Error(
            openclank_core::record::EngineError {
                class: "mode".to_owned(),
                message: "Auto mode runs here only without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions".to_owned(),
            },
        )));
        let shown = finished(&mut app).join("\n");
        assert!(
            shown.contains("Auto mode runs here only without the sandbox"),
            "{shown}"
        );
        assert!(!shown.contains("Mode:"), "{shown}");
        assert!(!shown.contains("ready"), "{shown}");
        in_mode(&mut app, PermissionMode::Auto);
        let switched = app.take_finished(80);
        let texts: Vec<String> = switched.iter().map(ToString::to_string).collect();
        assert_eq!(texts, ["", "Mode: auto", "● sandbox ready"]);
        assert_eq!(
            switched[2].spans[0].style.fg,
            Some(ratatui::style::Color::Green)
        );
        app.open_status();
        assert!(
            screen(&app).contains("Sandbox  ready"),
            "the switch checked it: {}",
            screen(&app)
        );
        let mut off = app_in(AutoRuns::Unsandboxed);
        in_mode(&mut off, PermissionMode::Ask);
        in_mode(&mut off, PermissionMode::Auto);
        assert_eq!(
            finished(&mut off),
            [
                "Mode: auto",
                "The sandbox is off: commands run as you, without asking."
            ]
        );
    }

    #[test]
    fn shift_tab_leaves_no_mode_line_and_a_typed_switch_still_does() {
        let mut app = app();
        in_mode(&mut app, PermissionMode::Ask);
        assert_eq!(
            app.key(shift_tab()),
            Some(Command::SetMode(PermissionMode::Allow))
        );
        in_mode(&mut app, PermissionMode::Allow);
        assert_eq!(lines(&mut app), Vec::<String>::new());
        assert!(screen(&app).contains("allow"), "the status line shows it");
        assert_eq!(
            submit(&mut app, "/permissions ask"),
            Some(Command::SetMode(PermissionMode::Ask))
        );
        in_mode(&mut app, PermissionMode::Ask);
        assert_eq!(lines(&mut app), ["Mode: ask"]);
        app.key(shift_tab());
        in_mode(&mut app, PermissionMode::Allow);
        assert_eq!(lines(&mut app), Vec::<String>::new());
        submit(&mut app, "/permissions read");
        in_mode(&mut app, PermissionMode::Read);
        assert_eq!(lines(&mut app), ["Mode: read"]);
    }

    /// The lines finished since the last call, without the blank rows
    /// between them.
    fn lines(app: &mut App) -> Vec<String> {
        finished(app)
            .into_iter()
            .filter(|line| !line.is_empty())
            .collect()
    }

    fn app_in(auto: openclank_core::tools::command::AutoRuns) -> App {
        app().with_auto(auto)
    }
}

mod undo {
    use openclank_core::frontend::{Command, EventKind};
    use openclank_core::record::{RecordBody, Undone};

    use super::*;
    use crate::testing::event;

    #[test]
    fn undo_asks_the_engine_and_a_confirmation_sends_it_again_confirmed() {
        let mut app = app();
        assert_eq!(
            submit(&mut app, "/undo"),
            Some(Command::Undo { confirmed: None })
        );
        app.apply(&event(EventKind::UndoAsks {
            turn: 2,
            text: "Undo turn 2 (\"x\")? These files changed after it; those changes will be lost:\n  a.rs   changed"
                .to_owned(),
        }));
        let shown = finished(&mut app).join("\n");
        assert!(shown.contains("  a.rs   changed"), "{shown}");
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Undo { confirmed: Some(2) })
        );
        app.apply(&event(EventKind::UndoAsks {
            turn: 2,
            text: "Undo turn 2?".to_owned(),
        }));
        app.key(key(KeyCode::Down));
        assert_eq!(app.key(key(KeyCode::Enter)), None, "no cancels it");
    }

    #[test]
    fn keys_typed_before_the_confirmation_appeared_cannot_answer_it() {
        let mut app = app();
        assert_eq!(app.question(), None);
        app.apply(&event(EventKind::UndoAsks {
            turn: 2,
            text: "Undo turn 2?".to_owned(),
        }));
        let first = app.question();
        assert_eq!(first, Some(crate::app::Question::Confirmation(1)));
        // The terminal blocks answers while the question is new to it.
        app.block_answers(true);
        assert_eq!(app.key(key(KeyCode::Up)), None);
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        app.block_answers(false);
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::Undo { confirmed: Some(2) })
        );
        app.apply(&event(EventKind::UndoAsks {
            turn: 1,
            text: "Undo turn 1?".to_owned(),
        }));
        assert_ne!(app.question(), first, "each confirmation is a new question");
    }

    #[test]
    fn an_undo_says_what_it_put_back_and_that_commands_and_agents_may_have_left_changes() {
        let mut app = app();
        app.apply(&record(RecordBody::Undone(Undone {
            turn: 7,
            input: "add a retry".to_owned(),
            restored: vec!["a.rs".to_owned(), "b.rs".to_owned()],
            deleted: vec!["c.rs".to_owned()],
            skipped: vec!["d.rs (it is now a link)".to_owned()],
            failed: Vec::new(),
            commands: 3,
            agents: vec!["fixer".to_owned()],
        })));
        assert_eq!(
            finished(&mut app),
            [
                "Undid turn 7 (\"add a retry\"): restored 2 files, deleted 1.",
                "  left as it is: d.rs (it is now a link)",
                "It also ran 3 commands and delegated to fixer. Changes they made to other files",
                "may remain; see /diff.",
            ]
        );
    }
}

mod plan {
    use openclank_core::frontend::Command;
    use openclank_core::record::{ModeSet, PermissionMode, RecordBody, TurnEnd};

    use super::*;
    use crate::command::KEEP_PLANNING;
    use crate::settings::Screen;

    fn planning() -> App {
        let mut app = app();
        let sent = submit(&mut app, "/plan  add a flag\n");
        assert!(
            matches!(&sent, Some(Command::Plan(text)) if text.ends_with("The task: add a flag")),
            "{sent:?}"
        );
        app
    }

    #[test]
    fn a_completed_planning_turn_offers_to_accept_the_plan() {
        let mut app = planning();
        app.apply(&turn_finished(TurnEnd::Cancelled));
        assert_eq!(app.key(key(KeyCode::Enter)), None, "no list after a cancel");
        app.apply(&turn_finished(TurnEnd::Completed));
        app.key(key(KeyCode::Down));
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::AcceptPlan { clear: true })
        );
        app.apply(&turn_finished(TurnEnd::Completed));
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            None,
            "accepted plans are done"
        );
    }

    #[test]
    fn keeping_on_planning_offers_the_plan_again_after_the_next_turn() {
        let mut app = planning();
        app.apply(&turn_finished(TurnEnd::Completed));
        app.key(key(KeyCode::End));
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        app.apply(&turn_finished(TurnEnd::Completed));
        assert_eq!(
            app.key(key(KeyCode::Enter)),
            Some(Command::AcceptPlan { clear: false })
        );
    }

    /// Planning, with the offer open over `draft`, written before it.
    fn offered(draft: &str) -> App {
        let mut app = planning();
        app.paste(draft);
        app.apply(&turn_finished(TurnEnd::Completed));
        assert!(screen(&app).contains("Accept the plan?"));
        app
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            assert_eq!(app.key(key(KeyCode::Char(c))), None, "{c}");
        }
    }

    /// Whether `sent` is the message "hold on".
    fn held_on(sent: Option<&Command>) -> bool {
        matches!(sent, Some(Command::Submit(sent)) if sent.text == "hold on")
    }

    const PICKS: &str = "↑↓ to move, Enter to pick, Esc to close";
    const SENDS: &str = "Enter sends what you typed, Esc closes";
    const HOLDS: &str = "Clear the text to pick, Esc closes";

    /// The offer's items as shown, the highlighted one after ❯, and its
    /// keys' line.
    fn offer(app: &App) -> Vec<String> {
        let (backend, _) = drawn(app, 80, 12);
        let cells = &backend.buffer().content;
        let mut rows = cells
            .chunks(80)
            .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
            .map(|row: String| row.trim_end().to_owned())
            .skip_while(|row| row != "Accept the plan?");
        assert!(rows.next().is_some(), "the offer is on the screen");
        rows.take(4).collect()
    }

    /// The offer with the item at `highlighted` marked, over `keys`.
    fn shows(highlighted: usize, keys: &str) -> Vec<String> {
        let items = crate::command::PLAN_CHOICES.iter().enumerate();
        let mut rows: Vec<String> = items
            .map(|(at, item)| format!("{}{item}", if at == highlighted { "❯ " } else { "  " }))
            .collect();
        rows.push(keys.to_owned());
        rows
    }

    #[test]
    fn the_offer_stays_while_you_type_and_leaves_when_you_send() {
        for pasted in [false, true] {
            let mut app = offered("");
            if pasted {
                app.paste("hold on");
            } else {
                for c in "hold on".chars() {
                    typed(&mut app, &c.to_string());
                    assert_eq!(offer(&app), shows(KEEP_PLANNING, SENDS), "after {c}");
                }
            }
            assert_eq!(app.input.text().0, "hold on");
            assert_eq!(offer(&app), shows(KEEP_PLANNING, SENDS));
            let sent = app.key(key(KeyCode::Enter));
            assert!(held_on(sent.as_ref()), "{sent:?}");
            assert!(!screen(&app).contains("Accept the plan?"), "it closed");
            app.apply(&turn_finished(TurnEnd::Completed));
            assert_eq!(offer(&app), shows(0, PICKS), "still planning");
        }
    }

    #[test]
    fn a_draft_from_before_the_offer_is_sent_or_edited_and_accepts_nothing() {
        for blocked in [false, true] {
            let mut app = offered("hold only");
            // As before the offer is on the screen, when no answer counts.
            app.block_answers(blocked);
            app.key(key(KeyCode::Backspace));
            app.key(key(KeyCode::Backspace));
            assert_eq!(app.input.text().0, "hold on");
            let sent = app.key(key(KeyCode::Enter));
            assert!(held_on(sent.as_ref()), "blocked: {blocked}, {sent:?}");
            assert!(app.input.is_empty());
        }
    }

    #[test]
    fn typing_highlights_the_last_item_and_deleting_it_all_gives_the_highlight_back() {
        for (downs, clear) in [(0, false), (1, true)] {
            let mut app = offered("");
            for _ in 0..downs {
                app.key(key(KeyCode::Down));
            }
            assert_eq!(offer(&app), shows(downs, PICKS));
            typed(&mut app, "no");
            app.key(key(KeyCode::Backspace));
            assert_eq!(offer(&app), shows(KEEP_PLANNING, SENDS));
            app.key(key(KeyCode::Backspace));
            assert_eq!(offer(&app), shows(downs, PICKS));
            assert_eq!(
                app.key(key(KeyCode::Enter)),
                Some(Command::AcceptPlan { clear })
            );
        }
    }

    #[test]
    fn no_key_accepts_the_plan_while_the_input_holds_text() {
        let alt_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT);
        let ctrl_enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
        for (draft, moves) in [("hold on", 0), ("hold on", 1), ("one\ntwo", 1), (" \n ", 1)] {
            for enter in [key(KeyCode::Enter), alt_enter, ctrl_enter] {
                let mut app = offered("");
                for _ in 0..moves {
                    app.key(key(KeyCode::Down));
                }
                app.paste(draft);
                let keys = if draft.trim().is_empty() {
                    HOLDS
                } else {
                    SENDS
                };
                for code in [KeyCode::Up, KeyCode::Down, KeyCode::Home, KeyCode::End] {
                    assert_eq!(app.key(key(code)), None);
                    assert_eq!(offer(&app), shows(KEEP_PLANNING, keys));
                }
                let sent = app.key(enter);
                let sends = enter != alt_enter && !draft.trim().is_empty();
                assert_eq!(
                    matches!(&sent, Some(Command::Submit(sent)) if sent.text == draft),
                    sends,
                    "{draft:?}, {enter:?}: {sent:?}"
                );
                assert_eq!(sent.is_some(), sends, "{draft:?}, {enter:?}: {sent:?}");
                assert_eq!(app.picker.is_none(), sends, "it leaves only when sent");
            }
        }
    }

    #[test]
    fn a_search_of_the_history_over_the_offer_keeps_its_enter_and_esc() {
        for (ends, draft) in [(KeyCode::Enter, "hold on"), (KeyCode::Esc, "")] {
            let mut app = offered("");
            app.input.remember("hold on".to_owned());
            app.key(ctrl('r'));
            typed(&mut app, "hold");
            assert_eq!(offer(&app), shows(KEEP_PLANNING, HOLDS));
            assert_eq!(app.key(key(ends)), None);
            assert!(!app.input.searching());
            assert_eq!(app.input.text().0, draft);
            let (highlighted, keys) = if draft.is_empty() {
                (0, PICKS)
            } else {
                (KEEP_PLANNING, SENDS)
            };
            assert_eq!(offer(&app), shows(highlighted, keys), "{ends:?}");
        }
    }

    #[test]
    fn alt_enter_and_shift_enter_pick_as_enter_does_while_the_input_is_empty() {
        for modifier in [KeyModifiers::ALT, KeyModifiers::SHIFT] {
            assert_eq!(
                offered("").key(KeyEvent::new(KeyCode::Enter, modifier)),
                Some(Command::AcceptPlan { clear: false })
            );
        }
    }

    #[test]
    fn esc_closes_the_offer_and_keeps_the_draft_and_the_planning() {
        for draft in ["", "hold on"] {
            let mut app = offered("");
            app.paste(draft);
            assert_eq!(app.key(key(KeyCode::Esc)), None);
            assert!(!screen(&app).contains("Accept the plan?"));
            assert_eq!(app.input.text().0, draft);
            assert_eq!(app.key(ctrl('c')), None);
            app.apply(&turn_finished(TurnEnd::Completed));
            assert!(screen(&app).contains("Accept the plan?"));
        }
    }

    #[test]
    fn the_cursor_sits_in_the_draft_under_the_offer() {
        for tasks_open in [false, true] {
            let mut app = offered("");
            if tasks_open {
                app.open_tasks();
            }
            typed(&mut app, "hold");
            let (backend, cursor) = drawn(&app, 80, 12);
            assert!(format!("{backend:?}").contains("cursor: true"));
            assert_eq!((cursor.x, cursor.y), (6, 10));
        }
    }

    #[test]
    fn a_slash_opens_the_menu_in_place_of_the_offer_and_a_command_runs() {
        let mut app = offered("");
        typed(&mut app, "/");
        let shown = screen(&app);
        assert!(!shown.contains("Accept the plan?"), "{shown}");
        assert!(app.menu_typed().is_some());
        typed(&mut app, "cost");
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        assert!(app.picker.is_none(), "it closed");

        // A name begun before the offer hid its menu: a key shows it again.
        let mut app = offered("/co");
        assert_eq!(offer(&app), shows(KEEP_PLANNING, HOLDS));
        assert_eq!(app.key(key(KeyCode::Down)), None);
        assert!(!screen(&app).contains("Accept the plan?"));
        assert!(app.menu_typed().is_some());
    }

    #[test]
    fn a_message_from_the_phone_closes_the_offer_and_leaves_the_desks_draft() {
        let mut app = offered("draft");
        let sent = app.submit("hold on".to_owned());
        assert!(held_on(sent.as_ref()), "{sent:?}");
        assert!(app.picker.is_none());
        assert_eq!(app.input.text().0, "draft");
    }

    #[test]
    fn shift_tab_switches_the_mode_only_over_a_draft_and_the_offer_goes_with_planning() {
        let mode = |mode| record(RecordBody::Mode(ModeSet { mode }));
        let mut app = planning();
        app.apply(&mode(PermissionMode::Read));
        app.apply(&turn_finished(TurnEnd::Completed));
        assert_eq!(app.key(key(KeyCode::BackTab)), None);
        typed(&mut app, "hold on");
        assert!(matches!(
            app.key(key(KeyCode::BackTab)),
            Some(Command::SetMode(..))
        ));
        assert!(app.picker.is_some());
        app.apply(&mode(PermissionMode::Ask));
        assert!(app.picker.is_none(), "no plan is left to accept");
    }

    #[test]
    fn ctrl_o_and_ctrl_t_leave_the_offer_and_its_draft() {
        for draft in ["", "hold on"] {
            let mut app = offered(draft);
            let expanded = app.expanded();
            assert_eq!(app.key(ctrl('o')), None);
            assert_ne!(app.expanded(), expanded);
            assert_eq!(app.key(ctrl('t')), None);
            assert!(app.tasks.is_none(), "it would open unseen");
            assert!(screen(&app).contains("Accept the plan?"));
            assert_eq!(app.input.text().0, draft);
        }
    }

    #[test]
    fn typing_leaves_the_offers_height_as_it_is_at_every_width() {
        for plain in [false, true] {
            if plain {
                crate::mark::use_plain_forms();
            }
            let empty = offered("");
            for draft in ["x", " "] {
                let drafting = offered(draft);
                for width in 20..=120 {
                    assert_eq!(
                        drafting.height(width, Screen::Scrollback),
                        empty.height(width, Screen::Scrollback),
                        "{draft:?} at {width}, plain: {plain}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_narrow_window_keeps_the_whole_draft_and_the_offers_last_rows() {
        let app = offered("one\ntwo\nthree");
        let (backend, _) = drawn(&app, 40, 9);
        let shown = format!("{backend:?}");
        for text in ["one", "two", "three", "❯ No, keep planning", "Enter sends"] {
            assert!(shown.contains(text), "{text}: {shown}");
        }
    }

    #[test]
    fn switching_the_mode_leaves_planning() {
        let mut app = planning();
        app.apply(&record(RecordBody::Mode(ModeSet {
            mode: PermissionMode::Read,
        })));
        app.apply(&record(RecordBody::Mode(ModeSet {
            mode: PermissionMode::Allow,
        })));
        app.apply(&turn_finished(TurnEnd::Completed));
        assert_eq!(app.key(key(KeyCode::Enter)), None);
    }

    #[test]
    fn keys_typed_before_the_offer_appeared_cannot_accept_the_plan() {
        let mut app = planning();
        app.apply(&turn_finished(TurnEnd::Completed));
        let first = app.question();
        assert_eq!(first, Some(crate::app::Question::Confirmation(1)));
        // The terminal blocks answers while the question is new to it.
        app.block_answers(true);
        assert_eq!(app.key(key(KeyCode::Enter)), None);
        app.block_answers(false);
        app.key(key(KeyCode::End));
        assert_eq!(app.key(key(KeyCode::Enter)), None, "keeps planning");
        app.apply(&turn_finished(TurnEnd::Completed));
        assert_ne!(app.question(), first, "each offer is a new question");
    }

    #[test]
    fn plan_without_a_task_says_how_to_use_it() {
        let mut app = app();
        // Past the name, so the menu, where Enter waits for the task, is
        // closed.
        assert_eq!(submit(&mut app, "/plan "), None);
        assert!(finished(&mut app).join("\n").contains("/plan <task>"));
    }
}

mod delegation {
    use openclank_core::frontend::{Event, EventKind, PromptAnswer};
    use openclank_core::record::{
        AgentEnding, AgentReport, Appended, ApprovalRequested, BackgroundCommandEnded,
        CommandEnding, Delegated, Exit, JsonObject, Money, RequestOutcome, RequestStarted,
        RequestStatus, Spending, ToolCall, ToolIntent, ToolOutcome, ToolStatus, TurnEnd,
        TurnFinished, Usage,
    };
    use serde_json::json;

    use super::*;

    /// The session's own id, and its agent's.
    pub(super) const PARENT: &str = "019a6d0e-7c00-7000-8000-0000000000a1";
    pub(super) const CHILD: &str = "019a6d0e-7c00-7000-8000-0000000000c1";

    pub(super) fn id(text: &str) -> SessionId {
        text.parse().unwrap()
    }

    pub(super) fn in_session(session: &str, body: RecordBody) -> Event {
        Event {
            session: id(session),
            kind: EventKind::Record(Box::new(Appended {
                line: String::new(),
                record: Record {
                    seq: Seq(1),
                    session: id(session),
                    at: String::new(),
                    body,
                },
            })),
        }
    }

    pub(super) fn args(value: &serde_json::Value) -> JsonObject {
        value.as_object().unwrap().clone()
    }

    /// The session delegating "Find the retries." to the explorer as op 5.
    fn delegating() -> Vec<Event> {
        vec![
            in_session(
                PARENT,
                RecordBody::ToolCall(ToolCall {
                    op: Seq(5),
                    call_id: "d".to_owned(),
                    tool: "delegate".to_owned(),
                    args_display: String::new(),
                }),
            ),
            in_session(
                PARENT,
                RecordBody::ToolIntent(ToolIntent {
                    op: Seq(5),
                    tool: "delegate".to_owned(),
                    args: args(
                        &json!({ "agent": "explorer", "task": "Find the retries.\nAll of them." }),
                    ),
                    sandbox: None,
                }),
            ),
            in_session(
                PARENT,
                RecordBody::Delegated(Delegated {
                    op: Seq(5),
                    child: id(CHILD),
                    agent: "explorer".to_owned(),
                    label: "explorer".to_owned(),
                }),
            ),
        ]
    }

    /// The agent's request as op 4, costing a cent.
    fn agent_request() -> Vec<Event> {
        vec![
            in_session(
                CHILD,
                RecordBody::RequestStarted(RequestStarted {
                    op: Seq(4),
                    attempt: 1,
                    endpoint: "openrouter".to_owned(),
                    model: "vendor/model".to_owned(),
                }),
            ),
            in_session(
                CHILD,
                RecordBody::RequestOutcome(RequestOutcome {
                    op: Seq(4),
                    attempt: 1,
                    status: RequestStatus::Completed,
                    error: None,
                    usage: Usage {
                        input: 100,
                        ..Usage::default()
                    },
                    cost_usd: Some("0.01".parse::<Money>().unwrap()),
                    stop_reason: None,
                }),
            ),
        ]
    }

    fn outcome() -> Event {
        in_session(
            PARENT,
            RecordBody::ToolOutcome(ToolOutcome {
                op: Seq(5),
                status: ToolStatus::Ok,
                reason: None,
                error: None,
                exit: None,
                duration_ms: 0,
                result: "In src/net.rs.".to_owned(),
                edit: None,
            }),
        )
    }

    #[test]
    fn an_agents_approval_names_it_and_is_a_new_question_with_its_own_op() {
        let mut app = app();
        app.apply(&turn_started());
        for event in delegating() {
            app.apply(&event);
        }
        app.apply(&in_session(
            CHILD,
            RecordBody::ToolCall(ToolCall {
                op: Seq(5),
                call_id: "s".to_owned(),
                tool: "shell".to_owned(),
                args_display: String::new(),
            }),
        ));
        app.apply(&in_session(
            CHILD,
            RecordBody::ApprovalRequested(ApprovalRequested {
                op: Seq(5),
                display: "$ make build".to_owned(),
                for_session: None,
                always: Vec::new(),
                outside_sandbox: false,
                reason: String::new(),
                call: 0,
            }),
        ));
        // The command shows once, above its question, as it opens.
        assert!(finished(&mut app).join("\n").contains("$ make build"));
        let menu = screen(&app);
        assert!(
            menu.contains("explorer wants to run this command"),
            "{menu}"
        );
        assert_eq!(
            app.question(),
            Some(crate::app::Question::Prompt(Some(id(CHILD)), Seq(5))),
            "not the session's own prompt for op 5"
        );
        assert_eq!(
            app.key(key(KeyCode::Char('y'))),
            Some(Command::Answer {
                session: Some(id(CHILD)),
                op: Seq(5),
                answer: PromptAnswer::Yes,
            })
        );
    }

    pub(super) const SECOND: &str = "019a6d0e-7c00-7000-8000-0000000000c2";

    /// The session starting `child` in the background as `label`.
    pub(super) fn in_background(child: &str, label: &str) -> Event {
        in_session(
            PARENT,
            RecordBody::Delegated(Delegated {
                op: Seq(5),
                child: id(child),
                agent: "explorer".to_owned(),
                label: label.to_owned(),
            }),
        )
    }

    /// `child` asking to run `command` as op 7.
    pub(super) fn asking(child: &str, command: &str) -> [Event; 2] {
        [
            in_session(
                child,
                RecordBody::ToolCall(ToolCall {
                    op: Seq(7),
                    call_id: "s".to_owned(),
                    tool: "shell".to_owned(),
                    args_display: String::new(),
                }),
            ),
            in_session(
                child,
                RecordBody::ApprovalRequested(ApprovalRequested {
                    op: Seq(7),
                    display: format!("$ {command}"),
                    for_session: None,
                    always: Vec::new(),
                    outside_sandbox: false,
                    reason: String::new(),
                    call: 0,
                }),
            ),
        ]
    }

    #[test]
    fn two_agents_approvals_open_one_at_a_time_in_the_order_asked() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_background(SECOND, "explorer-2"));
        for event in asking(CHILD, "make build") {
            app.apply(&event);
        }
        for event in asking(SECOND, "make test") {
            app.apply(&event);
        }
        let menu = screen(&app);
        assert!(menu.contains("explorer-1 wants to run"), "{menu}");
        assert_eq!(
            app.key(key(KeyCode::Char('n'))),
            Some(Command::Answer {
                session: Some(id(CHILD)),
                op: Seq(7),
                answer: PromptAnswer::No,
            })
        );
        let menu = screen(&app);
        assert!(menu.contains("explorer-2 wants to run"), "{menu}");
        // The main turn ending leaves the agent's question open.
        app.apply(&turn_finished(TurnEnd::Completed));
        assert_eq!(
            app.question(),
            Some(crate::app::Question::Prompt(Some(id(SECOND)), Seq(7)))
        );
        // Its own turn ending closes it.
        app.apply(&in_session(
            SECOND,
            RecordBody::TurnFinished(TurnFinished {
                turn: 1,
                reason: TurnEnd::Cancelled,
                steps: 1,
                usage: Usage::default(),
                cost_usd: Spending::default(),
            }),
        ));
        assert_eq!(app.question(), None);
    }

    #[test]
    fn a_command_taller_than_the_terminal_is_complete_in_scrollback_above_its_menu() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        let command: Vec<String> = (1..=30).map(|n| format!("echo step {n}")).collect();
        for event in asking(CHILD, &command.join("\n")) {
            app.apply(&event);
        }
        let scrollback = finished(&mut app).join("\n");
        let mut from = 0;
        for line in &command {
            let at = scrollback[from..]
                .find(line.as_str())
                .unwrap_or_else(|| panic!("{line} missing: {scrollback}"));
            from += at + line.len();
        }
        let (backend, _) = drawn(&app, 80, 24);
        let menu = format!("{backend:?}");
        assert!(
            menu.contains("explorer-1 wants to run this command"),
            "{menu}"
        );
    }

    #[test]
    fn a_queued_approval_prints_nothing_until_the_one_before_it_is_answered() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_background(SECOND, "explorer-2"));
        for event in asking(CHILD, "git push origin --all") {
            app.apply(&event);
        }
        for event in asking(SECOND, "git push origin feature") {
            app.apply(&event);
        }
        let shown = finished(&mut app).join("\n");
        assert!(shown.contains("$ git push origin --all"), "{shown}");
        assert!(!shown.contains("git push origin feature"), "{shown}");
        assert!(screen(&app).contains("explorer-1 wants to run this command"));
        assert_eq!(
            app.key(key(KeyCode::Char('y'))),
            Some(Command::Answer {
                session: Some(id(CHILD)),
                op: Seq(7),
                answer: PromptAnswer::Yes,
            })
        );
        let shown = finished(&mut app).join("\n");
        assert!(shown.contains("$ git push origin feature"), "{shown}");
        assert!(screen(&app).contains("explorer-2 wants to run this command"));
    }

    #[test]
    fn dont_ask_again_answers_yes_to_the_same_call_waiting_from_another_agent() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_background(SECOND, "explorer-2"));
        let offering = |child: &str, call: u64, always: &[&str], outside_sandbox: bool| {
            let [tool, mut asked] = asking(child, "cargo test");
            if let EventKind::Record(record) = &mut asked.kind
                && let RecordBody::ApprovalRequested(requested) = &mut record.record.body
            {
                requested.call = call;
                requested.always = always.iter().map(|&rule| rule.to_owned()).collect();
                requested.outside_sandbox = outside_sandbox;
            }
            [tool, asked]
        };
        let rules = ["cargo test"];
        for event in [
            offering(CHILD, 1, &rules, false),
            offering(SECOND, 1, &rules, false),
            // Displayed alike, but another call.
            offering(SECOND, 2, &rules, false),
            offering(SECOND, 1, &["cargo"], false),
            offering(PARENT, 1, &rules, true),
        ]
        .into_iter()
        .flatten()
        {
            app.apply(&event);
        }
        assert!(matches!(
            app.key(key(KeyCode::Char('a'))),
            Some(Command::AnswerAlways { session: Some(session), .. }) if session == id(CHILD)
        ));
        assert_eq!(
            app.take_settled(),
            [Command::Answer {
                session: Some(id(SECOND)),
                op: Seq(7),
                answer: PromptAnswer::Yes,
            }]
        );
        assert_eq!(app.take_settled(), []);
        assert_eq!(app.waiting.len(), 2, "the other call and other rules wait");
        assert!(screen(&app).contains("explorer-2 wants to run this command"));
    }

    #[test]
    fn the_sessions_own_approval_behind_an_agents_prints_once_its_question_opens() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        for event in asking(CHILD, "git push origin --all") {
            app.apply(&event);
        }
        for event in asking(PARENT, "git push origin main") {
            app.apply(&event);
        }
        let shown = finished(&mut app).join("\n");
        assert!(!shown.contains("git push origin main"), "{shown}");
        app.key(key(KeyCode::Char('n')));
        let shown = finished(&mut app).join("\n");
        assert!(shown.contains("$ git push origin main"), "{shown}");
        assert!(screen(&app).contains("Run this command?"));
    }

    #[test]
    fn output_streamed_while_a_question_is_open_leaves_its_question_and_answers() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        for event in asking(CHILD, "git push origin --all") {
            app.apply(&event);
        }
        for n in 0..20 {
            app.apply(&delta(1, &format!("Line {n} of the reply.\n")));
        }
        let menu = screen(&app);
        assert!(
            menu.contains("explorer-1 wants to run this command"),
            "{menu}"
        );
    }

    #[test]
    fn a_background_agents_report_shows_a_line_naming_it_with_its_steps_and_cost() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        for event in agent_request() {
            app.apply(&event);
        }
        app.apply(&in_session(
            PARENT,
            RecordBody::AgentReport(AgentReport {
                child: id(CHILD),
                label: "explorer-1".to_owned(),
                ending: AgentEnding::Finished,
                text: "In src/net.rs.".to_owned(),
            }),
        ));
        // Shown after the running turn's rows, as every notice is.
        app.apply(&turn_finished(TurnEnd::Completed));
        let text = finished(&mut app).join("\n");
        assert!(
            text.contains("explorer-1 finished · 1 step · $0.01"),
            "{text}"
        );
    }

    #[test]
    fn an_ended_agents_mark_is_green_when_it_finished_red_when_it_failed_and_dim_when_stopped() {
        use ratatui::style::{Color, Modifier, Style};
        let line = |ending| {
            let mut app = app();
            app.apply(&in_background(CHILD, "explorer-1"));
            for event in agent_request() {
                app.apply(&event);
            }
            app.apply(&in_session(
                PARENT,
                RecordBody::AgentReport(AgentReport {
                    child: id(CHILD),
                    label: "explorer-1".to_owned(),
                    ending,
                    text: String::new(),
                }),
            ));
            app.take_finished(80).pop().unwrap()
        };
        let failed = line(AgentEnding::Failed);
        assert_eq!(failed.to_string(), "● explorer-1 failed · 1 step · $0.01");
        assert_eq!(failed.spans[0].style.fg, Some(Color::Red));
        assert_eq!(failed.spans[1].style.fg, Some(Color::Red));
        assert!(failed.spans[2].style.add_modifier.contains(Modifier::DIM));
        let stopped = line(AgentEnding::Stopped);
        assert_eq!(stopped.to_string(), "● explorer-1 stopped · 1 step · $0.01");
        assert!(stopped.spans[0].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(stopped.spans[1].style, Style::new());
        let finished = line(AgentEnding::Finished);
        assert_eq!(
            finished.to_string(),
            "● explorer-1 finished · 1 step · $0.01"
        );
        assert_eq!(finished.spans[0].style.fg, Some(Color::Green));
        assert_eq!(finished.spans[1].style, Style::new());
        let interrupted = line(AgentEnding::Interrupted);
        assert_eq!(
            interrupted.to_string(),
            "explorer-1 interrupted · 1 step · $0.01"
        );
    }

    /// `child`'s task, as its session records it.
    pub(super) fn tasked(child: &str, task: &str) -> Event {
        in_session(
            child,
            RecordBody::UserInput(UserInput {
                text: task.to_owned(),
                source: InputSource::Delegate,
                state: InputState::Immediate,
            }),
        )
    }

    #[test]
    fn an_agents_errors_show_naming_it_and_its_mode_stays_its_own() {
        let mut app = app();
        for event in delegating() {
            app.apply(&event);
        }
        app.apply(&in_session(
            CHILD,
            RecordBody::Error(openclank_core::record::EngineError {
                class: "rules".to_owned(),
                message: "The rule was not saved: read-only file system".to_owned(),
            }),
        ));
        app.apply(&in_session(
            CHILD,
            RecordBody::Mode(openclank_core::record::ModeSet {
                mode: openclank_core::record::PermissionMode::Allow,
            }),
        ));
        assert!(
            finished(&mut app)
                .join("\n")
                .contains("error: explorer: The rule was not saved: read-only file system")
        );
        let (backend, _) = drawn(&app, 80, 4);
        assert!(!format!("{backend:?}").contains("allow"));
    }

    #[test]
    fn an_agents_move_to_the_fallback_shows_as_a_note_naming_it() {
        let mut app = app();
        for event in delegating() {
            app.apply(&event);
        }
        app.apply(&in_session(
            CHILD,
            RecordBody::Error(openclank_core::record::EngineError {
                class: openclank_core::frontend::FALLBACK.to_owned(),
                message: "Switched to fake/fallback, your fallback model.".to_owned(),
            }),
        ));
        let shown = finished(&mut app).join("\n");
        assert!(
            shown.contains("explorer: Switched to fake/fallback, your fallback model."),
            "{shown}"
        );
        assert!(!shown.contains("error: explorer"), "{shown}");
    }

    /// `child`'s request of `model` as op `op`, started and then done for
    /// a cent.
    pub(super) fn requested(child: &str, model: &str, op: u64) -> [Event; 2] {
        [
            in_session(
                child,
                RecordBody::RequestStarted(RequestStarted {
                    op: Seq(op),
                    attempt: 1,
                    endpoint: "openrouter".to_owned(),
                    model: model.to_owned(),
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
                    cost_usd: Some("0.01".parse::<Money>().unwrap()),
                    stop_reason: None,
                }),
            ),
        ]
    }

    #[test]
    fn a_background_agents_mode_is_its_own_and_not_the_status_lines() {
        let mut app = app();
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_session(
            CHILD,
            RecordBody::Mode(openclank_core::record::ModeSet {
                mode: openclank_core::record::PermissionMode::Allow,
            }),
        ));
        let (backend, _) = drawn(&app, 80, 4);
        assert!(!format!("{backend:?}").contains("allow"));
    }

    #[test]
    fn agents_requesting_at_once_count_each_request_by_its_own_model() {
        let mut app = app();
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_background(SECOND, "reviewer-1"));
        let [first_started, first_done] = requested(CHILD, "vendor/cheap", 4);
        let [second_started, second_done] = requested(SECOND, "vendor/strict", 4);
        for event in [first_started, second_started, first_done, second_done] {
            app.apply(&event);
        }
        let cost = app.status.cost().join("\n");
        assert!(
            cost.contains("openrouter/vendor/cheap   $0.01  1 request"),
            "{cost}"
        );
        assert!(
            cost.contains("openrouter/vendor/strict  $0.01  1 request"),
            "{cost}"
        );
    }

    #[test]
    fn a_resumed_session_rebuilds_its_background_agents_for_tasks() {
        let mut app = app();
        let mut records = vec![
            in_background(CHILD, "explorer-1"),
            tasked(CHILD, "Find the retries."),
        ];
        records.extend(requested(CHILD, "vendor/cheap", 4));
        records.push(in_session(
            PARENT,
            RecordBody::AgentReport(AgentReport {
                child: id(CHILD),
                label: "explorer-1".to_owned(),
                ending: AgentEnding::Finished,
                text: "Done.".to_owned(),
            }),
        ));
        let records: Vec<Record> = records
            .into_iter()
            .map(|event| match event.kind {
                EventKind::Record(appended) => appended.record,
                _ => unreachable!(),
            })
            .collect();
        app.history(&records);
        let text = finished(&mut app).join("\n");
        assert!(
            text.contains("● explorer-1 finished: Find the retries. · 1 step · $0.01"),
            "{text}"
        );
        app.submitted("/tasks".to_owned());
        let menu = screen(&app);
        assert!(
            menu.contains("explorer-1  Find the retries.  finished · 1 step · $0.01"),
            "{menu}"
        );
    }

    pub(super) fn finished_report(child: &str, label: &str) -> Event {
        in_session(
            PARENT,
            RecordBody::AgentReport(AgentReport {
                child: id(child),
                label: label.to_owned(),
                ending: AgentEnding::Finished,
                text: "Done.".to_owned(),
            }),
        )
    }

    pub(super) fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    #[test]
    fn ctrl_c_in_a_thread_stops_its_agent_and_not_the_main_turn() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        app.submitted("/tasks".to_owned());
        app.key(key(KeyCode::Enter));
        assert_eq!(
            app.key(ctrl(KeyCode::Char('c'))),
            Some(Command::StopAgent(id(CHILD)))
        );
        app.key(key(KeyCode::Esc));
        assert_eq!(app.key(ctrl(KeyCode::Char('c'))), Some(Command::Cancel));
    }

    #[test]
    fn o_in_an_agents_approval_opens_its_thread_and_the_question_stays() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&tasked(CHILD, "Build it."));
        for event in asking(CHILD, "make build") {
            app.apply(&event);
        }
        assert!(screen(&app).contains("o opens explorer-1's thread"));
        assert_eq!(app.key(key(KeyCode::Char('o'))), None);
        let thread = format!("{:?}", drawn(&app, 80, 13).0);
        assert!(
            thread.contains("explorer-1 · ") && thread.contains(" · Build it."),
            "{thread}"
        );
        assert!(
            thread.contains("explorer-1 wants to run this command"),
            "{thread}"
        );
        assert_eq!(
            app.key(key(KeyCode::Char('y'))),
            Some(Command::Answer {
                session: Some(id(CHILD)),
                op: Seq(7),
                answer: PromptAnswer::Yes,
            })
        );
    }

    /// `child`'s call running `command` as op `op`.
    fn agent_runs(child: &str, op: u64, command: &str) -> [Event; 2] {
        [
            in_session(
                child,
                RecordBody::ToolCall(ToolCall {
                    op: Seq(op),
                    call_id: format!("c{op}"),
                    tool: "shell".to_owned(),
                    args_display: String::new(),
                }),
            ),
            in_session(
                child,
                RecordBody::ToolIntent(ToolIntent {
                    op: Seq(op),
                    tool: "shell".to_owned(),
                    args: args(&json!({ "command": command })),
                    sandbox: None,
                }),
            ),
        ]
    }

    #[test]
    fn a_finished_line_leaves_out_the_last_call_the_thread_keeps() {
        let mut app = app();
        app.apply(&in_background(CHILD, "explorer-1"));
        for event in agent_request()
            .into_iter()
            .chain(agent_runs(CHILD, 6, "cargo test"))
        {
            app.apply(&event);
        }
        app.apply(&finished_report(CHILD, "explorer-1"));
        let text = finished(&mut app).join("\n");
        assert!(
            text.contains("explorer-1 finished · 1 step · $0.01") && !text.contains("cargo test"),
            "{text}"
        );
        app.open_thread(id(CHILD));
        let (head, _) = app.thread_parts().unwrap();
        assert!(
            head.starts_with("Esc returns · explorer-1 · finished · cargo test · 1 step"),
            "an ended agent offers no stop: {head}"
        );
    }

    #[test]
    fn an_agent_on_this_computer_shows_its_tokens_where_others_show_a_cost() {
        let mut app = app().with_model_prices(|model| {
            if model.model.as_str() == "vendor/model" {
                crate::status::Price::Local
            } else {
                crate::status::Price::Known
            }
        });
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_background(SECOND, "reviewer-1"));
        for event in agent_request()
            .into_iter()
            .chain(requested(SECOND, "vendor/strict", 4))
        {
            app.apply(&event);
        }
        let row = app
            .agent_task(id(CHILD), std::time::Instant::now())
            .unwrap();
        assert_eq!(row.counts.cost.as_deref(), Some("100 tokens"));
        let cost = app.status.cost().join("\n");
        assert!(
            cost.contains("openrouter/vendor/model   100 tokens  1 request")
                && cost.contains("openrouter/vendor/strict  $0.01       1 request"),
            "{cost}"
        );
        app.apply(&finished_report(CHILD, "explorer-1"));
        let text = finished(&mut app).join("\n");
        assert!(
            text.contains("explorer-1 finished · 1 step · 100 tokens"),
            "{text}"
        );
    }

    #[test]
    fn a_turn_a_report_started_ends_quietly_while_another_agent_works() {
        let mut app = app();
        app.apply(&in_background(CHILD, "explorer-1"));
        app.apply(&in_background(SECOND, "reviewer-1"));
        let report_turn = |app: &mut App, child, label| {
            app.apply(&finished_report(child, label));
            app.apply(&turn_started());
            app.apply(&turn_finished(TurnEnd::Completed));
            finished(app)
        };
        let first = report_turn(&mut app, CHILD, "explorer-1");
        assert!(
            !first.iter().any(|line| line.starts_with("● done")),
            "{first:?}"
        );
        let last = report_turn(&mut app, SECOND, "reviewer-1");
        assert!(
            last.iter().any(|line| line.starts_with("● done")),
            "{last:?}"
        );
    }

    #[test]
    fn an_agents_request_shows_its_name_in_the_session_and_stays_in_its_thread() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        for event in asking(CHILD, "make build") {
            app.apply(&event);
        }
        let shown = finished(&mut app).join("\n");
        assert!(shown.contains("● explorer-1: $ make build"), "{shown}");
        app.open_thread(id(CHILD));
        let (_, units) = app.thread_parts().unwrap();
        let thread: Vec<String> = units.concat().iter().map(crate::row::Row::text).collect();
        assert!(
            thread.iter().any(|line| line == "$ make build"),
            "{thread:?}"
        );
    }

    #[test]
    fn the_sessions_and_an_agents_dont_ask_again_each_say_what_they_saved() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        // Both calls have the same operation number, each in its session.
        for (session, rule) in [(PARENT, "make test"), (CHILD, "make build")] {
            let [call, mut asks] = asking(session, rule);
            if let EventKind::Record(appended) = &mut asks.kind
                && let RecordBody::ApprovalRequested(requested) = &mut appended.record.body
            {
                requested.always = vec![rule.to_owned()];
            }
            app.apply(&call);
            app.apply(&asks);
            app.key(key(KeyCode::Char('a')));
        }
        for session in [CHILD, PARENT] {
            let starts = RecordBody::ToolIntent(ToolIntent {
                op: Seq(7),
                tool: "shell".to_owned(),
                args: JsonObject::new(),
                sandbox: None,
            });
            app.apply(&in_session(session, starts));
        }
        app.apply(&turn_finished(TurnEnd::Completed));
        let mut shown = finished(&mut app);
        shown.retain(|line| line.starts_with("Added"));
        assert_eq!(
            shown,
            [
                "Added allow rule: make build",
                "Added allow rule: make test"
            ]
        );
    }

    #[test]
    fn an_agents_request_answered_no_ends_refused_in_its_thread() {
        let mut app = app();
        app.apply(&turn_started());
        app.apply(&in_background(CHILD, "explorer-1"));
        for event in asking(CHILD, "make build") {
            app.apply(&event);
        }
        assert_eq!(
            app.key(key(KeyCode::Char('n'))),
            Some(Command::Answer {
                session: Some(id(CHILD)),
                op: Seq(7),
                answer: PromptAnswer::No,
            })
        );
        app.apply(&in_session(
            CHILD,
            RecordBody::ApprovalAnswered(openclank_core::record::ApprovalAnswered {
                op: Seq(7),
                answer: openclank_core::record::Answer::No,
                always: Vec::new(),
            }),
        ));
        app.apply(&in_session(
            CHILD,
            RecordBody::ToolOutcome(ToolOutcome {
                op: Seq(7),
                status: ToolStatus::Denied,
                reason: None,
                error: None,
                exit: None,
                duration_ms: 0,
                result: "The user declined.".to_owned(),
                edit: None,
            }),
        ));
        assert!(!screen(&app).contains("wants to run"), "{}", screen(&app));
        let session = finished(&mut app).join("\n");
        assert!(
            session.contains("● explorer-1: $ make build") && !session.contains("declined"),
            "{session}"
        );
        app.open_thread(id(CHILD));
        let (_, units) = app.thread_parts().unwrap();
        let thread: Vec<String> = units.concat().iter().map(crate::row::Row::text).collect();
        assert!(
            thread.ends_with(&[
                "$ make build".to_owned(),
                "The user declined.".to_owned(),
                "● $ make build refused".to_owned(),
            ]),
            "{thread:?}"
        );
    }

    #[test]
    fn a_resumed_session_counts_its_agents_spending() {
        let mut app = app();
        let records: Vec<Record> = delegating()
            .into_iter()
            .chain(agent_request())
            .chain([outcome()])
            .map(|event| match event.kind {
                EventKind::Record(appended) => appended.record,
                _ => unreachable!(),
            })
            .collect();
        app.history(&records);
        let cost = app.status.cost().join("\n");
        assert!(
            cost.contains("$0.01") && cost.contains("100 input"),
            "{cost}"
        );
        assert_eq!(
            finished(&mut app),
            ["● delegate explorer: Find the retries."]
        );
    }

    /// The session `session` starting `command` in the background as op
    /// `op`, as `status` answers it.
    pub(super) fn background_command(
        session: &str,
        op: u64,
        command: &str,
        status: ToolStatus,
    ) -> Vec<Event> {
        vec![
            in_session(
                session,
                RecordBody::ToolIntent(ToolIntent {
                    op: Seq(op),
                    tool: "shell".to_owned(),
                    args: args(&json!({ "command": command, "background": true })),
                    sandbox: None,
                }),
            ),
            in_session(
                session,
                RecordBody::ToolOutcome(ToolOutcome {
                    op: Seq(op),
                    status,
                    reason: None,
                    error: None,
                    exit: None,
                    duration_ms: 0,
                    result: format!("Started command-{op} in the background."),
                    edit: None,
                }),
            ),
        ]
    }

    /// The background command of `session` started as op `op`, ended as
    /// `ending` and `exit` say, after 65 seconds unless interrupted.
    pub(super) fn command_ended(
        session: &str,
        op: u64,
        ending: CommandEnding,
        exit: Option<Exit>,
    ) -> Event {
        in_session(
            session,
            RecordBody::BackgroundCommandEnded(BackgroundCommandEnded {
                op: Seq(op),
                ending,
                exit,
                duration_ms: (ending != CommandEnding::Interrupted).then_some(65_000),
                text: String::new(),
            }),
        )
    }
}

#[test]
fn auto_with_the_sandbox_off_says_so_each_time_it_starts() {
    use openclank_core::record::{ModeSet, PermissionMode};
    use openclank_core::tools::command::AutoRuns;

    use crate::testing::event;

    let auto = || {
        record(RecordBody::Mode(ModeSet {
            mode: PermissionMode::Auto,
        }))
    };
    let mut on = app();
    on.apply(&auto());
    assert!(
        !finished(&mut on)
            .iter()
            .any(|line| line.contains("sandbox"))
    );
    let mut off = app();
    let runs = |runs| event(openclank_core::frontend::EventKind::AutoRuns(runs));
    for _ in 0..2 {
        off.apply(&runs(AutoRuns::Unsandboxed));
        off.apply(&auto());
        let shown = finished(&mut off);
        assert_eq!(
            shown.last().map(String::as_str),
            Some("The sandbox is off: commands run as you, without asking.")
        );
        off.apply(&runs(AutoRuns::Sandboxed));
        off.apply(&record(RecordBody::Mode(ModeSet {
            mode: PermissionMode::Ask,
        })));
    }
    assert!(screen(&off).contains("ask"));
}

#[test]
fn a_question_mark_on_an_empty_input_shows_help_and_otherwise_is_typed() {
    let mut empty = app();
    assert_eq!(empty.key(key(KeyCode::Char('?'))), None);
    let help = finished(&mut empty);
    assert!(help.iter().any(|line| line == "commands:"), "{help:?}");
    let mut typing = app();
    assert_eq!(typing.key(key(KeyCode::Char('a'))), None);
    assert_eq!(typing.key(key(KeyCode::Char('?'))), None);
    assert_eq!(finished(&mut typing), Vec::<String>::new());
    assert!(screen(&typing).contains("❯ a?"), "{}", screen(&typing));
}

#[test]
fn the_time_a_turn_has_run_counts_only_while_it_runs() {
    let mut app = App::new(Arc::default());
    let now = std::time::Instant::now();
    let seconds = |app: &App, at| app.running_time(at).map(|time| time.as_secs());
    assert_eq!(seconds(&app, now), None);
    app.apply(&turn_started());
    let later = std::time::Instant::now() + std::time::Duration::from_secs(3);
    assert_eq!(seconds(&app, later), Some(3));
    app.apply(&turn_finished(TurnEnd::Completed));
    assert_eq!(seconds(&app, later), None);
}

mod doctor;
mod fork;
mod held;
mod minimal;
mod modes;
mod remote;
mod resume;
mod resumed_calls;
mod review;
mod tasks;
mod typing;

#[test]
fn a_mode_or_a_session_number_that_isnt_one_is_named_in_the_answer() {
    let mut app = app();

    assert_eq!(submit(&mut app, "/permissions bogus"), None);
    assert_eq!(submit(&mut app, "/resume 99"), None);

    let said = finished(&mut app).join("\n");
    assert!(
        said.contains("`/permissions bogus` isn't one of its forms."),
        "{said}"
    );
    assert!(said.contains("there's no session 99"), "{said}");
}

#[test]
fn exit_and_quit_quit_and_an_unknown_command_says_so_instead_of_going_to_the_model() {
    let mut app = app();
    app.menu = crate::menu::Menu::new(vec![("release-notes".to_owned(), "draft them".to_owned())]);
    let sent = |command: Option<Command>| match command {
        Some(Command::Submit(submission)) => Some(submission.text),
        _ => None,
    };

    assert_eq!(submit(&mut app, "/exit"), Some(Command::Quit));
    assert_eq!(submit(&mut app, "/quit"), Some(Command::Quit));
    assert_eq!(submit(&mut app, "/bogus now"), None);
    let said = finished(&mut app).join("\n");
    assert!(
        said.contains("/bogus isn't a command; /help lists them."),
        "{said}"
    );
    // A path, a skill and a line led by a space still go to the model.
    for text in [
        "/var/log/app.log is empty",
        "/review",
        "/release-notes",
        " /bogus",
    ] {
        assert!(sent(submit(&mut app, text)).is_some(), "{text}");
    }
}

#[test]
fn find_in_scrollback_points_to_the_terminals_own_search() {
    let mut app = app();
    assert_eq!(submit(&mut app, "/find retry"), None);
    assert_eq!(
        finished(&mut app).last().unwrap(),
        "In scrollback, find with your terminal's own search."
    );
}
