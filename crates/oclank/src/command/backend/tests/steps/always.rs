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
fn start(case: &str) -> (Scratch, Terminal) {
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
