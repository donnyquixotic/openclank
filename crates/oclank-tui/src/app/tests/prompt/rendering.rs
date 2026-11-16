//! Command answers depend on the actual complete display sent to scrollback.

use super::*;

fn command_prompt() -> App {
    let argument = format!("{}sk-{}", "x".repeat(39), "a".repeat(20));
    command_args(&["native", &argument])
}

pub(super) fn command_args(argv: &[&str]) -> App {
    let mut app = app();
    app.apply(&turn_started());
    app.apply(&record(call("shell")));
    let words = argv
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join(" ");
    let display = format!(
        "shell: {words}\nruns: \"/native\"\nin: \"/work\"\nNot sandboxed: runs with your access to files and the network."
    );
    assert!(!oclank_core::redact::presentation_withheld(
        &Redactor::new(),
        &display
    ));
    app.apply(&record(RecordBody::ApprovalRequested(ApprovalRequested {
        op: Seq(5),
        intent_hash: ContentHash::of(b"intent"),
        display,
        for_session: Some(oclank_core::record::ForSession::Edits),
    })));
    app
}

#[test]
fn withheld_command_render_blocks_both_yes_and_enter() {
    let answers = [KeyCode::Char('y'), KeyCode::Enter].map(|code| {
        let mut app = command_prompt();
        let lines = app
            .take_finished(40)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        assert_eq!(lines, ["[!]"]);
        app.key(key(code))
    });
    assert_eq!(
        answers,
        [
            None,
            Some(Command::AnswerShell {
                id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
                answer: oclank_core::frontend::ShellAnswer::No
            })
        ]
    );
}

#[test]
fn a_complete_render_allows_both_yes_and_enter() {
    for code in [KeyCode::Char('y'), KeyCode::Enter] {
        let mut app = command_prompt();
        let lines = app
            .take_finished(80)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        assert!(lines.iter().any(|line| line.contains("Not sandboxed")));
        assert!(!lines.iter().any(|line| line == "[!]"));
        assert_eq!(
            app.key(key(code)),
            Some(Command::AnswerShell {
                id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
                answer: oclank_core::frontend::ShellAnswer::Yes
            })
        );
    }
}

#[test]
fn a_viewport_draw_before_the_display_cannot_enable_command_approval() {
    let answers = [KeyCode::Char('y'), KeyCode::Enter].map(|code| {
        let mut app = command_prompt();
        assert!(app.height(80) > 0);
        let _ = drawn(&app, 80, 12);
        app.key(key(code))
    });
    assert_eq!(
        answers,
        [
            None,
            Some(Command::AnswerShell {
                id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
                answer: oclank_core::frontend::ShellAnswer::No
            })
        ]
    );
}

#[test]
fn unrelated_and_empty_render_passes_do_not_enable_a_withheld_operation() {
    let mut app = command_prompt();
    let RecordBody::ToolCall(mut other) = call("shell") else {
        panic!("tool call fixture")
    };
    other.op = Seq(9);
    app.apply(&record(RecordBody::ToolCall(other)));
    app.apply(&event(EventKind::Change {
        op: Seq(9),
        display: "another operation's display".into(),
    }));
    let lines = app
        .take_finished(40)
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert!(lines.iter().any(|line| line == "[!]"));
    assert!(lines.iter().any(|line| line.contains("another operation")));
    assert_eq!(app.take_finished(80).len(), 0);
    app.apply(&delta(8, "unrelated output\n\nnext"));
    assert_ne!(app.take_finished(80).len(), 0);
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AnswerShell {
            id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
            answer: oclank_core::frontend::ShellAnswer::No
        })
    );
}

#[test]
fn a_withheld_prompt_keeps_no_escape_and_quit_available() {
    for code in [KeyCode::Char('n'), KeyCode::Esc] {
        let mut app = command_prompt();
        let _ = app.take_finished(40);
        assert_eq!(
            app.key(key(code)),
            Some(Command::AnswerShell {
                id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
                answer: oclank_core::frontend::ShellAnswer::No
            })
        );
    }
    let mut app = command_prompt();
    let _ = app.take_finished(40);
    assert_eq!(app.key(ctrl('d')), Some(Command::Quit));
}

