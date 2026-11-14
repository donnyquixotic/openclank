//! A live durable request owns transient menus until a final local answer closes them.

use super::rendering::{command_args, request_rule};
use super::*;
use oclank_core::frontend::{ShellAnswer, ShellMenu, ShellPromptId};

fn menu(app: &mut App, op: u64, generation: u64, menu: ShellMenu) {
    app.apply(&event(EventKind::ShellPrompt {
        id: ShellPromptId {
            op: Seq(op),
            generation,
        },
        menu,
    }));
}
fn rule() -> ShellMenu {
    ShellMenu::Rule {
        display: "safe rule".into(),
    }
}
fn command() -> ShellMenu {
    ShellMenu::Command {
        display: "safe command".into(),
        always: false,
    }
}

#[test]
fn no_late_shell_menu_can_recreate_a_locally_answered_prompt() {
    for answer in [ShellAnswer::Yes, ShellAnswer::No, ShellAnswer::Accept] {
        let mut app = command_args(&["native"]);
        app.take_finished(80);
        if answer == ShellAnswer::Accept {
            request_rule(&mut app);
            menu(&mut app, 5, 1, rule());
            app.take_finished(80);
        }
        let code = if answer == ShellAnswer::No { 'n' } else { 'y' };
        assert!(
            matches!(app.key(key(KeyCode::Char(code))), Some(Command::AnswerShell {answer: actual, ..}) if actual == answer)
        );
        for (generation, update) in [
            (0, ShellMenu::Initial { always: false }),
            (1, rule()),
            (2, command()),
        ] {
            menu(&mut app, 5, generation, update);
            assert!(app.prompt.is_none());
            assert!(app.answer_context().is_none());
        }
    }
}

#[test]
fn pending_preview_and_return_require_the_matching_operation_generation_and_stage() {
    let mut app = command_args(&["native"]);
    app.take_finished(80);
    request_rule(&mut app);
    assert!(app.answer_context().is_none());
    assert!(app.shell_prompt_id().is_none());
    for (op, generation, update) in [
        (6, 1, rule()),
        (5, 0, rule()),
        (5, 2, rule()),
        (5, 0, ShellMenu::Initial { always: true }),
    ] {
        menu(&mut app, op, generation, update);
        assert!(app.prompt.as_ref().unwrap().awaiting_stage());
        assert_eq!(app.key(key(KeyCode::Enter)), None);
    }
    menu(&mut app, 5, 1, rule());
    app.take_finished(80);
    assert!(matches!(
        app.key(key(KeyCode::Char('b'))),
        Some(Command::AnswerShell {
            answer: ShellAnswer::Back,
            ..
        })
    ));
    menu(&mut app, 5, 2, rule());
    assert!(app.prompt.as_ref().unwrap().awaiting_stage());
    menu(&mut app, 5, 2, command());
    app.take_finished(80);
    assert!(matches!(
        app.key(key(KeyCode::Char('y'))),
        Some(Command::AnswerShell {
            id: ShellPromptId {
                op: Seq(5),
                generation: 2
            },
            answer: ShellAnswer::Yes
        })
    ));
}

#[test]
fn withdrawn_preview_returns_to_a_fresh_command_and_pending_stages_remain_cancellable() {
    let mut app = command_args(&["native"]);
    app.take_finished(80);
    request_rule(&mut app);
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    assert_eq!(app.key(ctrl('d')), Some(Command::Quit));
    menu(&mut app, 5, 1, command());
    assert_eq!(app.key(key(KeyCode::Char('y'))), None);
    app.take_finished(80);
    assert!(matches!(
        app.key(key(KeyCode::Char('y'))),
        Some(Command::AnswerShell {
            answer: ShellAnswer::Yes,
            ..
        })
    ));
}
