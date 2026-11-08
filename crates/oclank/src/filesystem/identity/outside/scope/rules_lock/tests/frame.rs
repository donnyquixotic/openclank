use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::control::VerificationControl;
use crate::filesystem::identity::native::{
    fixture_local_opens as native_opens, fixture_local_queries as native_queries,
};
use crate::filesystem::identity::outside::OutsideError;
use crate::filesystem::identity::protection::{InvocationUser, ProtectionError};
use crate::filesystem::identity::{IdentityError, VerificationError};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

fn fixture() -> Result<Option<Fixture>, Box<dyn std::error::Error>> {
    let fixture = Fixture::new()?;
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(fixture.is_some());
    }
    Ok(fixture)
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

#[test]
fn rules_owner_checks_both_original_private_contexts_and_scope_in_one_frame() {
    for established in [false, true] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        if established {
            store(&lock, &binding).unwrap();
        }
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut selected = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
        let bytes = b"opaque lock bytes";
        fs::write(path(&fixture, &binding), bytes).unwrap();
        let counter = OpenCountScope::start().unwrap();
        selected.scope.recheck().unwrap();
        selected.directory.recheck().unwrap();
        selected.file.recheck().unwrap();
        selected.scope.recheck().unwrap();
        let cold = counter.finish_counts().unwrap();
        for _ in 0..2 {
            let counter = OpenCountScope::start().unwrap();
            selected.recheck().unwrap();
            let shared = counter.finish_counts().unwrap();
            assert_eq!(
                shared.directories,
                u64::try_from(18 * native_opens()).unwrap()
            );
            assert_eq!(shared.entries, if established { 7 } else { 5 });
            assert_eq!(
                cold.directories - shared.directories,
                u64::try_from(30 * native_opens()).unwrap()
            );
            assert_eq!(
                cold.entries - shared.entries,
                if established { 6 } else { 4 }
            );
        }
        assert_eq!(selected.file.file().stream_position().unwrap(), 0);
        assert_eq!(fs::read(path(&fixture, &binding)).unwrap(), bytes);
    }
}

#[test]
fn rules_namespace_requires_exact_original_parent_before_io_and_preserves_error_layers() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut selected = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let other = PrivateDirectory::open(lock.data(), OsStr::new("rules"), InvocationUser::capture())
        .unwrap();
    let counter = OpenCountScope::start().unwrap();
    assert!(matches!(
        other.verify_rules_lock(&selected.file, VerificationControl::unbounded()),
        Err(RulesLockError::File(PrivateFileError::Changed))
    ));
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
    selected
        .file
        .file()
        .set_permissions(fs::Permissions::from_mode(0o644))
        .unwrap();
    assert!(matches!(
        selected
            .directory
            .verify_rules_lock(&selected.file, VerificationControl::unbounded()),
        Err(RulesLockError::File(PrivateFileError::Private(
            PrivateError::Protection(ProtectionError::InsecureAccess,)
        )))
    ));
    selected
        .file
        .file()
        .set_permissions(fs::Permissions::from_mode(0o600))
        .unwrap();
    fs::set_permissions(
        selected.directory.outside().canonical_path(),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert!(matches!(
        selected
            .directory
            .verify_rules_lock(&selected.file, VerificationControl::unbounded()),
        Err(RulesLockError::Directory(PrivateError::Protection(
            ProtectionError::InsecureAccess
        )))
    ));
    fs::set_permissions(
        selected.directory.outside().canonical_path(),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    selected.directory = other;
    assert!(matches!(
        selected.recheck(),
        Err(RulesLockError::File(PrivateFileError::Changed))
    ));
}

#[test]
fn rules_namespace_controls_every_local_query_and_keeps_both_closing_sweeps() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let selected = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    let total = 8 * native_queries() + 4 + 7;
    for stop in 1..=total {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0);
        let result = selected.directory.verify_rules_lock(
            &selected.file,
            VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                queries.set(queries.get() + 1);
                if queries.get() == stop {
                    cancel.cancel();
                }
            }),
        );
        assert_eq!(
            verification_failure(&result.unwrap_err()),
            Some(VerificationError::Cancelled),
            "query {stop}"
        );
        assert_eq!(queries.get(), stop);
    }
    let counter = OpenCountScope::start().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        selected
            .directory
            .verify_rules_lock(
                &selected.file,
                VerificationControl::bounded(deadline(), &cancel)
            )
            .is_err()
    );
    assert_eq!(counter.finish_counts().unwrap().directory_upper_bound(), 0);
    let queries = Cell::new(0);
    selected
        .directory
        .verify_rules_lock(
            &selected.file,
            VerificationControl::with_query_hook(deadline(), &CancellationToken::new(), &|| {
                queries.set(queries.get() + 1);
            }),
        )
        .unwrap();
    assert_eq!(queries.get(), total);
}

const fn verification_failure(error: &RulesLockError) -> Option<VerificationError> {
    match error {
        RulesLockError::File(PrivateFileError::Identity(IdentityError::Verification(error))) => {
            Some(*error)
        }
        RulesLockError::Directory(error)
        | RulesLockError::File(PrivateFileError::Private(error)) => match error {
            PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(error)))
            | PrivateError::Protection(ProtectionError::Identity(IdentityError::Verification(
                error,
            ))) => Some(*error),
            _ => None,
        },
        _ => None,
    }
}

#[test]
fn rules_namespace_closing_and_native_failures_keep_their_original_error_layers() {
    for change in ["namespace", "missing"] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let binding = fixture.ordinary().unwrap();
        let discovery = fixture.discover(".").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let selected = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        let queries = Cell::new(0);
        let cancel = CancellationToken::new();
        let result = selected.directory.verify_rules_lock(
            &selected.file,
            VerificationControl::with_query_hook(deadline(), &cancel, &|| {
                queries.set(queries.get() + 1);
                match (change, queries.get()) {
                    ("namespace", query) if query == 4 * native_queries() + 9 => {
                        fs::set_permissions(
                            selected.directory.outside().canonical_path(),
                            fs::Permissions::from_mode(0o755),
                        )
                        .unwrap();
                    }
                    ("missing", query) if query == 4 * native_queries() + 2 => {
                        fs::remove_file(path(&fixture, &binding)).unwrap();
                    }
                    ("missing", query) if query == 4 * native_queries() + 3 => cancel.cancel(),
                    _ => {}
                }
            }),
        );
        if change == "namespace" {
            assert!(matches!(
                result,
                Err(RulesLockError::Directory(PrivateError::Protection(
                    ProtectionError::InsecureAccess,
                )))
            ));
        } else {
            assert!(matches!(
                result,
                Err(RulesLockError::File(PrivateFileError::Changed))
            ));
            assert_eq!(queries.get(), 4 * native_queries() + 3);
            assert!(cancel.is_cancelled());
        }
    }
}
