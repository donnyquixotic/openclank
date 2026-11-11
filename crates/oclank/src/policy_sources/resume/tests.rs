use super::*;
use crate::fixture::Scratch;
use crate::store::FileSystem;
use oclank_core::permissions::{SecretExclusions, builtin_policy};
use oclank_core::record::*;
use serde_json::json;
use std::{env, fs, path::PathBuf};

mod fixture;
mod scope;
use fixture::Fixture;

struct NoInspection;
impl Inspector for NoInspection {
    fn inspect(&self, _: &str) -> Inspected {
        panic!("no interrupted edit")
    }
}

fn latest(records: &[Record]) -> &Policy {
    records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::Policy(policy) => Some(policy),
            _ => None,
        })
        .unwrap()
}

#[test]
fn unchanged_resume_publishes_once_and_without_deferred_work_loads_once() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    let recovered = f.recover(|_| panic!("no loss"));
    assert!(recovered.failure().is_none());
    assert_eq!(latest(recovered.records()).source, ConfigSource::Resume);
    assert_eq!(recovered.records().iter().filter(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.source==ConfigSource::Resume)).count(), 1);
    assert_eq!(recovered.recovery().reconcile, []);
    let resumed_count = recovered.records().len();
    let continuation = recovered.into_ready().unwrap();
    assert_eq!(
        continuation.writer.next_seq(),
        Seq(u64::try_from(resumed_count).unwrap() + 1)
    );
    assert_eq!(
        continuation.binding.sources().unwrap().worktree,
        f.work.to_str().unwrap()
    );
    assert_eq!(continuation.max_mode, PermissionMode::FullAuto);
    assert!(continuation.diagnostics.is_empty());
    drop(continuation);
    let again = f.recover(|_| panic!("no new loss"));
    assert!(again.records().len() > resumed_count);
    assert_eq!(again.records().iter().filter(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.source==ConfigSource::Resume)).count(), 2);
}

#[test]
fn actual_grant_store_precedes_source_policy_closure_and_checked_handoff() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    let answer = f.always();
    let recovered = f.recover(|_| panic!("only an allow is added"));
    assert!(recovered.failure().is_none());
    let text = fs::read_to_string(f.rules()).unwrap();
    assert!(text.contains("grant"));
    let closure = recovered.records().iter().find(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.from_answer.is_some_and(|key| key.seq==answer))).unwrap();
    assert_eq!(latest(recovered.records()).source, ConfigSource::Resume);
    assert!(closure.seq < recovered.session.replay.policy.as_ref().unwrap().0);
    drop(recovered.into_ready().unwrap());
    let again = f.recover(|_| panic!("no restriction removed"));
    assert_eq!(again.records().iter().filter(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.from_answer.is_some_and(|key| key.seq==answer))).count(), 1);
}

#[test]
fn invalid_sources_preserve_records_pending_answers_and_block_handoff() {
    for pending in [false, true] {
        let f = Fixture::new(PermissionMode::Ask, &[]);
        if pending {
            f.always();
        }
        fs::write(f.global(), "version='invalid'").unwrap();
        let recovered = f.recover(|_| panic!("invalid sources ask nothing"));
        assert!(matches!(
            (pending, recovered.failure()),
            (true, Some(Failure::PendingGrants))
                | (false, Some(Failure::Sources(StartError::Load(_))))
        ));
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
        fs::remove_file(f.global()).unwrap();
        assert!(
            f.recover(|_| panic!("repaired sources"))
                .into_ready()
                .is_ok()
        );
    }
}

#[test]
fn refusal_quits_but_headless_never_acknowledges_or_publishes() {
    for headless in [false, true] {
        let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
        let recovered = f.recover(|question| {
            assert_eq!(question.current.removed.as_slice().len(), 1);
            Ok(if headless {
                Consent::Headless
            } else {
                Consent::Refused
            })
        });
        assert!(matches!(
            (headless, recovered.failure()),
            (true, Some(Failure::Sources(StartError::Headless)))
                | (false, Some(Failure::Sources(StartError::Refused)))
        ));
        assert_eq!(
            recovered
                .records()
                .iter()
                .filter(|record| matches!(record.body, RecordBody::Policy(_)))
                .count(),
            1
        );
        assert_eq!(
            recovered
                .records()
                .iter()
                .any(|record| matches!(record.body, RecordBody::Shutdown(_))),
            !headless
        );
        assert!(recovered.into_ready().is_err());
    }
}

#[test]
fn historical_exemption_is_cleared_and_actual_lowering_names_the_recorded_mode() {
    for (recorded, project, expected) in [
        (PermissionMode::FullAuto, "", PermissionMode::Ask),
        (
            PermissionMode::AutoEdit,
            "max_mode='ask'",
            PermissionMode::Ask,
        ),
        (
            PermissionMode::Ask,
            "max_mode='full-auto'",
            PermissionMode::Ask,
        ),
        (
            PermissionMode::FullAuto,
            "max_mode='read-only'",
            PermissionMode::ReadOnly,
        ),
    ] {
        let f = Fixture::new(recorded, &[]);
        f.project(project);
        let recovered = f.recover(|_| panic!("no cap inferred from recorded mode"));
        let policy = latest(recovered.records());
        assert_eq!(policy.mode, expected);
        assert_eq!(
            policy.lowered_from,
            (expected != recorded).then_some(recorded)
        );
        assert!(!policy.no_sandbox_flag);
        assert_eq!(policy.sandbox, crate::launch::sandbox());
        assert!(recovered.into_ready().is_ok());
    }
}

#[test]
fn outstanding_reconciliation_blocks_the_consuming_writer_handoff() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain();
    let recovered = f.recover(|_| panic!("no source loss"));
    assert!(recovered.failure().is_none());
    assert!(matches!(recovered.into_ready(), Err(Failure::Continuation)));
    let mut again = f.recover(|_| panic!("no source loss"));
    let entry = again.recovery().reconcile[0].clone();
    again
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Failed,
                note: "settled",
                stop: None,
            },
        )
        .unwrap();
    assert!(again.into_ready().is_ok());
}

#[test]
fn accepted_deferred_removal_stays_held_until_boundary_completion() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    f.always();
    let recovered = f.recover(|question| {
        assert_eq!(question.activity, Activity::Active);
        Ok(Consent::Accepted)
    });
    assert!(recovered.failure().is_none());
    assert_eq!(latest(recovered.records()).source, ConfigSource::Resume);
    assert_eq!(
        latest(recovered.records())
            .secret_exclusions
            .as_ref()
            .unwrap()
            .as_slice()
            .len(),
        1
    );
    assert!(recovered.authority.as_ref().unwrap().deferred.is_some());
    assert!(matches!(recovered.into_ready(), Err(Failure::Continuation)));
}
