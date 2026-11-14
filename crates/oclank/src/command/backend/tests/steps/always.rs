//! Real terminal consent drives ordinary provider steps, native storage and same-files recovery.

use super::*;
use crate::fixture::Scratch;
use crate::native_fatal::terminal::Terminal;
use oclank_core::record::{Answer, Decision, Record};
use portable_pty::CommandBuilder;
use std::path::PathBuf;
mod child;

const ROOT: &str = "OCLANK_ALWAYS_FIXTURE_ROOT";
const CASE: &str = "OCLANK_ALWAYS_FIXTURE_CASE";

fn binary() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("oclank")
}
fn unit(root: &Path, case: &str) -> Terminal {
    let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
    command.env_clear();
    command.args([
        "--exact",
        "command::backend::tests::steps::always::child::run",
        "--nocapture",
        "--test-threads=1",
    ]);
    command.env(ROOT, root);
    command.env(CASE, case);
    Terminal::spawn(root, command)
}
fn files(root: &Path) -> Vec<Record> {
    let id = fs::read_to_string(root.join("id")).unwrap();
    let layout = Layout::new(root.join("data/sessions").join(id));
    fs::read_to_string(layout.segment(1))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn open(case: &str) -> (Scratch, Terminal) {
    let scratch = Scratch::created_in(Path::new("/var/tmp"), "live-always-terminal");
    let root = fs::canonicalize(&scratch).unwrap();
    for path in ["work/.oclank", "data", "config"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    let mut terminal = unit(&root, case);
    terminal.wait_for("reviewing");
    assert!(
        !root.join("data/rules").exists(),
        "no store probe before command consent"
    );
    (scratch, terminal)
}
fn start(case: &str) -> (Scratch, Terminal) {
    let (scratch, mut terminal) = open(case);
    let root = fs::canonicalize(&scratch).unwrap();
    terminal.keys("a");
    terminal.wait_for("Accept");
    assert!(
        !root.join("data/rules").exists(),
        "no store probe before preview acceptance"
    );
    (scratch, terminal)
}
fn accept(terminal: &mut Terminal) {
    terminal.keys("y");
}

#[test]
fn actual_tui_always_acceptance_runs_native_then_its_exact_turn_grant() {
    let (root, mut terminal) = start("success");
    accept(&mut terminal);
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    let records = files(&root);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record.body, RecordBody::ToolIntent(_)))
            .count(),
        2
    );
    assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Ok && outcome.process.as_ref().is_some_and(|process|process.reaped))).count(),2);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record.body, RecordBody::ApprovalRequested(_)))
            .count(),
        1
    );
    let closure=records.iter().find(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())).unwrap();
    let grant = records
        .iter()
        .find_map(|record| {
            if let RecordBody::PermissionDecided(decision) = &record.body {
                (decision.decision == Decision::Allow).then(|| decision.rule.unwrap().unwrap())
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(grant.policy, closure.seq);
    assert_eq!(grant.index, 0);
    assert!(root.join("work/result").exists());
}

#[test]
fn actual_terminal_grant_prefixes_recover_on_the_same_files_exactly_once() {
    for case in ["preview", "answer", "stored", "closed"] {
        let (root, mut terminal) = start(case);
        if case == "preview" {
            terminal.keys("\x04");
        } else {
            accept(&mut terminal);
        }
        if case == "stored" {
            terminal.wait_for("saved");
            terminal.keys("\x04");
        }
        assert_eq!(terminal.wait(), 0, "{case}: {}", terminal.shown());
        let before = files(&root);
        let op = before
            .iter()
            .find_map(|record| {
                if let RecordBody::ApprovalRequested(request) = &record.body {
                    Some(request.op)
                } else {
                    None
                }
            })
            .unwrap();
        assert!(!before.iter().any(|record| matches!(
            record.body,
            RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
        )));
        assert!(!root.join("work/result").exists());
        let always=before.iter().filter(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)).count();
        assert_eq!(always, usize::from(case != "preview"));
        let id = fs::read_to_string(root.join("id")).unwrap();
        for pass in 0..2 {
            let mut resume = Terminal::resume(&root, &id);
            assert_eq!(resume.wait(), 0, "{case}/{pass}: {}", resume.shown());
            let records = files(&root);
            assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())).count(),always);
            assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.op==op && outcome.status==ToolStatus::NotExecuted && outcome.exit.is_none())).count(),1);
            assert!(records.iter().any(|record|matches!(&record.body,RecordBody::UserInput(input) if input.text=="queued while approving" && input.state==oclank_core::record::InputState::Queued)));
            assert!(!records.iter().any(|record| matches!(
                record.body,
                RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
            )));
        }
    }
}

