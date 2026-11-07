use super::super::tests::{outside_base, private_root};
use super::*;
use crate::filesystem::identity::native::{NativeDirectory, graph};
use crate::filesystem::identity::outside::{
    OutsideError,
    private_file::{PrivateFile, PrivateFileError},
};
use crate::fixture::Scratch;
use std::cell::Cell;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[test]
fn private_view_requires_both_original_private_owner_and_native_membership() {
    let scratch = Scratch::created("private-view-membership");
    let base = outside_base(&scratch).unwrap();
    let root = private_root(&base).unwrap();
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(root.is_some());
    }
    let Some(root) = root else {
        return;
    };
    let child = root
        .create_private_child(std::ffi::OsStr::new("child"))
        .unwrap();
    let result = child.verify(VerificationControl::unbounded(), |checked| {
        checked.native().require(&root.outside.native)?;
        checked.require(&root)
    });
    assert!(matches!(
        result,
        Err(PrivateError::Outside(OutsideError::Identity(
            IdentityError::Verification(VerificationError::MissingDependency)
        )))
    ));
    let file = PrivateFile::create_new(&root, std::ffi::OsStr::new("file")).unwrap();
    let queries = Cell::new(0);
    let result = child.verify(
        VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
            },
        ),
        |checked| {
            let before = queries.get();
            let result = file.recheck_within(checked);
            assert_eq!(queries.get(), before);
            result
        },
    );
    assert!(matches!(
        result,
        Err(PrivateFileError::Private(PrivateError::Outside(
            OutsideError::Identity(IdentityError::Verification(
                VerificationError::MissingDependency
            ))
        )))
    ));
    let queries = Cell::new(0);
    let result = child.verify(
        VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &CancellationToken::new(),
            &|| {
                queries.set(queries.get() + 1);
            },
        ),
        |checked| {
            let before = queries.get();
            let result = crate::filesystem::identity::outside::source_snapshot::frame::check_absent(
                &root,
                std::ffi::OsStr::new("missing"),
                checked,
            );
            assert_eq!(queries.get(), before);
            result
        },
    );
    assert!(matches!(
        result,
        Err(
            crate::filesystem::identity::outside::source_snapshot::SourceSnapshotError::Directory(
                PrivateError::Outside(OutsideError::Identity(IdentityError::Verification(
                    VerificationError::MissingDependency
                ))),
            )
        )
    ));
    let unrelated = NativeDirectory::open(&scratch).unwrap();
    let result = graph::verify(&unrelated, |native| {
        CheckedPrivateDirectory::new(&root, &native).require(&root)
    });
    assert!(matches!(
        result,
        Err(PrivateError::Outside(OutsideError::Identity(
            IdentityError::Verification(VerificationError::MissingDependency)
        )))
    ));
}

#[test]
fn source_absence_leaf_rejects_non_normal_names_before_lookup() {
    let scratch = Scratch::created("source-absence-leaf-names");
    let base = outside_base(&scratch).unwrap();
    let root = private_root(&base).unwrap();
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(root.is_some());
    }
    let Some(root) = root else { return };
    for name in [".", "..", "../missing", "/missing"] {
        let queries = Cell::new(0);
        let result = root.verify(
            VerificationControl::with_query_hook(
                Instant::now() + Duration::from_secs(10),
                &CancellationToken::new(),
                &|| {
                    queries.set(queries.get() + 1);
                },
            ),
            |checked| {
                let before = queries.get();
                let result =
                    crate::filesystem::identity::outside::source_snapshot::frame::check_absent(
                        &root,
                        std::ffi::OsStr::new(name),
                        checked,
                    );
                assert_eq!(queries.get(), before);
                result
            },
        );
        assert!(matches!(result, Err(crate::filesystem::identity::outside::source_snapshot::SourceSnapshotError::Directory(
            PrivateError::Outside(OutsideError::Identity(IdentityError::InvalidName)),
        ))));
    }
}
