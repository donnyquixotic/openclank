//! Command answers depend on the actual complete display sent to scrollback.

use super::*;

fn command_prompt() -> App {
    let argument = format!("{}sk-{}", "x".repeat(39), "a".repeat(20));
    command_args(&["native", &argument])
}

fn command_args(argv: &[&str]) -> App {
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
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::No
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
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::Yes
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
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::No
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
        Some(Command::Answer {
            op: Seq(5),
            answer: PromptAnswer::No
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
            Some(Command::Answer {
                op: Seq(5),
                answer: PromptAnswer::No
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
        Some(Command::Answer {
            op: Seq(5),
            answer: PromptAnswer::No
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
    let denied = Some(Command::Answer {
        op: Seq(5),
        answer: PromptAnswer::No,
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
                Some(Command::Answer {
                    op: Seq(5),
                    answer: PromptAnswer::Yes
                })
            );
        }
    }
}
