use std::fs;

use super::*;
use crate::policy_sources::start::tests::Fixture;
use oclank_core::permissions::builtin_policy;
use oclank_core::record::Rule;

fn policy(f: &Fixture, exclusions: &[&str]) -> oclank_core::record::Policy {
    let mut policy = builtin_policy(PermissionMode::Ask, f.sandbox.clone());
    policy.secret_exclusions = Some(SecretExclusions::new(
        exclusions.iter().map(|text| text.parse().unwrap()),
    ));
    policy
}

fn step(
    f: &Fixture,
    current: &oclank_core::record::Policy,
    activity: Activity,
    answer: Option<&Question>,
    deferred: Option<&Deferred>,
) -> Result<Attempt, StartError> {
    attempt(
        &f.data,
        Some(&f.scope()),
        &Context {
            mode: current.mode,
            sandbox: &f.sandbox,
            current: Some(Current {
                policy: current,
                max_mode: None,
            }),
            activity,
        },
        &f.redactor,
        answer,
        deferred,
    )
}

fn question(attempt: Attempt) -> Question {
    let Attempt::Question(question) = attempt else {
        panic!("expected comparison request")
    };
    question
}

fn ready(attempt: Attempt) -> Ready {
    let Attempt::Ready(ready) = attempt else {
        panic!("expected complete load")
    };
    ready
}

fn names(set: &SecretExclusions) -> Vec<&str> {
    set.as_slice()
        .iter()
        .map(oclank_core::permissions::SecretPattern::as_str)
        .collect()
}

#[test]
fn current_losses_and_project_baseline_have_distinct_exact_comparisons() {
    let f = Fixture::new();
    let mut current = policy(&f, &["private/**"]);
    let rule = Rule(
        serde_json::from_value(serde_json::json!({"name":"old", "executable":"./old"})).unwrap(),
    );
    current.deny_rules.push(rule.clone());
    current.protected_paths.push("user-protected".into());
    fs::write(
        f.baseline(),
        "version=1\nprotected_paths=['project-protected']\nmax_mode='ask'",
    )
    .unwrap();
    let prompt = question(step(&f, &current, Activity::SafeBoundary, None, None).unwrap());
    assert_eq!(prompt.current.restrictions.loss.deny, [rule]);
    assert_eq!(
        prompt.current.restrictions.loss.protected_paths,
        ["user-protected"]
    );
    assert_eq!(names(&prompt.current.removed), ["private/**"]);
    assert_eq!(prompt.current.restrictions.loss.max_mode, None);
    assert_eq!(prompt.project.loss.protected_paths, ["project-protected"]);
    assert_eq!(prompt.project.loss.max_mode, Some(PermissionMode::Ask));
    assert!(!f.repository().with_extension("lock").exists());
    f.assert_unlocked();
    let loaded = ready(step(&f, &current, Activity::SafeBoundary, Some(&prompt), None).unwrap());
    assert!(loaded.deferred.is_none());
    assert_eq!(
        loaded.loaded.policy.secret_exclusions.unwrap().as_slice(),
        []
    );
}

#[test]
fn unchanged_effective_policy_retains_deferred_removal_until_matching_boundary() {
    let f = Fixture::new();
    let current = policy(&f, &["a/**", "b/**"]);
    fs::write(f.global(), "version=1\nsecret_exclusions=['a/**']").unwrap();
    let prompt = question(step(&f, &current, Activity::Active, None, None).unwrap());
    assert_eq!(names(&prompt.current.removed), ["b/**"]);
    let active = ready(step(&f, &current, Activity::Active, Some(&prompt), None).unwrap());
    assert_eq!(active.loaded.policy, current);
    let deferred = active.deferred.unwrap();
    let again = ready(step(&f, &current, Activity::Active, None, Some(&deferred)).unwrap());
    assert_eq!(again.deferred.as_ref(), Some(&deferred));
    let boundary =
        ready(step(&f, &current, Activity::SafeBoundary, None, Some(&deferred)).unwrap());
    assert_eq!(
        names(boundary.loaded.policy.secret_exclusions.as_ref().unwrap()),
        ["a/**"]
    );
    assert!(boundary.deferred.is_none());
    assert!(!f.repository().with_extension("lock").exists());
}

