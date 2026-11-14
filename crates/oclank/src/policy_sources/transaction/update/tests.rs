use super::*;
use crate::fixture::Scratch;
use oclank_core::record::{ContentHash, SandboxKind};
use serde_json::json;

mod processes;
use std::fs;
use std::path::PathBuf;

struct Fixture {
    _root: Scratch,
    data: PathBuf,
    repository: String,
    worktree: String,
    sandbox: SandboxState,
    held: SecretExclusions,
    redactor: Redactor,
}

impl Fixture {
    fn new() -> Self {
        let root = Scratch::created("policy-source-update");
        let canonical = fs::canonicalize(&root).unwrap();
        let data = canonical.join("data");
        let repository = canonical.join("repo");
        let worktree = canonical.join("work");
        fs::create_dir_all(data.join("rules")).unwrap();
        fs::create_dir(&repository).unwrap();
        fs::create_dir_all(worktree.join(".oclank")).unwrap();
        Self {
            _root: root,
            data,
            repository: repository.to_str().unwrap().into(),
            worktree: worktree.to_str().unwrap().into(),
            sandbox: SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
            held: SecretExclusions::default(),
            redactor: Redactor::new(),
        }
    }
    fn scope(&self) -> Scope<'_> {
        Scope {
            repository: &self.repository,
            worktree: &self.worktree,
        }
    }
    fn budget(&self) -> Budget<'_> {
        Budget {
            mode: PermissionMode::Ask,
            sandbox: &self.sandbox,
            held_exclusions: &self.held,
        }
    }
    fn repo(&self) -> PathBuf {
        self.data.join("rules").join(format!(
            "{}.toml",
            ContentHash::of(self.repository.as_bytes()).as_str()
        ))
    }
    fn baseline(&self) -> PathBuf {
        self.repo().with_extension("project.toml")
    }
    fn project(&self) -> PathBuf {
        Path::new(&self.worktree).join(".oclank/config.toml")
    }
    fn load(&self) -> Validated {
        Collected::read(&self.data, Some(&self.scope()))
            .unwrap()
            .validate(Some(&self.scope()), &self.redactor)
            .unwrap()
    }
    fn store(&self, rule: &Rule) -> Result<Stored, UpdateError> {
        store_rule(
            &self.data,
            &self.scope(),
            rule,
            &self.redactor,
            &self.budget(),
        )
    }
    fn update(
        &self,
        observed: &Validated,
        ack: Option<&Acknowledgement>,
    ) -> Result<BaselineResult, UpdateError> {
        update_baseline(
            &self.data,
            &self.scope(),
            observed,
            &self.redactor,
            &self.budget(),
            ack,
        )
    }
}

fn rule(name: &str) -> Rule {
    Rule(
        json!({"name":name,"executable":"./bin/*","effect":"execute"})
            .as_object()
            .unwrap()
            .clone(),
    )
}

