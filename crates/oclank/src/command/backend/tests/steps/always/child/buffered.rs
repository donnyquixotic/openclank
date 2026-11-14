//! Finite gates pin publication, actual terminal consumption and fresh input without replacing either event source.
use super::*;
use oclank_core::frontend::{Event, PermissionEvent, ShellAnswer, ShellMenu};

/// Pins the record or display prefix before its event reaches the terminal.
pub(super) fn before_event(root: &Path, case: &str, event: &Event) -> Option<&'static str> {
    pause_record(root, case, event);
    if case == "buffered-source-close"
        && root.join("source-answer-sent").exists()
        && !root.join("source-response-held").exists()
    {
        fs::write(root.join("source-response-held"), b"held").unwrap();
        wait_path(&root.join("source-response-go"));
    }
    let gate = match &event.kind {
        EventKind::ShellPrompt {
            menu: ShellMenu::Rule { .. },
            ..
        } if case.starts_with("buffered") => Some("preview"),
        EventKind::ShellPrompt {
            menu: ShellMenu::Command { .. },
            ..
        } if case == "buffered-back" => Some("return"),
        EventKind::Permissions(PermissionEvent::Question { .. })
            if case.starts_with("buffered-source") =>
        {
            Some("permissions")
        }
        EventKind::Record(appended)
            if case.starts_with("buffered-close")
                && matches!(&appended.record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==if case=="buffered-close" {Answer::Yes} else {Answer::No}) =>
        {
            Some("closed-menu")
        }
        _ => None,
    };
    if let Some(gate) = gate {
        fs::write(root.join(format!("{gate}-pending")), b"ready").unwrap();
        wait_path(&root.join(format!("{gate}-go")));
    }
    if case.starts_with("buffered")
        && matches!(
            event.kind,
            EventKind::Permissions(PermissionEvent::CommandHandled)
        )
    {
        fs::write(root.join("input-checked"), b"checked").unwrap();
    }
    gate
}
/// Keeps native spawn paused while buffered-input assertions inspect the actual records.
fn pause_record(root: &Path, case: &str, event: &Event) {
    if (case == "buffered-close"
        && matches!(&event.kind, EventKind::Record(appended) if matches!(appended.record.body,RecordBody::ToolIntent(_))))
        || (case == "buffered-close-no"
            && root.join("closed-menu-sent").exists()
            && matches!(&event.kind, EventKind::Record(appended) if matches!(appended.record.body,RecordBody::ToolCall(_))))
    {
        fs::write(root.join("running-paused"), b"paused").unwrap();
        wait_path(&root.join("finish-run"));
    }
    if case == "buffered-source"
        && matches!(&event.kind, EventKind::Record(appended) if matches!(&appended.record.body,RecordBody::Policy(policy) if policy.from_answer.is_some()))
    {
        wait_path(&root.join("fresh-permission"));
    }
}

/// Acknowledges delivery to the stopped terminal callback.
pub(super) fn after_event(root: &Path, gate: Option<&str>) {
    if let Some(gate) = gate {
        fs::write(root.join(format!("{gate}-sent")), b"sent").unwrap();
    }
}
/// Records draft dispatch and identifies a transition to await after sending.
pub(super) fn command(root: &Path, case: &str, command: &Command) -> Option<&'static str> {
    if (case.starts_with("buffered-close") || case == "buffered-source-close")
        && matches!(command,Command::Submit(input) if input.text=="must not submit")
    {
        fs::write(root.join("draft-submitted"), b"submitted").unwrap();
    }
    if case == "buffered-source-close" && matches!(command, Command::AnswerPermissions { .. }) {
        fs::write(root.join("source-answer-sent"), b"sent").unwrap();
    }
    match command {
        Command::AnswerShell {
            answer: ShellAnswer::Always,
            ..
        } if case.starts_with("buffered") => Some("preview"),
        Command::AnswerShell {
            answer: ShellAnswer::Back,
            ..
        } if case == "buffered-back" => Some("return"),
        Command::AnswerShell {
            answer: ShellAnswer::Accept,
            ..
        } if case.starts_with("buffered-source") => Some("permissions"),
        Command::AnswerShell { answer, .. }
            if matches!(
                (case, answer),
                ("buffered-close", ShellAnswer::Yes) | ("buffered-close-no", ShellAnswer::No)
            ) =>
        {
            Some("closed-menu")
        }
        _ => None,
    }
}
/// Waits until the matching transition has entered the terminal event receiver.
pub(super) fn sent(root: &Path, gate: Option<&str>) {
    if let Some(gate) = gate {
        wait_path(&root.join(format!("{gate}-pending")));
        fs::write(root.join(format!("{gate}-go")), b"go").unwrap();
        wait_path(&root.join(format!("{gate}-sent")));
    }
}
/// Observes real input and rendering checkpoints for this finite fixture.
pub(super) fn observe(root: &Path, case: &str, sender: tokio::sync::mpsc::Sender<Command>) {
    if !case.starts_with("buffered") {
        return;
    }
    let root = root.to_owned();
    let case = case.to_owned();
    let mut painting = false;
    let mut source_shown = false;
    let mut pending = false;
    let mut checked = false;
    oclank_tui::test_support::observe(move |point| match point {
        oclank_tui::test_support::Point::BeforePaint(None)
            if case == "buffered-source-close" && root.join("permissions-sent").exists() =>
        {
            source_shown = true;
        }
        oclank_tui::test_support::Point::Tick
            if source_shown && !root.join("source-answer-sent").exists() =>
        {
            fs::write(root.join("source-question-active"), b"active").unwrap();
        }
        oclank_tui::test_support::Point::BeforePaint(Some(id))
            if case == "buffered-draw" && id.generation == 1 && !painting =>
        {
            painting = true;
            fs::write(root.join("painting-preview"), b"painting").unwrap();
            wait_path(&root.join("paint-go"));
        }
        oclank_tui::test_support::Point::Enter(id)
            if match case.as_str() {
                "buffered-close"
                | "buffered-close-no"
                | "buffered-source"
                | "buffered-source-close" => id.is_none(),
                "buffered-back" => id.is_some_and(|id| id.generation == 2),
                _ => id.is_some_and(|id| id.generation == 1),
            } =>
        {
            pending = true;
        }
        oclank_tui::test_support::Point::Tick if pending && !checked => {
            checked = true;
            if case.starts_with("buffered-close") || case == "buffered-source-close" {
                fs::write(root.join("input-consumed"), b"consumed").unwrap();
            } else {
                sender.try_send(Command::ReloadPermissions).unwrap();
            }
        }
        _ => (),
    });
}
