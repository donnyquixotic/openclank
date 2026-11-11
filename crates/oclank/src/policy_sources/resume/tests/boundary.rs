use super::*;

fn patterns(policy: &Policy) -> Vec<&str> {
    policy
        .secret_exclusions
        .as_ref()
        .unwrap()
        .as_slice()
        .iter()
        .map(oclank_core::permissions::SecretPattern::as_str)
        .collect()
}

#[test]
fn root_grant_closure_and_resume_hold_removals_until_separate_boundary_publication() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    f.always();
    f.project("rule=17");
    let mut prompts = 0;
    let recovered = f.recover(|question| {
        prompts += 1;
        assert_eq!(question.activity, Activity::Active);
        assert_eq!(question.current.removed.as_slice().len(), 1);
        Ok(Consent::Accepted)
    });
    assert_eq!(prompts, 1);
    assert!(recovered.failure().is_none());
    let policies: Vec<_> = recovered
        .records()
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Policy(policy) => Some(policy),
            _ => None,
        })
        .collect();
    assert_eq!(
        policies
            .iter()
            .map(|policy| policy.source)
            .collect::<Vec<_>>(),
        [
            ConfigSource::Initial,
            ConfigSource::AlwaysAnswer,
            ConfigSource::Resume,
            ConfigSource::RulesFile
        ]
    );
    assert_eq!(patterns(policies[1]), ["private/**"]);
    assert_eq!(patterns(policies[2]), ["private/**"]);
    assert_eq!(patterns(policies[3]), Vec::<&str>::new());
    assert_eq!(
        policies[3],
        &Policy {
            source: ConfigSource::RulesFile,
            secret_exclusions: Some(SecretExclusions::default()),
            ..policies[2].clone()
        }
    );
    let continuation = recovered.into_ready().unwrap();
    assert_eq!(continuation.diagnostics.len(), 1);
    assert!(continuation.warning.is_none());
}

#[test]
fn deferred_consent_survives_reconciliation_and_completes_before_handoff() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    f.uncertain();
    let mut recovered = f.recover(|question| {
        assert_eq!(question.activity, Activity::Active);
        Ok(Consent::Accepted)
    });
    assert!(recovered.failure().is_none());
    assert_eq!(patterns(latest(recovered.records())), ["private/**"]);
    assert!(recovered.authority.as_ref().unwrap().deferred.is_some());
    recovered.complete_boundary(&f.data, &f.redactor, |_| panic!("still unsafe"));
    assert!(recovered.authority.as_ref().unwrap().deferred.is_some());
    let entry = recovered.recovery().reconcile[0].clone();
    recovered
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Failed,
                note: "settled",
                stop: None,
            },
        )
        .unwrap();
    recovered.complete_boundary(&f.data, &f.redactor, |_| {
        panic!("exact deferred consent still matches")
    });
    assert_eq!(latest(recovered.records()).source, ConfigSource::RulesFile);
    assert_eq!(patterns(latest(recovered.records())), Vec::<&str>::new());
    assert!(recovered.into_ready().is_ok());
}

#[test]
fn failed_boundary_revalidation_clears_deferred_consent_and_retains_durable_policy() {
    for invalid in [false, true] {
        let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
        f.uncertain();
        let mut recovered = f.recover(|_| Ok(Consent::Accepted));
        let entry = recovered.recovery().reconcile[0].clone();
        recovered
            .reconcile(
                &entry,
                Action::Verdict {
                    verdict: Verdict::Failed,
                    note: "settled",
                    stop: None,
                },
            )
            .unwrap();
        fs::write(
            f.global(),
            if invalid {
                "version='invalid'"
            } else {
                "version=1\nsecret_exclusions=['new/**']"
            },
        )
        .unwrap();
        let mut asked = false;
        recovered.complete_boundary(&f.data, &f.redactor, |_| {
            asked = true;
            Ok(Consent::Refused)
        });
        assert_eq!(asked, !invalid);
        assert_eq!(patterns(latest(recovered.records())), ["private/**"]);
        assert!(recovered.authority.as_ref().unwrap().deferred.is_none());
        let continuation = recovered.into_ready().unwrap();
        assert!(matches!(
            (invalid, continuation.warning),
            (true, Some(StartError::Load(_))) | (false, Some(StartError::Refused))
        ));
    }
}

