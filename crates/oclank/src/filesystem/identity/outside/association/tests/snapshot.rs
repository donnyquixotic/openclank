use super::*;
use crate::filesystem::identity::outside::binding_file::protected::pending::PendingSnapshot;

#[test]
fn association_snapshot_retains_the_created_object_bytes_and_full_tuple() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let bytes = format!(" \n{}\n", serde_json::to_string(&fixture.binding).unwrap()).into_bytes();
    let pending_name = OsStr::new("pending");
    let pending =
        PendingSnapshot::create_new(fixture.lock.worktrees(), pending_name, bytes.clone()).unwrap();
    let pending_path = fixture
        .lock
        .worktrees()
        .outside()
        .canonical_path()
        .join(pending_name);
    let original = fs::metadata(&pending_path).unwrap().ino();
    let snapshot = pending
        .sync_file()
        .unwrap()
        .install_new(OsStr::new(&fixture.filename()))
        .unwrap();
    let mut selected =
        StoredAssociation::from_snapshot(&fixture.lock, &fixture.worktree, snapshot).unwrap();
    assert_eq!(selected.binding().unwrap(), &fixture.binding);
    selected.require_match(&fixture.binding).unwrap();
    selected.sync_durable().unwrap();
    selected.sync_durable().unwrap();
    assert_eq!(fs::metadata(fixture.path()).unwrap().ino(), original);
    assert_eq!(fs::read(fixture.path()).unwrap(), bytes);
    assert!(!pending_path.exists());
}

#[test]
fn association_snapshot_rejects_wrong_names_and_distinct_namespace_proofs() {
    for location in [
        "pending",
        "short-key",
        "case",
        "other-parent",
        "reopened-parent",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let expected = fixture.filename();
        let name = match location {
            "pending" => "pending".to_owned(),
            "short-key" => format!("{}.json", &expected[..16]),
            "case" => expected.to_uppercase(),
            _ => expected.clone(),
        };
        let parent = match location {
            "other-parent" => fixture
                .lock
                .worktrees()
                .create_private_child(OsStr::new("other"))
                .unwrap(),
            "reopened-parent" => PrivateDirectory::open(
                &super::super::super::OutsideDirectory::open_existing(
                    fixture
                        .lock
                        .worktrees()
                        .outside()
                        .canonical_path()
                        .parent()
                        .unwrap(),
                    &fixture.lock.worktrees().outside().repository,
                    &fixture.worktree,
                )
                .unwrap(),
                OsStr::new("worktrees"),
                InvocationUser::capture(),
            )
            .unwrap(),
            _ => Arc::clone(fixture.lock.worktrees()),
        };
        let file = PrivateFile::create_new(&parent, OsStr::new(&name)).unwrap();
        let bytes = serde_json::to_vec(&fixture.binding).unwrap();
        file.file().write_all(&bytes).unwrap();
        let snapshot = ProtectedBindingSnapshot::open(&parent, OsStr::new(&name)).unwrap();
        assert!(
            matches!(
                StoredAssociation::from_snapshot(&fixture.lock, &fixture.worktree, snapshot),
                Err(AssociationError::Snapshot(ProtectedSnapshotError::File(
                    PrivateFileError::Changed
                )))
            ),
            "{location}"
        );
        assert_eq!(
            fs::read(parent.outside().canonical_path().join(name)).unwrap(),
            bytes
        );
    }
}

#[test]
fn association_snapshot_rejects_original_evidence_changes_and_never_adopts_a_replacement() {
    for change in [
        "bytes",
        "object",
        "namespace",
        "lock-mode",
        "lock-name",
        "worktree-alias",
        "data-alias",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        fixture.seed().unwrap();
        let snapshot = ProtectedBindingSnapshot::open(
            fixture.lock.worktrees(),
            OsStr::new(&fixture.filename()),
        )
        .unwrap();
        fixture.invalidate(change).unwrap();
        assert!(
            StoredAssociation::from_snapshot(&fixture.lock, &fixture.worktree, snapshot).is_err(),
            "{change}"
        );
    }
}

#[test]
fn association_snapshot_requires_strict_schema_and_exact_worktree_before_exposing_a_tuple() {
    for malformed in [false, true] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let bytes = if malformed {
            b"{\"version\":2}".to_vec()
        } else {
            let mut changed = serde_json::to_value(&fixture.binding).unwrap();
            changed["worktree"] = serde_json::json!("/different");
            serde_json::to_vec(&changed).unwrap()
        };
        fixture.write(&fixture.filename(), &bytes).unwrap();
        let snapshot = ProtectedBindingSnapshot::open(
            fixture.lock.worktrees(),
            OsStr::new(&fixture.filename()),
        )
        .unwrap();
        let result = StoredAssociation::from_snapshot(&fixture.lock, &fixture.worktree, snapshot);
        if malformed {
            assert!(matches!(result, Err(AssociationError::Decode(_))));
        } else {
            assert!(matches!(result, Err(AssociationError::InvalidBinding)));
        }
        assert_eq!(fs::read(fixture.path()).unwrap(), bytes);
    }
}