#[test]
fn actual_grants_recheck_live_paths_and_denies_before_native_intent() {
    for case in [
        "protect-creating",
        "protect-launch",
        "deny-launch",
        "deny-creating",
    ] {
        let (root, mut terminal) = start(case);
        accept(&mut terminal);
        assert_eq!(terminal.wait(), 0, "{case}: {}", terminal.shown());
        let records = files(&root);
        let expected = usize::from(case != "deny-creating");
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record.body, RecordBody::ToolIntent(_)))
                .count(),
            expected,
            "{case}"
        );
        assert_eq!(
            records
                .iter()
                .filter(|record| matches!(record.body, RecordBody::ProcessStarted(_)))
                .count(),
            expected,
            "{case}"
        );
        assert!(records.iter().any(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied)));
        if case.ends_with("launch") {
            assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::PermissionDecided(decision) if decision.decision==Decision::Allow)).count(),1);
            assert!(records.iter().any(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.reason==Some(if case=="protect-launch" {oclank_core::record::DenyReason::ProtectedPath} else {oclank_core::record::DenyReason::Rule}))));
        }
    }
}

#[test]
fn cancellation_after_preview_acceptance_drains_storage_but_never_starts_the_native_call() {
    let (root, mut terminal) = start("cancel-after-answer");
    accept(&mut terminal);
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    let records = files(&root);
    assert!(!records.iter().any(|record| matches!(
        record.body,
        RecordBody::ToolIntent(_) | RecordBody::ProcessStarted(_)
    )));
    assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())).count(),1);
    assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::NotExecuted)).count(),2);
    assert!(!root.join("work/result").exists());
}

#[test]
fn buffered_enter_cannot_accept_a_preview_until_fresh_terminal_input() {
    let (root, mut terminal) = open("buffered");
    terminal.keys("\x1b[B\r\r");
    terminal.until(|_| root.join("input-checked").exists());
    let records = files(&root);
    assert!(!records.iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)),"buffered Enter authorized an unseen preview");
    assert!(
        !root.join("store-called").exists(),
        "buffered Enter reached rule storage"
    );
    terminal.wait_for("Accept");
    fs::write(root.join("fresh-acceptance"), b"go").unwrap();
    terminal.keys("y");
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    assert_eq!(files(&root).iter().filter(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)).count(),1);
    assert!(root.join("store-called").exists());
}

#[test]
fn buffered_enter_after_back_cannot_approve_the_returned_command() {
    let (root, mut terminal) = start("buffered-back");
    terminal.keys("b\r");
    terminal.until(|_| root.join("input-checked").exists());
    assert!(!files(&root).iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if matches!(answer.answer,Answer::Yes|Answer::Always))));
    assert!(!root.join("store-called").exists());
    terminal.keys("y");
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    let records = files(&root);
    assert_eq!(records.iter().filter(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Yes)).count(),1);
    assert!(!records.iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)));
    assert!(!root.join("store-called").exists());
}
#[test]
fn buffered_denial_cancel_and_quit_survive_the_stage_activation_barrier() {
    for (case, keys) in [
        ("buffered-no", "\x1b[B\rn"),
        ("buffered-cancel", "\x1b[B\r\x03"),
        ("buffered-quit", "\x1b[B\r\x04"),
    ] {
        let (root, mut terminal) = open(case);
        terminal.keys(keys);
        assert_eq!(terminal.wait(), 0, "{case}: {}", terminal.shown());
        assert!(!files(&root).iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if matches!(answer.answer,Answer::Yes|Answer::Always))));
        assert!(!root.join("store-called").exists());
        assert!(!root.join("work/result").exists());
    }
}

