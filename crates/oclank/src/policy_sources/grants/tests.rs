use super::*;
use crate::fixture::Scratch;
use oclank_core::permissions::builtin_policy;
use oclank_core::record::{
    ContentHash, GitDirectories, Header, SCHEMA, SandboxKind, Seq, SessionId,
};
use serde_json::json;
use std::{env, fs, path::PathBuf};

fn header(repository: &str, worktree: &str, git: Option<GitDirectories>) -> Record {
    Record {
        seq: Seq(1),
        at: "2026-11-10T00:00:00.000Z".to_owned(),
        redacted: false,
        body: RecordBody::Header(Header {
            schema: SCHEMA,
            session: SessionId::generate(),
            segment: 1,
            previous: None,
            first_seq: Seq(1),
            created_at: "2026-11-10T00:00:00.000Z".to_owned(),
            oclank: "0.1.0".to_owned(),
            repository: repository.to_owned(),
            worktree: worktree.to_owned(),
            git,
            branch: None,
            parent: None,
            title: None,
        }),
    }
}

struct Fixture {
    _scratch: Scratch,
    data: PathBuf,
    work: PathBuf,
    redactor: Redactor,
    sandbox: SandboxState,
}

impl Fixture {
    fn new() -> Self {
        let parent = env::var_os("OCLANK_TEST_TMPDIR").map_or_else(env::temp_dir, PathBuf::from);
        let scratch = Scratch::created_in(&parent, "grant-adapter");
        let canonical = fs::canonicalize(&scratch).unwrap();
        let data = canonical.join("data");
        let work = canonical.join("work");
        fs::create_dir(&data).unwrap();
        fs::create_dir(&work).unwrap();
        Self {
            _scratch: scratch,
            data,
            work,
            redactor: Redactor::new(),
            sandbox: SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        }
    }
    fn stores(&self) -> Stores<'_> {
        Stores {
            data: &self.data,
            redactor: &self.redactor,
            mode: PermissionMode::Ask,
            sandbox: &self.sandbox,
        }
    }
    fn records(&self) -> Vec<Record> {
        let path = self.work.to_str().unwrap();
        vec![header(path, path, None)]
    }
    fn rules(&self) -> PathBuf {
        self.data.join("rules").join(format!(
            "{}.toml",
            ContentHash::of(self.work.to_str().unwrap().as_bytes()).as_str()
        ))
    }
    fn policy(&self, exclusions: SecretExclusions) -> Record {
        let mut policy = builtin_policy(PermissionMode::Ask, self.sandbox.clone());
        policy.secret_exclusions = Some(exclusions);
        policy.validate_size().unwrap();
        Record {
            seq: Seq(2),
            at: "2026-11-10T00:00:00.000Z".into(),
            redacted: false,
            body: RecordBody::Policy(policy),
        }
    }
}

fn rule(executable: &str) -> Rule {
    Rule(
        json!({"name":"grant","executable":executable,"effect":"execute"})
            .as_object()
            .unwrap()
            .clone(),
    )
}

fn invalid() -> Rule {
    Rule(json!({"invalid":true}).as_object().unwrap().clone())
}

#[test]
fn plain_grants_use_the_recorded_repository_and_validate_sources_before_declines() {
    let f = Fixture::new();
    let records = f.records();
    let stores = f.stores();
    let selected = stores.for_session(&records, &records).unwrap();
    assert!(!f.rules().exists());
    assert_eq!(selected.store(&rule("./bin/*")).unwrap(), Stored::Stored);
    let original = fs::read(f.rules()).unwrap();
    fs::create_dir(f.work.join(".oclank")).unwrap();
    fs::write(f.work.join(".oclank/config.toml"), "max_mode='invalid'").unwrap();
    let error = selected.store(&invalid()).unwrap_err();
    assert!(matches!(
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<update::UpdateError>(),
        Some(update::UpdateError::Load(_))
    ));
    assert_eq!(fs::read(f.rules()).unwrap(), original);
    fs::remove_file(f.work.join(".oclank/config.toml")).unwrap();
    assert_eq!(
        selected.store(&invalid()).unwrap(),
        Stored::Declined(oclank_core::record::GrantDecline::Invalid)
    );
    assert_eq!(fs::read(f.rules()).unwrap(), original);
}