#[test]
fn a_zero_width_display_does_not_enable_approval_on_a_later_empty_pass() {
    let mut app = command_prompt();
    assert_eq!(app.take_finished(0).len(), 0);
    assert_eq!(app.take_finished(80).len(), 0);
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AnswerShell {
            id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
            answer: oclank_core::frontend::ShellAnswer::No
        })
    );
}

#[test]
fn substitutions_cannot_enable_yes_or_enter_for_different_literal_words() {
    let mut answers = Vec::new();
    let mut displays = Vec::new();
    for (word, width) in [("a\u{202e}b", 80), ("界", 1)] {
        for code in [KeyCode::Char('y'), KeyCode::Enter] {
            let mut app = command_args(&["touch", word]);
            displays.push(
                app.take_finished(width)
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            );
            answers.push(app.key(key(code)));
        }
    }
    let denied = Some(Command::AnswerShell {
        id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
        answer: oclank_core::frontend::ShellAnswer::No,
    });
    assert_eq!(answers, [None, denied.clone(), None, denied]);
    assert_eq!(displays, [vec!["[!]"], vec!["[!]"], vec!["!"], vec!["!"]]);
}

#[test]
fn complete_literal_spaces_wide_characters_and_replacement_glyphs_can_be_approved() {
    for (word, width) in [("a  b ", 40), ("界", 80), ("�", 80)] {
        for code in [KeyCode::Char('y'), KeyCode::Enter] {
            let mut app = command_args(&["touch", word]);
            let lines = app.take_finished(width);
            assert!(!lines.iter().any(|line| line.to_string() == "[!]"));
            assert_eq!(
                app.key(key(code)),
                Some(Command::AnswerShell {
                    id: oclank_core::frontend::ShellPromptId::initial(Seq(5)),
                    answer: oclank_core::frontend::ShellAnswer::Yes
                })
            );
        }
    }
}

#[test]
fn initial_always_options_preserve_only_the_actual_initial_render_result() {
    use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
    let id = ShellPromptId::initial(Seq(5));
    let mut app = command_args(&["native"]);
    app.take_finished(80);
    app.apply(&event(EventKind::ShellPrompt {
        id,
        menu: ShellMenu::Initial { always: true },
    }));
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::AnswerShell {
            id,
            answer: ShellAnswer::Always
        })
    );
    let mut unopened = command_args(&["native"]);
    unopened.apply(&event(EventKind::ShellPrompt {
        id,
        menu: ShellMenu::Initial { always: true },
    }));
    assert_eq!(unopened.key(key(KeyCode::Char('a'))), None);
    assert_eq!(unopened.key(key(KeyCode::Char('y'))), None);
}

#[test]
fn rule_preview_acceptance_uses_its_own_actual_lossless_render_for_both_yes_keys() {
    use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
    let collision = format!("\"{}sk-{}\"", "x".repeat(39), "a".repeat(20));
    for (display, width, complete) in [
        (collision.as_str(), 40, false),
        ("a\u{202e}b", 80, false),
        ("界", 1, false),
        ("safe rule preview", 80, true),
    ] {
        for code in [KeyCode::Char('y'), KeyCode::Enter] {
            let mut app = command_args(&["native"]);
            app.take_finished(80);
            request_rule(&mut app);
            let id = ShellPromptId {
                op: Seq(5),
                generation: 1,
            };
            app.apply(&event(EventKind::ShellPrompt {
                id,
                menu: ShellMenu::Rule {
                    display: display.into(),
                },
            }));
            assert_eq!(
                app.key(key(KeyCode::Char('y'))),
                None,
                "prior stage fit cannot enable preview"
            );
            app.take_finished(width);
            let answer = app.key(key(code));
            if complete {
                assert_eq!(
                    answer,
                    Some(Command::AnswerShell {
                        id,
                        answer: ShellAnswer::Accept
                    })
                );
            } else {
                assert!(!matches!(
                    answer,
                    Some(Command::AnswerShell {
                        answer: ShellAnswer::Accept,
                        ..
                    })
                ));
            }
        }
    }
}