#[test]
fn changed_source_target_with_same_effective_union_reprompts() {
    let f = Fixture::new();
    let current = policy(&f, &["a/**", "b/**"]);
    fs::write(f.global(), "version=1\nsecret_exclusions=['a/**']").unwrap();
    let prompt = question(step(&f, &current, Activity::Active, None, None).unwrap());
    let active = ready(step(&f, &current, Activity::Active, Some(&prompt), None).unwrap());
    fs::write(f.global(), "version=1\nsecret_exclusions=['b/**']").unwrap();
    for activity in [Activity::Active, Activity::SafeBoundary] {
        let changed = question(
            step(
                &f,
                &current,
                activity,
                Some(&prompt),
                active.deferred.as_ref(),
            )
            .unwrap(),
        );
        assert_eq!(names(&changed.current.target), ["b/**"]);
        assert_eq!(names(&changed.current.removed), ["a/**"]);
        assert!(!changed.exclusions_acknowledged);
    }
}

#[test]
fn mixed_changes_install_additions_and_hold_all_accepted_removals_together() {
    let f = Fixture::new();
    let current = policy(&f, &["old/**"]);
    fs::write(f.global(), "version=1\nsecret_exclusions=['new/**']").unwrap();
    let prompt = question(step(&f, &current, Activity::Active, None, None).unwrap());
    let active = ready(step(&f, &current, Activity::Active, Some(&prompt), None).unwrap());
    assert_eq!(
        names(active.loaded.policy.secret_exclusions.as_ref().unwrap()),
        ["new/**", "old/**"]
    );
    fs::write(
        f.global(),
        "version=1\nsecret_exclusions=['new/**','old/**']",
    )
    .unwrap();
    let tightened = ready(
        step(
            &f,
            &active.loaded.policy,
            Activity::Active,
            None,
            active.deferred.as_ref(),
        )
        .unwrap(),
    );
    assert!(tightened.deferred.is_none());
}

#[test]
fn unknown_historical_cap_is_not_inferred_and_a_known_cap_raise_preserves_mode() {
    let f = Fixture::new();
    let mut current = policy(&f, &[]);
    current.lowered_from = Some(PermissionMode::FullAuto);
    assert!(matches!(
        step(&f, &current, Activity::SafeBoundary, None, None).unwrap(),
        Attempt::Ready(_)
    ));
    let context = Context {
        mode: PermissionMode::Ask,
        sandbox: &f.sandbox,
        current: Some(Current {
            policy: &current,
            max_mode: Some(PermissionMode::Ask),
        }),
        activity: Activity::SafeBoundary,
    };
    let prompt =
        question(attempt(&f.data, Some(&f.scope()), &context, &f.redactor, None, None).unwrap());
    assert_eq!(
        prompt.current.restrictions.loss.max_mode,
        Some(PermissionMode::Ask)
    );
    let loaded = ready(
        attempt(
            &f.data,
            Some(&f.scope()),
            &context,
            &f.redactor,
            Some(&prompt),
            None,
        )
        .unwrap(),
    );
    assert_eq!(loaded.loaded.max_mode, PermissionMode::FullAuto);
    assert_eq!(loaded.loaded.policy.mode, PermissionMode::Ask);
    assert_eq!(loaded.loaded.policy.lowered_from, None);
}

#[test]
fn consent_never_skips_whole_source_validation_or_budget_before_prompt() {
    let f = Fixture::new();
    let current = policy(&f, &["private/**"]);
    let prompt = question(step(&f, &current, Activity::Active, None, None).unwrap());
    fs::write(f.global(), "version='invalid'").unwrap();
    assert!(matches!(
        step(&f, &current, Activity::Active, Some(&prompt), None),
        Err(StartError::Load(_))
    ));
    let rules = "[[rule]]\nname='large'\nexecutable='./bin/*'\neffect='execute'\n";
    fs::write(f.global(), format!("version=1\n{}", rules.repeat(900))).unwrap();
    assert!(matches!(
        step(&f, &current, Activity::Active, Some(&prompt), None),
        Err(StartError::Budget { .. })
    ));
    assert!(!f.baseline().exists());
}

