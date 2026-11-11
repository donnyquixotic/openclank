use super::*;

#[test]
fn matching_legacy_repository_rotates_git_before_any_fresh_policy() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    fs::create_dir_all(f.work.join(".git/objects")).unwrap();
    fs::write(f.work.join(".git/HEAD"), "not read").unwrap();
    fs::write(f.work.join(".git/config"), "not evaluated").unwrap();
    let recovered = f.recover(|_| panic!("unchanged restrictions"));
    assert!(recovered.failure().is_none());
    let records = recovered.records();
    let RecordBody::Header(first) = &records[0].body else {
        unreachable!()
    };
    assert!(first.git.is_none());
    let introduced = records
        .iter()
        .find(|record| matches!(&record.body, RecordBody::Header(header) if header.git.is_some()))
        .unwrap();
    let policy = records.iter().find(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.source==ConfigSource::Resume)).unwrap();
    assert!(introduced.seq < policy.seq);
    drop(recovered.into_ready().unwrap());
    let again = f.recover(|_| panic!("unchanged again"));
    assert_eq!(
        again
            .records()
            .iter()
            .filter(|record| matches!(record.body, RecordBody::Header(_)))
            .count(),
        2
    );
}

#[test]
fn scope_mismatch_preserves_pending_grants_and_source_free_recovery() {
    for pending in [false, true] {
        let f = Fixture::new(PermissionMode::Ask, &[]);
        if pending {
            f.always();
        }
        fs::write(f.work.join(".git"), "invalid marker").unwrap();
        let recovered = f.recover(|_| panic!("scope refuses before source prompts"));
        assert!(matches!(recovered.failure(), Some(Failure::Scope(_))));
        assert_eq!(
            recovered.recovery().pending_grants.len(),
            usize::from(pending)
        );
        assert!(
            recovered
                .records()
                .iter()
                .any(|record| matches!(record.body, RecordBody::Resumed(_)))
        );
        assert_eq!(
            recovered
                .records()
                .iter()
                .filter(|record| matches!(record.body, RecordBody::Policy(_)))
                .count(),
            1
        );
        assert!(!f.rules().exists());
        assert!(recovered.into_ready().is_err());
    }
}
