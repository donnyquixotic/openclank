use super::*;
use serde_json::json;

fn deny(name: &str) -> Rule {
    Rule(
        json!({"name":name,"executable":"./bin/*","subcommands":[]})
            .as_object()
            .unwrap()
            .clone(),
    )
}

#[test]
fn loss_uses_membership_and_acknowledgements_bind_the_complete_target() {
    let old = Restrictions {
        deny: vec![deny("a"), deny("b"), deny("c"), deny("d"), deny("a")],
        protected_paths: vec!["x".into(), "y".into(), "z".into(), "w".into(), "x".into()],
        max_mode: PermissionMode::ReadOnly,
    };
    let target = Restrictions {
        deny: vec![deny("b"), deny("d")],
        protected_paths: vec!["y".into(), "w".into()],
        max_mode: PermissionMode::Ask,
    };
    let loss = Relaxation::between(&old, &target);
    assert_eq!(loss.deny, vec![deny("a"), deny("c")]);
    assert_eq!(loss.protected_paths, ["x", "z"]);
    assert_eq!(loss.max_mode, Some(PermissionMode::ReadOnly));
    let ack = Acknowledgement::new(loss.clone(), target.clone());
    assert!(ack.matches(&loss, &target));
    let mut changed = target.clone();
    changed.protected_paths.push("new".into());
    assert!(!ack.matches(&loss, &changed));
    let mut changed = target.clone();
    changed.deny.reverse();
    assert!(!ack.matches(&loss, &changed));
    let mut changed = target.clone();
    changed.protected_paths.reverse();
    assert!(!ack.matches(&loss, &changed));
    let mut reordered = old.clone();
    reordered.deny.rotate_left(1);
    reordered.protected_paths.rotate_left(1);
    let reordered_loss = Relaxation::between(&reordered, &target);
    assert_ne!(loss.deny, reordered_loss.deny);
    assert_ne!(loss.protected_paths, reordered_loss.protected_paths);
    assert!(ack.matches(&reordered_loss, &target));
    assert!(
        Relaxation::between(
            &old,
            &Restrictions {
                deny: vec![deny("a"), deny("b"), deny("c"), deny("d")],
                protected_paths: vec!["x".into(), "y".into(), "z".into(), "w".into()],
                max_mode: PermissionMode::ReadOnly
            }
        )
        .is_empty()
    );
}

fn policy(mode: PermissionMode) -> Policy {
    super::super::builtin_policy(
        mode,
        crate::record::SandboxState {
            available: false,
            kind: crate::record::SandboxKind::None,
            reason: None,
        },
    )
}

fn exclusions(patterns: &[&str]) -> SecretExclusions {
    SecretExclusions::new(patterns.iter().map(|pattern| pattern.parse().unwrap()))
}

#[test]
fn historical_modes_and_lowering_notices_never_substitute_for_an_unknown_cap() {
    for mode in [
        PermissionMode::ReadOnly,
        PermissionMode::Ask,
        PermissionMode::AutoEdit,
        PermissionMode::FullAuto,
    ] {
        let mut old = policy(mode);
        for lowered in [None, Some(PermissionMode::FullAuto)] {
            old.lowered_from = lowered;
            let next = policy(PermissionMode::Ask);
            let current = CurrentChange::new(
                Some(Current {
                    policy: &old,
                    max_mode: None,
                }),
                &next,
                PermissionMode::FullAuto,
                SecretExclusions::default(),
            );
            assert_eq!(current.restrictions.loss.max_mode, None);
            let current = CurrentChange::new(
                Some(Current {
                    policy: &old,
                    max_mode: Some(PermissionMode::Ask),
                }),
                &next,
                PermissionMode::FullAuto,
                SecretExclusions::default(),
            );
            assert_eq!(
                current.restrictions.loss.max_mode,
                Some(PermissionMode::Ask)
            );
        }
    }
    let next = policy(PermissionMode::Ask);
    assert!(
        CurrentChange::new(
            None,
            &next,
            PermissionMode::FullAuto,
            SecretExclusions::default()
        )
        .restrictions
        .loss
        .is_empty()
    );
}

fn question(activity: Activity) -> Question {
    let mut old = policy(PermissionMode::Ask);
    old.secret_exclusions = Some(exclusions(&["old/**", "kept/**"]));
    let next = policy(PermissionMode::Ask);
    let target = Restrictions::from_source(None);
    Question {
        current: CurrentChange::new(
            Some(Current {
                policy: &old,
                max_mode: Some(PermissionMode::FullAuto),
            }),
            &next,
            PermissionMode::FullAuto,
            exclusions(&["kept/**"]),
        ),
        project: Change {
            loss: Relaxation::between(&target, &target),
            target,
        },
        exclusions_acknowledged: false,
        activity,
    }
}

#[test]
fn deferred_consent_matches_both_complete_target_and_exact_removed_set() {
    let active = question(Activity::Active);
    let accepted = active.deferred().unwrap();
    assert!(accepted.matches(&active.current));
    let mut changed = active.current.clone();
    changed.target = exclusions(&["kept/**", "new/**"]);
    assert!(!accepted.matches(&changed));
    let mut changed = active.current.clone();
    changed.removed = exclusions(&["different/**"]);
    assert!(!accepted.matches(&changed));
    assert_eq!(question(Activity::SafeBoundary).deferred(), None);
    let mut no_removal = active;
    no_removal.current.removed = SecretExclusions::default();
    assert_eq!(no_removal.deferred(), None);
}

#[test]
fn prior_exclusion_consent_never_acknowledges_other_restriction_losses() {
    let mut pending = question(Activity::Active);
    assert!(pending.required());
    pending.exclusions_acknowledged = true;
    assert!(!pending.required());
    let mut live_loss = pending.clone();
    live_loss.current.restrictions.loss.deny.push(deny("live"));
    assert!(live_loss.required());
    let mut project_loss = pending.clone();
    project_loss
        .project
        .loss
        .protected_paths
        .push("baseline".into());
    assert!(project_loss.required());
    let mut cap_loss = pending.clone();
    cap_loss.project.loss.max_mode = Some(PermissionMode::Ask);
    assert!(cap_loss.required());
    let mut active = pending.clone();
    active.activity = Activity::SafeBoundary;
    assert_ne!(
        active, pending,
        "activity changes invalidate an unanswered comparison"
    );
}

mod attempts;

mod presentation;
