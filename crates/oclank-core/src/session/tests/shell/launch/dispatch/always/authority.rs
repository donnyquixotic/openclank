//! The ordinary step loop freezes snapshot authority and retains only accepted exact grant rows.
use super::*;

#[test]
fn snapshot_rules_precede_an_overlapping_turn_grant() {
    let run = run(
        Storage::SnapshotPriority,
        Consent::Accept,
        Ending::Interactive,
    );
    let decisions = run
        .records
        .iter()
        .filter_map(|body| {
            if let RecordBody::PermissionDecided(decision) = body {
                Some(decision)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(run.spawned, 2);
    assert_eq!(decisions[1].decision, Decision::Allow);
    assert_eq!(
        decisions[1].rule.unwrap().unwrap().policy,
        decisions[1].policy
    );
    assert_eq!(decisions[1].rule.unwrap().unwrap().index, 0);
}
#[test]
fn same_sequence_current_source_deny_overrides_the_retained_grant() {
    for consent in [Consent::ReloadAfter, Consent::ReloadAtGrant] {
        let run = run(Storage::LiveDeny, consent, Ending::Interactive);
        assert_eq!(run.spawned, 1);
        assert_eq!(run.source.loads.load(Ordering::SeqCst), 2);
        assert_eq!(
            run.records
                .iter()
                .filter(|body| matches!(body, RecordBody::Policy(_)))
                .count(),
            2,
            "same settings refresh should keep the closure Seq"
        );
        assert_eq!(
            run.records
                .iter()
                .filter(|body| matches!(body, RecordBody::ToolIntent(_)))
                .count(),
            1
        );
        assert!(run.records.iter().any(|body|matches!(body,RecordBody::ToolOutcome(outcome) if outcome.status==ToolStatus::Denied && outcome.reason==Some(DenyReason::Rule))));
    }
}
#[test]
fn starting_the_next_turn_drops_grants_even_when_their_source_rule_was_removed() {
    let run = run(Storage::RemoveNext, Consent::TwoTurns, Ending::Interactive);
    assert_eq!(run.spawned, 2);
    let turn = run
        .records
        .iter()
        .rposition(|body| matches!(body, RecordBody::TurnStarted(_)))
        .unwrap();
    let decisions = run.records[turn..]
        .iter()
        .filter_map(|body| {
            if let RecordBody::PermissionDecided(decision) = body {
                Some(decision)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].decision, Decision::Ask);
}