#[test]
fn deferred_consent_matches_both_target_and_removed_members_independently() {
    let f = Fixture::new();
    let current = policy(&f, &["old/**"]);
    fs::write(f.global(), "version=1\nsecret_exclusions=['one/**']").unwrap();
    let prompt = question(step(&f, &current, Activity::Active, None, None).unwrap());
    let active = ready(step(&f, &current, Activity::Active, Some(&prompt), None).unwrap());
    fs::write(f.global(), "version=1\nsecret_exclusions=['two/**']").unwrap();
    let changed = question(
        step(
            &f,
            &current,
            Activity::SafeBoundary,
            None,
            active.deferred.as_ref(),
        )
        .unwrap(),
    );
    assert_eq!(changed.current.removed, prompt.current.removed);
    assert!(!changed.exclusions_acknowledged);
    fs::write(f.global(), "version=1\nsecret_exclusions=['one/**']").unwrap();
    let tightened = policy(&f, &["extra/**", "old/**"]);
    let changed = question(
        step(
            &f,
            &tightened,
            Activity::SafeBoundary,
            None,
            active.deferred.as_ref(),
        )
        .unwrap(),
    );
    assert_eq!(changed.current.target, prompt.current.target);
    assert_eq!(names(&changed.current.removed), ["extra/**", "old/**"]);
    assert!(!changed.exclusions_acknowledged);
}

#[test]
fn held_union_overflow_refuses_before_consent_and_can_retry_at_the_boundary() {
    let f = Fixture::new();
    let patterns = |letter: char| {
        (0..30)
            .map(|index| format!("{}-{index:02}", letter.to_string().repeat(3800)))
            .collect::<Vec<_>>()
    };
    let old = patterns('a');
    let current = policy(&f, &old.iter().map(String::as_str).collect::<Vec<_>>());
    current.validate_size().unwrap();
    fs::write(
        f.global(),
        format!("version=1\nsecret_exclusions={:?}", patterns('b')),
    )
    .unwrap();
    assert!(matches!(
        step(&f, &current, Activity::Active, None, None),
        Err(StartError::Budget { .. })
    ));
    let prompt = question(step(&f, &current, Activity::SafeBoundary, None, None).unwrap());
    assert_eq!(prompt.current.removed.as_slice().len(), 30);
    assert!(!f.baseline().exists());
    let ready = ready(step(&f, &current, Activity::SafeBoundary, Some(&prompt), None).unwrap());
    assert_eq!(
        ready
            .loaded
            .policy
            .secret_exclusions
            .unwrap()
            .as_slice()
            .len(),
        30
    );
}

#[test]
fn each_current_nonsecret_loss_requires_consent_without_baseline_or_secret_loss() {
    let f = Fixture::new();
    for deny in [false, true] {
        let mut current = policy(&f, &[]);
        if deny {
            current.deny_rules.push(Rule(
                serde_json::from_value(serde_json::json!({"name":"old", "executable":"./old"}))
                    .unwrap(),
            ));
        } else {
            current.protected_paths.push("old".into());
        }
        let prompt = question(step(&f, &current, Activity::SafeBoundary, None, None).unwrap());
        assert!(prompt.project.loss.is_empty());
        assert_eq!(prompt.current.removed.as_slice(), []);
        let accepted =
            ready(step(&f, &current, Activity::SafeBoundary, Some(&prompt), None).unwrap());
        assert!(
            !accepted
                .loaded
                .policy
                .protected_paths
                .iter()
                .any(|path| path == "old")
        );
        assert!(
            !accepted
                .loaded
                .policy
                .deny_rules
                .iter()
                .any(|rule| rule.0["name"] == "old")
        );
    }
}

#[test]
fn an_activity_change_alone_invalidates_the_previous_answer() {
    let f = Fixture::new();
    let current = policy(&f, &["old/**"]);
    for (before, after) in [
        (Activity::SafeBoundary, Activity::Active),
        (Activity::Active, Activity::SafeBoundary),
    ] {
        let prompt = question(step(&f, &current, before, None, None).unwrap());
        let changed = question(step(&f, &current, after, Some(&prompt), None).unwrap());
        assert_eq!(prompt.current, changed.current);
        assert_eq!(prompt.project, changed.project);
        assert_eq!(
            prompt.exclusions_acknowledged,
            changed.exclusions_acknowledged
        );
        assert_eq!(changed.activity, after);
    }
}