#[test]
fn grants_append_complete_rules_and_equal_reuse_preserves_the_file() {
    let f = Fixture::new();
    assert_eq!(f.store(&rule("first")).unwrap(), Stored::Stored);
    let mut original = fs::read(f.repo()).unwrap();
    original.extend_from_slice(b"\n# keep this comment on reuse\n");
    fs::write(f.repo(), &original).unwrap();
    assert_eq!(f.store(&rule("first")).unwrap(), Stored::Stored);
    assert_eq!(fs::read(f.repo()).unwrap(), original);
    assert_eq!(f.store(&rule("second")).unwrap(), Stored::Stored);
    let mut same_name = rule("first");
    same_name.0.insert("network".into(), json!(true));
    assert_eq!(f.store(&same_name).unwrap(), Stored::Stored);
    assert_eq!(f.store(&same_name).unwrap(), Stored::Stored);
    let loaded = f.load();
    let rules = &loaded.get(SourceKind::Repository).unwrap().rules;
    assert_eq!(
        rules
            .iter()
            .map(|rule| rule.0["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["first", "second", "first"]
    );
    assert_eq!(rules[0].0["network"], false);
    assert_eq!(rules[2].0["network"], true);
    assert_eq!(rules[0].0["options"], json!({"allow":[],"deny":[]}));
}

#[test]
fn invalid_sources_are_errors_before_any_proposal_decline() {
    let f = Fixture::new();
    let invalid = Rule(json!({"bad":"proposal"}).as_object().unwrap().clone());
    for path in [
        f.repo(),
        f.data.join("rules/global.toml"),
        f.baseline(),
        f.project(),
    ] {
        fs::write(&path, "version='bad'").unwrap();
        assert!(matches!(f.store(&invalid), Err(UpdateError::Load(_))));
        assert_eq!(fs::read_to_string(&path).unwrap(), "version='bad'");
        fs::remove_file(path).unwrap();
        assert!(!f.repo().exists());
    }
    assert_eq!(
        f.store(&invalid).unwrap(),
        Stored::Declined(GrantDecline::Invalid)
    );
}

#[test]
fn existing_overflow_is_an_error_and_proposal_induced_overflow_is_no_room() {
    let mut f = Fixture::new();
    let text = "[[rule]]\nname='duplicate'\nexecutable='./bin/*'\neffect='execute'\n";
    let existing = format!("version=1\n{}", text.repeat(900));
    fs::write(f.repo(), &existing).unwrap();
    assert!(matches!(
        f.store(&rule("small")),
        Err(UpdateError::ExistingPolicy(_))
    ));
    assert_eq!(fs::read_to_string(f.repo()).unwrap(), existing);
    fs::remove_file(f.repo()).unwrap();
    let patterns = (0..60)
        .map(|index| format!("{index}{}", "x".repeat(4000)))
        .collect::<Vec<_>>();
    f.held =
        SecretExclusions::from_source(patterns.iter().map(String::as_str), &f.redactor).unwrap();
    assert!(matches!(
        f.store(&rule("small")),
        Err(UpdateError::ExistingPolicy(_))
    ));
    f.held = SecretExclusions::default();
    let mut large = rule("large");
    large
        .0
        .insert("subcommands".into(), json!(vec!["v".repeat(4000); 55]));
    assert_eq!(
        f.store(&large).unwrap(),
        Stored::Declined(GrantDecline::NoRoom)
    );
    assert!(!f.repo().exists());
}

#[test]
fn a_proposed_credential_is_declined_without_printing_it() {
    let mut f = Fixture::new();
    f.redactor
        .add_known_value("source-proposal-known-secret")
        .unwrap();
    assert_eq!(
        f.store(&rule("source-proposal-known-secret")).unwrap(),
        Stored::Declined(GrantDecline::Credential)
    );
    assert!(!f.repo().exists());
}

#[test]
fn baselines_tighten_unasked_and_removals_require_the_exact_acknowledgement() {
    let f = Fixture::new();
    let empty = f.load();
    crate::store::faults::fail_sync_after(0);
    assert!(matches!(
        f.update(&empty, None).unwrap(),
        BaselineResult::Unchanged
    ));
    assert!(crate::store::sync_dir(&f.data).is_err());
    fs::write(f.project(), "protected_paths=['kept']\nmax_mode='ask'").unwrap();
    assert!(matches!(
        f.update(&f.load(), None).unwrap(),
        BaselineResult::Written
    ));
    let strict = fs::read(f.baseline()).unwrap();
    fs::remove_file(f.project()).unwrap();
    let observed = f.load();
    let BaselineResult::Reload { loss, target } = f.update(&observed, None).unwrap() else {
        panic!("missing restriction-loss request")
    };
    assert_eq!(loss.protected_paths, ["kept"]);
    assert_eq!(loss.max_mode, Some(PermissionMode::Ask));
    assert_eq!(fs::read(f.baseline()).unwrap(), strict);
    let answer = Acknowledgement::new(loss, target);
    assert!(matches!(
        f.update(&f.load(), Some(&answer)).unwrap(),
        BaselineResult::Written
    ));
    assert_eq!(
        Restrictions::from_source(f.load().get(SourceKind::Baseline)),
        Restrictions::from_source(None)
    );
}

#[test]
fn a_new_locked_loss_or_changed_target_returns_reload_without_writing() {
    let f = Fixture::new();
    fs::write(f.baseline(), "version=1\nprotected_paths=['old']").unwrap();
    let observed = f.load();
    let old = Restrictions::from_source(observed.get(SourceKind::Baseline));
    let target = Restrictions::from_source(observed.get(SourceKind::Project));
    let ack = Acknowledgement::new(Relaxation::between(&old, &target), target);
    let external = "version=1\nprotected_paths=['old','added']";
    fs::write(f.baseline(), external).unwrap();
    assert!(matches!(
        f.update(&observed, Some(&ack)).unwrap(),
        BaselineResult::Reload { .. }
    ));
    assert_eq!(fs::read_to_string(f.baseline()).unwrap(), external);
    let current = f.load();
    let target = Restrictions::from_source(current.get(SourceKind::Project));
    let ack = Acknowledgement::new(
        Relaxation::between(
            &Restrictions::from_source(current.get(SourceKind::Baseline)),
            &target,
        ),
        target,
    );
    fs::write(f.project(), "protected_paths=['new']").unwrap();
    assert!(matches!(
        f.update(&f.load(), Some(&ack)).unwrap(),
        BaselineResult::Reload { .. }
    ));
    assert_eq!(fs::read_to_string(f.baseline()).unwrap(), external);
    assert!(
        super::super::WriteEffects::try_lock(&Native, &f.repo().with_extension("lock"))
            .unwrap()
            .is_some()
    );
}

#[cfg(unix)]
#[test]
fn native_proposal_failure_keeps_pending_instead_of_declining() {
    let f = Fixture::new();
    for count in [0, 270] {
        let mut proposal = rule("directory");
        proposal.0.insert("executable".into(), json!(f.repository));
        proposal
            .0
            .insert("subcommands".into(), json!(vec!["v".repeat(4000); count]));
        assert!(matches!(f.store(&proposal), Err(UpdateError::Proposal(_))));
        assert!(!f.repo().exists());
    }
}

#[test]
fn oversized_json_proposals_finish_validation_before_headroom_declines() {
    let mut f = Fixture::new();
    let mut proposal = rule("oversized");
    proposal
        .0
        .insert("subcommands".into(), json!(vec!["v".repeat(4000); 270]));
    assert_eq!(
        f.store(&proposal).unwrap(),
        Stored::Declined(GrantDecline::NoRoom)
    );
    proposal.0.insert("executable".into(), json!("bare"));
    assert_eq!(
        f.store(&proposal).unwrap(),
        Stored::Declined(GrantDecline::Invalid)
    );
    f.redactor
        .add_known_value("oversized-rule-credential")
        .unwrap();
    proposal
        .0
        .insert("name".into(), json!("oversized-rule-credential"));
    assert_eq!(
        f.store(&proposal).unwrap(),
        Stored::Declined(GrantDecline::Credential)
    );
    assert!(!f.repo().exists());
}

#[test]
fn a_deleted_baseline_with_an_empty_target_stays_absent() {
    let f = Fixture::new();
    fs::write(f.baseline(), "version=1\nprotected_paths=['old']").unwrap();
    let observed = f.load();
    fs::remove_file(f.baseline()).unwrap();
    assert!(matches!(
        f.update(&observed, None).unwrap(),
        BaselineResult::Unchanged
    ));
    assert!(!f.baseline().exists());
    assert!(
        super::super::WriteEffects::try_lock(&Native, &f.repo().with_extension("lock"))
            .unwrap()
            .is_some()
    );
}

#[test]
fn a_stored_grant_is_compiled_from_the_next_checked_source_pass() {
    let f = Fixture::new();
    let mut proposed = rule("current");
    proposed.0.insert(
        "options".into(),
        json!({"allow":["--mode=a=b"], "deny":["--bad"]}),
    );
    assert!(matches!(f.store(&proposed).unwrap(), Stored::Stored));
    let loaded = f.load();
    let commands = loaded.commands().unwrap();
    assert_eq!(commands.allows().len(), 1);
    assert_eq!(commands.allows()[0].index, 0);
    assert!(commands.allows()[0].options.allowed("--mode").is_some());
    assert!(commands.allows()[0].options.denied("--bad"));
    // Storing alone publishes no runtime companion; a fresh checked load supplies authority.
    fs::write(f.repo(), "version=1").unwrap();
    assert!(f.load().commands().unwrap().allows().is_empty());
}