fn retained_exclusions(f: &Fixture) -> SecretExclusions {
    let patterns: Vec<_> = (0..40)
        .map(|index| format!("{index}{}", "x".repeat(4000)))
        .collect();
    SecretExclusions::from_source(patterns.iter().map(String::as_str), &f.redactor).unwrap()
}

fn write_current_exclusions(f: &Fixture) {
    let source: Vec<_> = (0..40)
        .map(|index| format!("source-{index}{}", "y".repeat(1500)))
        .collect();
    fs::create_dir(f.data.join("rules")).unwrap();
    fs::write(
        f.data.join("rules/global.toml"),
        format!(
            "version=1\nsecret_exclusions={}\n",
            serde_json::to_string(&source).unwrap()
        ),
    )
    .unwrap();
}

#[test]
fn latest_durable_root_exclusions_participate_in_the_effective_budget() {
    let f = Fixture::new();
    let held = retained_exclusions(&f);
    write_current_exclusions(&f);
    let mut records = f.records();
    records.push(f.policy(held.clone()));
    records.push(f.policy(SecretExclusions::default()));
    let stores = f.stores();
    assert_eq!(
        stores
            .for_session(&records, &records)
            .unwrap()
            .store(&rule("./bin/*"))
            .unwrap(),
        Stored::Stored
    );
    let original = fs::read(f.rules()).unwrap();
    records.push(f.policy(held));
    let error = stores
        .for_session(&records, &records)
        .unwrap()
        .store(&invalid())
        .unwrap_err();
    assert!(matches!(
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<update::UpdateError>(),
        Some(update::UpdateError::ExistingPolicy(_))
    ));
    assert_eq!(fs::read(f.rules()).unwrap(), original);
}

#[test]
fn failed_current_scope_selects_no_store_or_rules_file() {
    let f = Fixture::new();
    let records = f.records();
    fs::create_dir(f.work.join(".git")).unwrap();
    let Err(error) = f.stores().for_session(&records, &records) else {
        panic!("unusable marker selected sources")
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(
        error.get_ref().unwrap().downcast_ref::<ScopeFailure>(),
        Some(ScopeFailure::Mismatch)
    ));
    assert!(!f.data.join("rules").exists());
}

#[cfg(target_os = "linux")]
mod children {
    use super::*;
    use crate::policy_sources::{Collected, Scope};
    use oclank_core::permissions::SourceKind;

    fn child(f: &Fixture) -> (PathBuf, PathBuf, Vec<Record>) {
        fs::create_dir_all(f.work.join(".git/objects")).unwrap();
        fs::write(f.work.join(".git/HEAD"), "not read").unwrap();
        fs::write(f.work.join(".git/config"), "not evaluated").unwrap();
        let work = f.work.parent().unwrap().join("branch");
        let private = f.work.join(".git/worktrees/branch");
        fs::create_dir_all(&private).unwrap();
        fs::create_dir(&work).unwrap();
        fs::write(work.join(".git"), format!("gitdir: {}", private.display())).unwrap();
        fs::write(private.join("HEAD"), "not read").unwrap();
        fs::write(private.join("commondir"), "../..").unwrap();
        fs::write(
            private.join("gitdir"),
            work.join(".git").as_os_str().as_encoded_bytes(),
        )
        .unwrap();
        let records = vec![header(
            f.work.to_str().unwrap(),
            work.to_str().unwrap(),
            Some(
                GitDirectories::new(
                    private.to_str().unwrap().to_owned(),
                    f.work.join(".git").to_str().unwrap().to_owned(),
                )
                .unwrap(),
            ),
        )];
        (work, private, records)
    }

