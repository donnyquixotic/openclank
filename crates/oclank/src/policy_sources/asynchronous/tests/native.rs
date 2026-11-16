use std::fs;

use oclank_core::permissions::SecretExclusions;
use oclank_core::permissions::source_load::{Activity, Question};

use super::*;
use crate::policy_sources::start::tests::Fixture;
use oclank_core::permissions::builtin_policy;
use oclank_core::record::{PermissionMode, SandboxKind, SandboxState};

fn request() -> Request {
    Request {
        current: Arc::new(builtin_policy(
            PermissionMode::Ask,
            SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        )),
        max_mode: PermissionMode::FullAuto,
        activity: Activity::SafeBoundary,
        acknowledged: None,
        deferred: None,
    }
}

fn sources(f: &Fixture) -> Arc<dyn PolicySource> {
    Arc::new(Sources::new(
        f.data.clone(),
        Binding::Plain(f.scope().worktree.into()),
        Arc::new(Redactor::new()),
    ))
}

fn ready(future: SourceFuture) -> oclank_core::permissions::source_load::Ready {
    let Attempt::Ready(ready) = wait(future).unwrap() else {
        panic!("expected ready");
    };
    ready
}
fn question(future: SourceFuture) -> Question {
    let Attempt::Question(question) = wait(future).unwrap() else {
        panic!("expected question");
    };
    question
}
fn patterns(policy: &oclank_core::record::Policy) -> Vec<&str> {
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
fn bound_attempts_recollect_and_keep_the_original_plain_source_scope() {
    let f = Fixture::new();
    let source = sources(&f);
    fs::write(
        std::path::Path::new(f.scope().worktree).join(".oclank/config.toml"),
        "version=1\nmax_mode='ask'",
    )
    .unwrap();
    fs::write(f.global(), "version=1\nsecret_exclusions=['first/**']").unwrap();
    let first = ready(source.attempt(request()));
    assert_eq!(patterns(&first.loaded.policy), ["first/**"]);
    assert_eq!(first.loaded.max_mode, PermissionMode::Ask);
    assert!(f.baseline().exists());
    fs::write(f.global(), "version=1\nsecret_exclusions=['second/**']").unwrap();
    fs::write(
        std::path::Path::new(f.scope().worktree).join(".git"),
        "gitdir: missing",
    )
    .unwrap();
    let second = ready(source.attempt(request()));
    assert_eq!(patterns(&second.loaded.policy), ["second/**"]);
    assert_eq!(second.loaded.max_mode, PermissionMode::Ask);
    f.assert_unlocked();
}

#[test]
fn an_answer_recollects_changed_sources_and_retains_no_baseline_lock() {
    let f = Fixture::new();
    let source = sources(&f);
    let mut first = request();
    Arc::make_mut(&mut first.current).secret_exclusions =
        Some(SecretExclusions::new(["old/**".parse().unwrap()]));
    let current = Arc::clone(&first.current);
    let asked = question(source.attempt(first));
    f.assert_unlocked();
    fs::write(f.global(), "version=1\nsecret_exclusions=['new/**']").unwrap();
    let mut answered = request();
    answered.current = current;
    answered.acknowledged = Some(asked.clone());
    let changed = question(source.attempt(answered));
    assert_ne!(
        changed, asked,
        "an answer never carries old source bytes forward"
    );
    assert_eq!(changed.current.target.as_slice()[0].as_str(), "new/**");
    f.assert_unlocked();
}

#[test]
fn accepted_active_removals_complete_only_after_a_fresh_safe_boundary_pass() {
    let f = Fixture::new();
    let source = sources(&f);
    let mut first = request();
    first.activity = Activity::Active;
    Arc::make_mut(&mut first.current).secret_exclusions =
        Some(SecretExclusions::new(["old/**".parse().unwrap()]));
    let current = Arc::clone(&first.current);
    let asked = question(source.attempt(first));
    let mut answered = request();
    answered.activity = Activity::Active;
    answered.current = current;
    answered.acknowledged = Some(asked);
    let active = ready(source.attempt(answered));
    assert_eq!(patterns(&active.loaded.policy), ["old/**"]);
    let mut boundary = request();
    boundary.current = Arc::new(active.loaded.policy);
    boundary.max_mode = active.loaded.max_mode;
    boundary.deferred = Some(active.deferred.unwrap());
    let boundary = ready(source.attempt(boundary));
    assert_eq!(patterns(&boundary.loaded.policy), Vec::<&str>::new());
    assert_eq!(boundary.deferred, None);
    f.assert_unlocked();
}

#[test]
fn invalid_sources_return_a_load_failure_without_a_partial_candidate() {
    let f = Fixture::new();
    fs::write(f.global(), "version=1\nsecret_exclusions=['../bad']").unwrap();
    assert!(matches!(
        wait(sources(&f).attempt(request())),
        Err(SourceError::Load(_))
    ));
    f.assert_unlocked();
}

#[test]
fn source_attempt_preserves_the_separately_known_current_cap() {
    let f = Fixture::new();
    let mut current = request();
    current.max_mode = PermissionMode::AutoEdit;
    let compared = question(sources(&f).attempt(current));
    assert_eq!(
        compared.current.restrictions.loss.max_mode,
        Some(PermissionMode::AutoEdit)
    );
}

#[test]
fn source_attempt_uses_the_supplied_redactor_before_returning_any_candidate() {
    let f = Fixture::new();
    let canary = "asynchronous-known-credential-canary";
    let mut redactor = Redactor::new();
    redactor.add_known_value(canary).unwrap();
    fs::write(
        f.global(),
        format!("version=1\nsecret_exclusions=['{canary}']"),
    )
    .unwrap();
    let source = Sources::new(
        f.data.clone(),
        Binding::Plain(f.scope().worktree.into()),
        Arc::new(redactor),
    );
    let Err(error) = wait(source.attempt(request())) else {
        panic!("credential must refuse the entire source pass");
    };
    assert!(matches!(error, SourceError::Load(_)));
    assert!(!error.to_string().contains(canary));
    f.assert_unlocked();
}

#[test]
fn native_store_source_failure_cannot_become_a_proposal_decline() {
    let f = Fixture::new();
    fs::write(f.global(), "not a valid source").unwrap();
    let future = sources(&f).store(GrantRequest {
        rule: oclank_core::record::Rule(oclank_core::record::JsonObject::default()),
        current: request().current,
    });
    let result = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(future);
    assert!(matches!(result, Err(SourceError::Load(_))));
    assert!(!f.repository().exists());
    f.assert_unlocked();
}