#[test]
fn empty_or_unrelated_output_and_viewport_resizes_never_enable_a_fresh_preview() {
    use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
    let mut app = command_args(&["native"]);
    app.take_finished(80);
    request_rule(&mut app);
    let id = ShellPromptId {
        op: Seq(5),
        generation: 1,
    };
    app.apply(&event(EventKind::ShellPrompt {
        id,
        menu: ShellMenu::Rule {
            display: "界".into(),
        },
    }));
    app.draw(&mut Terminal::new(TestBackend::new(80, 20)).unwrap().get_frame());
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    app.take_finished(1);
    assert_eq!(app.take_finished(80), [] as [ratatui::text::Line<'_>; 0]);
    app.apply(&event(EventKind::Change {
        op: Seq(999),
        display: "unrelated".into(),
    }));
    app.take_finished(80);
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    assert_eq!(
        app.key(key(KeyCode::Char('b'))),
        Some(Command::AnswerShell {
            id,
            answer: ShellAnswer::Back
        })
    );
    let returned = ShellPromptId {
        op: Seq(5),
        generation: 2,
    };
    app.apply(&event(EventKind::ShellPrompt {
        id: returned,
        menu: ShellMenu::Command {
            display: "shell: native".into(),
            always: true,
        },
    }));
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    app.take_finished(80);
    assert_eq!(
        app.key(key(KeyCode::Char('y'))),
        Some(Command::AnswerShell {
            id: returned,
            answer: ShellAnswer::Yes
        })
    );
}

#[test]
fn preview_enter_defaults_to_back_until_that_generation_has_actually_rendered() {
    use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
    let mut app = command_args(&["native"]);
    app.take_finished(80);
    request_rule(&mut app);
    let id = ShellPromptId {
        op: Seq(5),
        generation: 1,
    };
    app.apply(&event(EventKind::ShellPrompt {
        id,
        menu: ShellMenu::Rule {
            display: "safe rule".into(),
        },
    }));
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AnswerShell {
            id,
            answer: ShellAnswer::Back
        })
    );
}

#[test]
fn a_declined_always_closure_explains_that_only_this_call_is_approved() {
    use oclank_core::record::{GrantDecline, PermissionMode, SandboxKind, SandboxState};
    for declined in [
        GrantDecline::Invalid,
        GrantDecline::Credential,
        GrantDecline::NoRoom,
    ] {
        let mut app = app();
        let mut policy = oclank_core::permissions::builtin_policy(
            PermissionMode::Ask,
            SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        );
        policy.source = ConfigSource::AlwaysAnswer;
        policy.declined = Some(declined);
        app.apply(&record(RecordBody::Policy(policy)));
        let shown = app
            .take_finished(200)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            shown.contains("Rule not saved") && shown.contains("this command only"),
            "{declined:?}: {shown:?}"
        );
    }
}

#[test]
fn delayed_initial_options_preserve_a_selected_no() {
    use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
    let mut app = command_args(&["native"]);
    app.take_finished(80);
    assert_eq!(app.key(key(KeyCode::Down)), None);
    let id = ShellPromptId::initial(Seq(5));
    app.apply(&event(EventKind::ShellPrompt {
        id,
        menu: ShellMenu::Initial { always: true },
    }));
    assert_eq!(
        app.key(key(KeyCode::Enter)),
        Some(Command::AnswerShell {
            id,
            answer: ShellAnswer::No
        })
    );
}

#[test]
fn activation_blocks_control_enter_with_or_without_a_command_menu() {
    for menu in [true, false] {
        let mut app = command_args(&["native", "safe"]);
        if !menu {
            app.prompt = None;
        }
        app.paste("draft");
        app.block_answers(true);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL);
        assert_eq!(app.key(enter), None);
        app.block_answers(false);
        assert!(matches!(app.key(enter), Some(Command::Submit(input)) if input.text == "draft"));
    }
}

#[test]
fn activation_retains_control_c_and_d() {
    let mut app = command_args(&["native", "safe"]);
    app.block_answers(true);
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    assert_eq!(app.key(ctrl('d')), Some(Command::Quit));
}

pub(super) fn request_rule(app: &mut App) {
    use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};
    let id = ShellPromptId::initial(Seq(5));
    app.apply(&event(EventKind::ShellPrompt {
        id,
        menu: ShellMenu::Initial { always: true },
    }));
    assert_eq!(
        app.key(key(KeyCode::Char('a'))),
        Some(Command::AnswerShell {
            id,
            answer: ShellAnswer::Always
        })
    );
}
