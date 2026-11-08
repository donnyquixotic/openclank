use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::SourceKind;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use crate::filesystem::identity::protection::InvocationUser;
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;

fn fixture() -> Option<Fixture> {
    let selected = Fixture::new().unwrap();
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            selected.is_some(),
            "pending creation requires the native private profile"
        );
    }
    selected
}

#[test]
fn source_pending_creation_checks_every_source_before_and_after_native_creation() {
    for present in [false, true] {
        for cut in 1..=4 {
            for kind in [
                SourceKind::Global,
                SourceKind::Repository,
                SourceKind::Baseline,
                SourceKind::Project,
            ] {
                let Some(fixture) = fixture() else { return };
                let binding = fixture.ordinary().unwrap();
                let discovery = fixture.discover(".").unwrap();
                let lock = fixture.lock(&discovery).unwrap();
                store(&lock, &binding).unwrap();
                let mut scope = BindingScope::select(&lock, discovery).unwrap();
                let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
                if present {
                    seed(&mut rules).unwrap();
                }
                project(&binding, b"project").unwrap();
                let parent = Arc::clone(rules.namespace().unwrap());
                let mut sources = rules.collect_sources().unwrap();
                let calls = Cell::new(0);
                let result = PendingFile::create_for_sources(
                    &parent,
                    OsStr::new(".pending-cuts"),
                    |parent, pending| {
                        calls.set(calls.get() + 1);
                        assert_eq!(pending.is_some(), calls.get() >= 3);
                        if calls.get() == cut {
                            fs::write(source_path(&fixture, &binding, kind), b"changed").unwrap();
                        }
                        sources
                            .recheck_creation(parent, pending)
                            .map_err(ReplacementError::from)
                    },
                );
                match result.err().unwrap() {
                    ReplacementError::Sources(SourcesError::Trusted { kind: changed, .. }) => {
                        assert_eq!(changed, kind);
                    }
                    ReplacementError::Sources(SourcesError::Project(_)) => {
                        assert_eq!(kind, SourceKind::Project);
                    }
                    error => panic!("wrong source cause: {error:?}"),
                }
                assert_eq!(calls.get(), cut);
                let path = fixture.scratch.join("data/rules/.pending-cuts");
                assert_eq!(path.exists(), cut >= 3);
                if path.exists() {
                    assert_eq!(fs::metadata(path).unwrap().len(), 0);
                }
                assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
            }
        }
    }
}

#[test]
fn source_pending_guards_preserve_original_name_protection_and_materialization_phase() {
    for changed in 0..3 {
        let Some(fixture) = fixture() else { return };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        seed(&mut rules).unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let pending = sources
            .create_pending(OsStr::new(".pending-original"))
            .unwrap();
        let original = pending.checked();
        sources
            .recheck_preparation(Some(PendingVerification::Unmaterialized(original)))
            .unwrap();
        let path = fixture.scratch.join("data/rules/.pending-original");
        match changed {
            0 => fs::write(&path, b"unmaterialized bytes").unwrap(),
            1 => {
                fs::rename(&path, path.with_extension("retained")).unwrap();
                fs::write(&path, b"replacement").unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            2 => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
            _ => unreachable!(),
        }
        let unmaterialized =
            sources.recheck_preparation(Some(PendingVerification::Unmaterialized(original)));
        let error = if changed == 0 {
            unmaterialized.unwrap();
            sources
                .recheck_preparation(Some(PendingVerification::Materialized {
                    file: original,
                    bytes: b"proposed",
                }))
                .unwrap_err()
        } else {
            unmaterialized.unwrap_err()
        };
        assert!(matches!(error, SourcesError::Pending(_)));
        assert!(std::error::Error::source(&error).is_some());
        assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
    }
}

#[test]
fn source_pending_guards_refuse_reobserved_parent_before_any_native_queries() {
    for wrong_file in [false, true] {
        let Some(fixture) = fixture() else { return };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        let parent = Arc::clone(rules.namespace().unwrap());
        let foreign =
            PrivateDirectory::open(lock.data(), OsStr::new("rules"), InvocationUser::capture())
                .unwrap();
        let pending = PendingFile::create_new(&foreign, OsStr::new(".pending-foreign")).unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let count = OpenCountScope::start().unwrap();
        let result = if wrong_file {
            sources.recheck_creation(
                &parent,
                Some(PendingVerification::Unmaterialized(pending.checked())),
            )
        } else {
            sources.recheck_creation(&foreign, None)
        };
        assert!(matches!(result, Err(SourcesError::Pending(_))));
        assert_eq!(count.finish_counts().unwrap().directory_upper_bound(), 0);
        assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
    }
}
