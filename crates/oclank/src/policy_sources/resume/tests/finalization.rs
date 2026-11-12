use super::*;

#[test]
fn record_only_shutdown_preserves_unresolved_effects_and_source_failure() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain();
    fs::write(f.global(), "version='invalid'").unwrap();
    let recovered = f.recover(|_| panic!("invalid sources ask nothing"));
    assert!(recovered.failure().is_some());
    assert!(recovered.warning().is_none());
    let entries = recovered.recovery().reconcile.clone();
    assert_eq!(entries.len(), 1);
    recovered.shutdown().unwrap();
    let again = f.recover(|_| panic!("invalid sources remain invalid"));
    assert_eq!(again.recovery().reconcile, entries);
    assert!(
        !again
            .records()
            .iter()
            .any(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
    );
    assert_eq!(
        again
            .records()
            .iter()
            .filter(|record| matches!(record.body, RecordBody::Shutdown(_)))
            .count(),
        1
    );
}

#[test]
fn initial_relaxation_refusal_is_already_shut_down_once() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    let recovered = f.recover(|_| Ok(Consent::Refused));
    let before = recovered.records().len();
    assert!(matches!(
        recovered.failure(),
        Some(Failure::Sources(StartError::Refused))
    ));
    recovered.shutdown().unwrap();
    let records = open(
        Arc::clone(&f.effects),
        Arc::clone(&f.redactor),
        f.layout.clone(),
    )
    .unwrap()
    .records;
    assert_eq!(records.len(), before);
    assert!(matches!(
        records.last().map(|record| &record.body),
        Some(RecordBody::Shutdown(_))
    ));
}

#[test]
fn shutdown_write_or_sync_failure_is_returned_and_reopen_remains_possible() {
    for sync in [false, true] {
        let mut f = Fixture::new(PermissionMode::Ask, &[]);
        f.effects = effects::hooked(effects::Hook::ShutdownFailure { sync });
        let recovered = f.recover(|_| panic!("no loss"));
        assert!(matches!(recovered.shutdown(), Err(ResumeError::Write(_))));
        f.recover(|_| panic!("no loss on reopen"))
            .shutdown()
            .unwrap();
    }
}
