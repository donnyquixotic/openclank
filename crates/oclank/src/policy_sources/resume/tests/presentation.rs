use super::*;
use std::io::{BufRead, Cursor, Read};
use std::process::ExitCode;

struct NoInput;
impl Read for NoInput {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("no input may be consumed")
    }
}
impl BufRead for NoInput {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        panic!("no input may be consumed")
    }
    fn consume(&mut self, _: usize) {
        panic!("no input may be consumed")
    }
}

pub(super) fn show(
    f: &Fixture,
    recovered: Recovered,
    input: &mut impl BufRead,
) -> (ExitCode, String) {
    let mut output = Vec::new();
    let code =
        crate::recovery::screen(recovered, &f.data, &f.redactor, input, &mut output).unwrap();
    (code, String::from_utf8(output).unwrap())
}

#[test]
fn verdict_screen_settles_once_and_reopening_does_not_count_old_outcomes() {
    for answer in ["done\n", "failed\n"] {
        let f = Fixture::new(PermissionMode::Ask, &[]);
        f.uncertain();
        let recovered = f.recover(|_| panic!("no loss"));
        let id = recovered.recovery().writer().session();
        let (code, text) = show(&f, recovered, &mut Cursor::new(answer));
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(
            text,
            format!(
                "Session {id}.\nInterrupted, not rerun: user_shell\nin: {}\nDid it take effect? done, failed or quit\nNothing needs you. Start a new session to go on; this build does not continue a reopened conversation.\n",
                f.work.display()
            )
        );
        let again = f.recover(|_| panic!("no loss"));
        assert_eq!(again.recovery().automatic_closures(), 0);
        assert_eq!(again.recovery().reconcile, []);
        assert_eq!(
            again
                .records()
                .iter()
                .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
                .count(),
            1
        );
        assert_eq!(
            again
                .records()
                .iter()
                .filter(|record| matches!(record.body, RecordBody::Reconciled(_)))
                .count(),
            1
        );
        assert_eq!(show(&f, again, &mut NoInput).0, ExitCode::SUCCESS);
    }
}

#[test]
fn quitting_leaves_the_current_and_later_entries_unsettled() {
    for answer in ["", "\n", "D\n", " d\n", "unknown\n"] {
        let f = Fixture::new(PermissionMode::Ask, &[]);
        f.uncertain();
        f.uncertain();
        let recovered = f.recover(|_| panic!("no loss"));
        let entries = recovered.recovery().reconcile.clone();
        let (code, text) = show(&f, recovered, &mut Cursor::new(answer));
        assert_eq!(code, ExitCode::from(3));
        assert!(text.contains("2 items still need you"));
        assert_eq!(text.matches("Did it take effect?").count(), 1);
        assert_eq!(
            f.recover(|_| panic!("no loss")).recovery().reconcile,
            entries
        );
    }
}

#[test]
fn initial_refusal_reads_nothing_and_keeps_exactly_its_existing_shutdown() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    f.uncertain();
    let recovered = f.recover(|_| Ok(Consent::Refused));
    let count = recovered.records().len();
    assert_eq!(show(&f, recovered, &mut NoInput).0, ExitCode::from(3));
    let records = open(
        Arc::clone(&f.effects),
        Arc::clone(&f.redactor),
        f.layout.clone(),
    )
    .unwrap()
    .records;
    assert_eq!(records.len(), count);
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record.body, RecordBody::Shutdown(_)))
            .count(),
        1
    );
}

#[test]
fn pending_grants_count_once_and_independent_source_failure_still_blocks() {
    for pending in [false, true] {
        let f = Fixture::new(PermissionMode::Ask, &[]);
        if pending {
            f.always();
        }
        fs::write(f.global(), "version='invalid'").unwrap();
        let (code, text) = show(&f, f.recover(|_| panic!("invalid sources")), &mut NoInput);
        assert_eq!(code, ExitCode::from(3));
        assert!(text.contains("1 items still need you"));
        assert_eq!(text.contains("An always rule is not saved yet:"), pending);
    }
}

