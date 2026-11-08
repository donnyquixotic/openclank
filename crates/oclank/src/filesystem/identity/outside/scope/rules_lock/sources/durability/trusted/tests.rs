use super::*;
use crate::filesystem::identity::outside::OutsideError;
use crate::filesystem::identity::outside::private::PrivateError;
use crate::filesystem::identity::outside::scope::BindingScope;
use crate::filesystem::identity::outside::scope::rules_lock::RulesAccess;
use crate::filesystem::identity::outside::scope::rules_lock::sources::tests::{
    project, seed, source_path,
};
use crate::filesystem::identity::outside::scope::rules_lock::sources::{
    SourceKind, SourceSnapshotError,
};
use crate::filesystem::identity::outside::scope::tests::{Fixture, store};
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::MetadataExt as _;

fn fixture() -> Option<Fixture> {
    let fixture = Fixture::new().unwrap();
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(
            fixture.is_some(),
            "trusted sync requires the native private profile"
        );
    }
    fixture
}

const KINDS: [SourceKind; 3] = [
    SourceKind::Global,
    SourceKind::Repository,
    SourceKind::Baseline,
];

fn request_length(fixture: &Fixture) -> usize {
    fs::canonicalize(&fixture.scratch)
        .unwrap()
        .join("data/rules")
        .ancestors()
        .count()
}

#[test]
fn trusted_durability_preserves_present_and_absent_requests_in_original_order() {
    for present in [false, true] {
        let Some(fixture) = fixture() else { return };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        if present {
            seed(&mut rules).unwrap();
        }
        project(&binding, b"project").unwrap();
        let identities = KINDS.map(|kind| {
            fs::metadata(source_path(&fixture, &binding, kind))
                .ok()
                .map(|m| (m.dev(), m.ino()))
        });
        let parents: Vec<_> = fs::canonicalize(fixture.scratch.join("data/rules"))
            .unwrap()
            .ancestors()
            .map(std::path::Path::to_path_buf)
            .collect();
        let mut sources = rules.collect_sources().unwrap();
        let effects = RefCell::new(Vec::new());
        sources
            .sync_trusted_with(
                VerificationControl::unbounded(),
                |file| {
                    let m = file.metadata()?;
                    let index = identities
                        .iter()
                        .position(|identity| *identity == Some((m.dev(), m.ino())))
                        .unwrap();
                    effects.borrow_mut().push((Some(index), None));
                    file.sync_all()
                },
                |directory| {
                    effects
                        .borrow_mut()
                        .push((None, Some(directory.canonical_path().to_owned())));
                    Ok(())
                },
            )
            .unwrap();
        let expected: Vec<_> = (0..3)
            .flat_map(|index| {
                present
                    .then_some((Some(index), None))
                    .into_iter()
                    .chain(parents.iter().cloned().map(|path| (None, Some(path))))
            })
            .collect();
        assert_eq!(*effects.borrow(), expected);
        sources.contents().unwrap();
    }
}

#[test]
fn trusted_durability_stops_after_each_effect_if_any_present_or_absent_source_changes() {
    for present in [false, true] {
        let Some(count_fixture) = fixture() else {
            return;
        };
        let total = 3 * (request_length(&count_fixture) + usize::from(present));
        for stop in 1..=total {
            for kind in KINDS.into_iter().chain([SourceKind::Project]) {
                let Some(fixture) = fixture() else { return };
                let binding = fixture.ordinary().unwrap();
                let discovery = fixture.discover(".").unwrap();
                let lock = fixture.lock(&discovery).unwrap();
                store(&lock, &binding).unwrap();
                let mut scope = BindingScope::select(&lock, discovery).unwrap();
                let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
                if present {
                    seed(&mut rules).unwrap();
                }
                project(&binding, b"project").unwrap();
                let path = source_path(&fixture, &binding, kind);
                let mut sources = rules.collect_sources().unwrap();
                let effects = Cell::new(0);
                let changed = || -> io::Result<()> {
                    effects.set(effects.get() + 1);
                    if effects.get() == stop {
                        fs::write(&path, b"changed")?;
                    }
                    Ok(())
                };
                let result = sources.sync_trusted_with(
                    VerificationControl::unbounded(),
                    |_| changed(),
                    |_| changed().map_err(IdentityError::from),
                );
                match result.unwrap_err() {
                    SourcesError::Trusted { kind: actual, .. } => assert_eq!(actual, kind),
                    SourcesError::Project(_) => assert_eq!(kind, SourceKind::Project),
                    error => panic!("unexpected mutation failure: {error:?}"),
                }
                assert_eq!(effects.get(), stop);
                assert!(matches!(sources.recheck(), Err(SourcesError::Invalidated)));
            }
        }
    }
}

#[test]
fn trusted_durability_native_failure_wins_over_changed_project_and_invalidates() {
    let Some(count_fixture) = fixture() else {
        return;
    };
    let length = request_length(&count_fixture) + 1;
    for stop in 1..=3 * length {
        let Some(fixture) = fixture() else { return };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let effects = Cell::new(0);
        let fail = || -> io::Result<()> {
            effects.set(effects.get() + 1);
            if effects.get() == stop {
                project(&binding, b"changed").unwrap();
                return Err(io::Error::from_raw_os_error(5));
            }
            Ok(())
        };
        let result = sources.sync_trusted_with(
            VerificationControl::unbounded(),
            |_| fail(),
            |_| fail().map_err(IdentityError::from),
        );
        let SourcesError::Trusted { kind, source } = result.unwrap_err() else {
            panic!("missing trusted attribution")
        };
        assert_eq!(kind, KINDS[(stop - 1) / length]);
        let error = match source {
            SourceSnapshotError::File(PrivateFileError::Io(error))
            | SourceSnapshotError::Directory(PrivateError::Outside(OutsideError::Identity(
                IdentityError::Io(error),
            ))) => error,
            error => panic!("native failure was lost: {error:?}"),
        };
        assert_eq!(error.raw_os_error(), Some(5));
        assert_eq!(effects.get(), stop);
        project(&binding, b"project").unwrap();
        assert!(matches!(sources.contents(), Err(SourcesError::Invalidated)));
    }
}