#[test]
fn resume_without_deferred_removal_does_not_load_after_publication() {
    let mut f = Fixture::new(PermissionMode::Ask, &[]);
    f.effects = effects::hooked(effects::Hook::AfterResume { target: f.global() });
    let recovered = f.recover(|_| panic!("no loss"));
    assert_eq!(fs::read_to_string(f.global()).unwrap(), "version='invalid'");
    assert!(recovered.into_ready().unwrap().warning.is_none());
    let again = f.recover(|_| panic!("invalid input never asks"));
    assert!(matches!(
        again.failure(),
        Some(Failure::Sources(StartError::Load(_)))
    ));
}

#[test]
fn boundary_write_or_sync_failure_blocks_handoff_and_reopen_recovers() {
    for sync in [false, true] {
        let mut f = Fixture::new(PermissionMode::Ask, &["private/**"]);
        f.always();
        f.effects = effects::hooked(effects::Hook::BoundaryFailure { sync });
        let recovered = f.recover(|_| Ok(Consent::Accepted));
        assert!(matches!(
            recovered.failure(),
            Some(Failure::Record(ResumeError::Write(_)))
        ));
        assert!(recovered.into_ready().is_err());
        let again = f.recover(|_| Ok(Consent::Accepted));
        assert_eq!(patterns(latest(again.records())), Vec::<&str>::new());
        assert!(again.into_ready().is_ok());
    }
}

#[test]
fn step8_revalidates_scope_and_sources_after_a_real_successful_grant_store() {
    for scope in [false, true] {
        let mut f = Fixture::new(PermissionMode::Ask, &[]);
        let answer = f.always();
        let target = if scope {
            f.work.join(".git")
        } else {
            f.global()
        };
        f.effects = effects::hooked(effects::Hook::AfterRule {
            rule: f.rules(),
            target: target.clone(),
        });
        let recovered = f.recover(|_| panic!("invalid scope/source never asks"));
        assert!(f.rules().exists());
        assert!(matches!(
            (scope, recovered.failure()),
            (true, Some(Failure::Scope(_))) | (false, Some(Failure::Sources(StartError::Load(_))))
        ));
        assert_eq!(recovered.recovery().grants.len(), 1);
        assert_eq!(
            recovered
                .records()
                .iter()
                .filter(|record| matches!(record.body, RecordBody::Policy(_)))
                .count(),
            1
        );
        assert!(recovered.into_ready().is_err());
        fs::remove_file(target).unwrap();
        let again = f.recover(|_| panic!("repaired source"));
        assert_eq!(again.records().iter().filter(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.from_answer.is_some_and(|key| key.seq==answer))).count(), 1);
        assert!(again.into_ready().is_ok());
    }
}

#[test]
fn unchanged_boundary_clears_consent_without_an_extra_policy_or_lost_mode_notice() {
    let f = Fixture::new(PermissionMode::AutoEdit, &["private/**"]);
    f.project("max_mode='ask'");
    f.uncertain();
    let mut recovered = f.recover(|_| Ok(Consent::Accepted));
    let entry = recovered.recovery().reconcile[0].clone();
    recovered
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Failed,
                note: "settled",
                stop: None,
            },
        )
        .unwrap();
    let before = recovered.records().len();
    fs::write(
        f.global(),
        "version=1
secret_exclusions=['private/**']",
    )
    .unwrap();
    recovered.complete_boundary(&f.data, &f.redactor, |_| panic!("no removal remains"));
    assert_eq!(recovered.records().len(), before);
    assert_eq!(
        latest(recovered.records()).lowered_from,
        Some(PermissionMode::AutoEdit)
    );
    assert!(recovered.authority.as_ref().unwrap().deferred.is_none());
    assert!(recovered.into_ready().is_ok());
}

#[test]
fn boundary_cap_tightening_updates_both_policy_and_handoff_cap() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    f.uncertain();
    let mut recovered = f.recover(|_| Ok(Consent::Accepted));
    let entry = recovered.recovery().reconcile[0].clone();
    recovered
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Failed,
                note: "settled",
                stop: None,
            },
        )
        .unwrap();
    f.project("max_mode='read-only'");
    recovered.complete_boundary(&f.data, &f.redactor, |_| {
        panic!("only additional restrictions")
    });
    assert_eq!(latest(recovered.records()).mode, PermissionMode::ReadOnly);
    assert_eq!(
        recovered.into_ready().unwrap().max_mode,
        PermissionMode::ReadOnly
    );
}