#[test]
fn boundary_warning_preserves_a_clean_exit_but_shutdown_failures_do_not() {
    for invalid in [false, true] {
        let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
        f.uncertain();
        let recovered = f.recover(|_| Ok(Consent::Accepted));
        fs::write(
            f.global(),
            if invalid {
                "version='invalid'"
            } else {
                "version=1\nsecret_exclusions=['new/**']"
            },
        )
        .unwrap();
        let (code, text) = show(&f, recovered, &mut Cursor::new("d\nn\n"));
        assert_eq!(code, ExitCode::SUCCESS);
        let warning = if invalid {
            "Global source envelope: Version"
        } else {
            "policy relaxation was not accepted"
        };
        assert!(
            text.contains(&format!("{warning}\nNothing needs you.")),
            "{text}"
        );
    }
    for sync in [false, true] {
        let mut f = Fixture::new(PermissionMode::Ask, &[]);
        f.effects = effects::hooked(effects::Hook::ShutdownFailure { sync });
        let (code, text) = show(&f, f.recover(|_| panic!("no loss")), &mut NoInput);
        assert_eq!(code, ExitCode::FAILURE);
        assert!(!text.contains("Nothing needs you"));
    }
}

#[test]
fn boundary_record_failures_exit_before_success_and_reopen_keeps_the_verdict() {
    for sync in [false, true] {
        let mut f = Fixture::new(PermissionMode::Ask, &["private/**"]);
        f.uncertain();
        f.effects = effects::hooked(effects::Hook::BoundaryFailure { sync });
        let recovered = f.recover(|_| Ok(Consent::Accepted));
        let (code, text) = show(&f, recovered, &mut Cursor::new("d\n"));
        assert_eq!(code, ExitCode::FAILURE);
        assert!(!text.contains("Nothing needs you"));
        let again = f.recover(|_| Ok(Consent::Accepted));
        assert_eq!(again.recovery().reconcile, []);
        assert_eq!(
            again
                .records()
                .iter()
                .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
                .count(),
            1
        );
    }
}

#[test]
fn stored_publication_failure_blocks_input_even_with_a_healthy_root_writer() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain();
    let mut recovered = f.recover(|_| panic!("no loss"));
    assert!(recovered.recovery().writer().damage().is_none());
    recovered.authority = Err(Failure::Publication(PolicyPublicationError::Write(
        WriteError::Damaged("child publication failed".into()),
    )));
    let (code, text) = show(&f, recovered, &mut NoInput);
    assert_eq!(code, ExitCode::FAILURE);
    assert!(text.contains("child publication failed"));
    assert!(!text.contains("Did it take effect?"));
}

#[test]
fn failed_settlement_stops_before_the_next_prompt_and_reopen_finishes_its_prefix() {
    for outcome in [false, true] {
        for sync in [false, true] {
            let mut f = Fixture::new(PermissionMode::Ask, &[]);
            f.uncertain();
            f.uncertain();
            f.effects = effects::hooked(effects::Hook::SettlementFailure {
                outcome,
                sync,
                path: f.layout.segment(1),
            });
            let (code, text) = show(
                &f,
                f.recover(|_| panic!("no loss")),
                &mut Cursor::new("d\nd\n"),
            );
            assert_eq!(code, ExitCode::FAILURE);
            assert_eq!(text.matches("Did it take effect?").count(), 1);
            assert!(!text.contains("Nothing needs you"));
            let again = f.recover(|_| panic!("no loss"));
            assert_eq!(
                again.recovery().reconcile.len(),
                if outcome || sync { 1 } else { 2 },
                "outcome={outcome}, sync={sync}"
            );
        }
    }
}

#[test]
fn ownership_screen_uses_the_outcomes_group_and_acknowledges_without_another_outcome() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.ownership();
    let (code, text) = show(
        &f,
        f.recover(|_| panic!("no loss")),
        &mut Cursor::new("acknowledge\n"),
    );
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(text.contains("May still be running: shell: \"sleep\" \"100\"\nProcess group 77.\nOpenClank cannot check or stop it in this build.\nacknowledge or quit\n"), "{text}");
    let again = f.recover(|_| panic!("no loss"));
    assert_eq!(again.recovery().reconcile, []);
    assert_eq!(
        again
            .records()
            .iter()
            .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
            .count(),
        1
    );
}