#[test]
fn input_arriving_while_the_preview_is_drawn_cannot_authorize_it() {
    let (root, mut terminal) = open("buffered-draw");
    terminal.keys("a");
    terminal.until(|_| root.join("painting-preview").exists());
    terminal.keys("\r");
    fs::write(root.join("paint-go"), b"go").unwrap();
    terminal.until(|_| root.join("input-checked").exists());
    assert!(!files(&root).iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)));
    assert!(!root.join("store-called").exists());
    terminal.wait_for("Accept");
    fs::write(root.join("fresh-acceptance"), b"go").unwrap();
    terminal.keys("y");
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    assert_eq!(files(&root).iter().filter(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always)).count(),1);
}

#[test]
fn closing_yes_or_no_does_not_turn_buffered_enter_into_a_model_submission() {
    buffered_submission("\r");
}

#[test]
fn closing_yes_or_no_blocks_buffered_control_enter_but_accepts_fresh_control_enter() {
    buffered_submission("\x1b[13;5u");
}

fn buffered_submission(enter: &str) {
    for (case, answer) in [("buffered-close", "y"), ("buffered-close-no", "n")] {
        let (root, mut terminal) = open(case);
        terminal.keys(&format!("{answer}{enter}"));
        terminal.until(|_| root.join("input-consumed").exists());
        assert!(
            !root.join("draft-submitted").exists(),
            "old approval Enter submitted the draft"
        );
        terminal.keys(enter);
        terminal.until(|_| root.join("draft-submitted").exists());
        fs::write(root.join("finish-run"), b"go").unwrap();
        assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
        assert_eq!(files(&root).iter().filter(|record|matches!(&record.body,RecordBody::UserInput(input) if input.text=="must not submit")).count(),1);
        assert!(!root.join("store-called").exists());
    }
}

#[test]
fn buffered_preview_acceptance_keys_cannot_answer_a_new_source_question() {
    let (root, mut terminal) = start("buffered-source");
    fs::write(root.join("fresh-acceptance"), b"go").unwrap();
    terminal.keys("\r\x1b[A\r");
    terminal.until(|_| root.join("input-checked").exists());
    assert!(root.join("store-called").exists());
    assert!(!files(&root).iter().any(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())),"buffered keys accepted source relaxation");
    fs::write(root.join("fresh-permission"), b"go").unwrap();
    terminal.keys("y");
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    assert_eq!(files(&root).iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())).count(),1);
}

#[test]
fn answered_source_question_blocks_buffered_control_enter_before_delayed_response() {
    let (root, mut terminal) = start("buffered-source-close");
    fs::write(root.join("fresh-acceptance"), b"go").unwrap();
    terminal.keys("y");
    terminal.until(|_| root.join("source-question-active").exists());
    terminal.keys("y\x1b[13;5u");
    terminal.until(|_| root.join("source-response-held").exists());
    terminal.until(|_| root.join("input-consumed").exists());
    assert!(
        !root.join("draft-submitted").exists(),
        "buffered source answer submitted the draft"
    );
    terminal.keys("\x1b[13;5u");
    terminal.until(|_| root.join("draft-submitted").exists());
    fs::write(root.join("source-response-go"), b"go").unwrap();
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    assert_eq!(files(&root).iter().filter(|record|matches!(&record.body,RecordBody::UserInput(input) if input.text=="must not submit")).count(),1);
    assert_eq!(files(&root).iter().filter(|record|matches!(&record.body,RecordBody::Policy(policy) if policy.from_answer.is_some())).count(),1);
}