    #[test]
    fn child_worktree_selects_project_and_literal_classification_for_the_shared_file() {
        let f = Fixture::new();
        let (work, _, child) = child(&f);
        let root = f.records();
        fs::create_dir(f.work.join(".oclank")).unwrap();
        fs::write(f.work.join(".oclank/config.toml"), "max_mode='invalid'").unwrap();
        let stores = f.stores();
        let mut invalid_root = root.clone();
        let RecordBody::Header(first) = &mut invalid_root[0].body else {
            unreachable!()
        };
        first.worktree = f.work.join("missing-root").to_str().unwrap().to_owned();
        assert!(stores.for_session(&invalid_root, &child).is_err());
        assert!(!f.data.join("rules").exists());
        let selected = stores.for_session(&root, &child).unwrap();
        assert_eq!(selected.store(&rule("./bin/*")).unwrap(), Stored::Stored);
        let original = fs::read(f.rules()).unwrap();
        assert!(
            selected
                .store(&rule(work.join("missing-program").to_str().unwrap()))
                .is_err()
        );
        assert_eq!(fs::read(f.rules()).unwrap(), original);
        assert!(
            stores
                .for_session(&root, &root)
                .unwrap()
                .store(&invalid())
                .is_err()
        );
        let scope = Scope {
            repository: f.work.to_str().unwrap(),
            worktree: work.to_str().unwrap(),
        };
        let sources = Collected::read(&f.data, Some(&scope))
            .unwrap()
            .validate(Some(&scope), &f.redactor)
            .unwrap();
        assert_eq!(sources.get(SourceKind::Repository).unwrap().rules.len(), 1);
        assert!(
            !f.data
                .join("rules")
                .join(format!(
                    "{}.toml",
                    ContentHash::of(work.to_str().unwrap().as_bytes()).as_str()
                ))
                .exists()
        );
    }

    #[test]
    fn child_grants_use_root_exclusions_in_the_effective_budget() {
        let f = Fixture::new();
        let (_, _, mut child) = child(&f);
        let mut root = f.records();
        root.push(f.policy(retained_exclusions(&f)));
        child.push(f.policy(SecretExclusions::default()));
        write_current_exclusions(&f);
        let global = f.data.join("rules/global.toml");
        let original = fs::read(&global).unwrap();
        let stores = f.stores();
        let error = stores
            .for_session(&root, &child)
            .unwrap()
            .store(&invalid())
            .unwrap_err();
        assert!(matches!(
            error
                .get_ref()
                .unwrap()
                .downcast_ref::<update::UpdateError>(),
            Some(update::UpdateError::ExistingPolicy(_))
        ));
        assert_eq!(fs::read(global).unwrap(), original);
        assert!(!f.rules().exists());
    }
}

#[test]
fn sync_failure_stays_an_error_and_retry_stores_the_rule() {
    let f = Fixture::new();
    let records = f.records();
    let stores = f.stores();
    let selected = stores.for_session(&records, &records).unwrap();
    crate::store::faults::fail_sync_after(0);
    let error = selected.store(&rule("./bin/*")).unwrap_err();
    assert!(matches!(
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<update::UpdateError>(),
        Some(update::UpdateError::Transaction(_))
    ));
    assert!(!f.rules().exists());
    assert_eq!(selected.store(&rule("./bin/*")).unwrap(), Stored::Stored);
}

#[test]
fn independently_valid_incompatible_scopes_select_no_store() {
    let f = Fixture::new();
    let other = f.work.parent().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    let path = other.to_str().unwrap();
    let root = f.records();
    let child = [header(path, path, None)];
    assert!(ResumedScope::discover(&root, &f.data, &f.redactor).is_ok());
    assert!(ResumedScope::discover(&child, &f.data, &f.redactor).is_ok());
    let stores = f.stores();
    let Err(error) = stores.for_session(&root, &child) else {
        panic!("incompatible scopes selected a grant store")
    };
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(matches!(
        error.get_ref().unwrap().downcast_ref::<ScopeFailure>(),
        Some(ScopeFailure::Mismatch)
    ));
    assert!(!f.data.join("rules").exists());
}
