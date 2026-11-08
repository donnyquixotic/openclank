use super::super::super::PendingSnapshot;
use super::*;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn snapshot(
    scope: &BindingScope<'_>,
    binding: &RepositoryBinding,
    name: &str,
) -> TestResult<ProtectedBindingSnapshot> {
    Ok(PendingSnapshot::create_new(
        scope.lock.worktrees(),
        OsStr::new("pending"),
        serde_json::to_vec(binding)?,
    )?
    .sync_file()?
    .install_new(OsStr::new(name))?)
}

#[test]
fn asserted_association_installation_validates_original_snapshot_full_tuple_and_other_observations()
{
    for changed in [
        "object",
        "tuple",
        "name",
        "index",
        "other-absence",
        "other-present",
    ] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let outer = fixture.ordinary().unwrap();
        fixture.linked().unwrap();
        let discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        if changed == "other-present" {
            store(&lock, &outer).unwrap();
        }
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let index = scope.observations.iter().position(|observation| matches!(observation, Observation::Absent(directory) if directory.directory().recorded_path() == scope.binding.worktree())).unwrap();
        let expected = scope.binding.clone();
        let selected = if changed == "tuple" {
            let mut wire = serde_json::to_value(&expected).unwrap();
            wire["git"]["git_dir"] = serde_json::json!("/different");
            RepositoryBinding::decode(&serde_json::to_vec(&wire).unwrap()).unwrap()
        } else {
            expected.clone()
        };
        let name = if matches!(changed, "name" | "index") {
            "different.json".to_owned()
        } else {
            format!("{}.json", expected.worktree_key().as_str())
        };
        let snapshot = snapshot(&scope, &selected, &name).unwrap();
        if changed == "object" {
            let file = path(&lock, &expected);
            fs::rename(&file, file.with_extension("original")).unwrap();
            fs::copy(file.with_extension("original"), file).unwrap();
        } else if changed == "other-absence" {
            let appeared = RepositoryBinding::new(
                expected.repository().to_owned(),
                scope.discovery.invocation().recorded_path().to_owned(),
                expected.git().clone(),
            )
            .unwrap();
            store(&lock, &appeared).unwrap();
        } else if changed == "other-present" {
            let file = path(&lock, &outer);
            let mut bytes = fs::read(&file).unwrap();
            bytes.push(b'\n');
            fs::write(file, bytes).unwrap();
        }
        let result = scope.retain_created(
            if changed == "index" {
                usize::MAX
            } else {
                index
            },
            snapshot,
        );
        assert!(result.is_err(), "{changed}");
        assert!(!scope.established, "{changed}");
    }
}

#[test]
fn asserted_association_installation_preserves_native_sync_failure_and_repeats_reuse_durability() {
    let Some(fixture) = Fixture::new().unwrap() else {
        return;
    };
    let expected = fixture.ordinary().unwrap();
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let redactor = Redactor::new();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
    let prepared = scope.prepare_association(&assertion, &redactor).unwrap();
    let result = prepared.install_with(
        |scope| {
            assertion
                .require_current(scope, &redactor)
                .map_err(Into::into)
        },
        |scope| {
            assert!(scope.is_established()?);
            fs::set_permissions(
                fixture.scratch.join("data/bindings/lock"),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
            Err(ScopeError::Lock(BindingLockError::Io(
                io::Error::from_raw_os_error(13),
            )))
        },
    );
    assert!(
        matches!(result, Err(InstallationError::Scope(ScopeError::Lock(BindingLockError::Io(error)))) if error.raw_os_error() == Some(13))
    );
    let original = fs::metadata(path(&lock, &expected)).unwrap().ino();
    fs::set_permissions(
        fixture.scratch.join("data/bindings/lock"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    drop(lock);
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    assert!(scope.is_established().unwrap());
    assert!(
        scope
            .sync_with(StoredAssociation::sync_durable, |_| Err(
                BindingLockError::Io(io::Error::from_raw_os_error(5))
            ))
            .is_err()
    );
    let calls = Cell::new(0);
    scope
        .sync_with(
            |association| {
                calls.set(calls.get() + 1);
                association.sync_durable()
            },
            |lock| {
                calls.set(calls.get() + 1);
                lock.sync_durable()
            },
        )
        .unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(
        fs::metadata(path(&lock, &expected)).unwrap().ino(),
        original
    );
    assert_eq!(
        fs::read(path(&lock, &expected)).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}

#[test]
fn asserted_association_installation_keeps_all_original_evidence_through_durability() {
    for changed in ["object", "bytes", "other-absence", "outer-association"] {
        let Some(fixture) = Fixture::new().unwrap() else {
            return;
        };
        let outer = fixture.ordinary().unwrap();
        let expected = fixture.linked().unwrap();
        let discovery = fixture.discover("branch/deep").unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        store(&lock, &outer).unwrap();
        let redactor = Redactor::new();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let assertion = scope.assert_repository(&fixture.main, &redactor).unwrap();
        let prepared = scope.prepare_association(&assertion, &redactor).unwrap();
        let mut calls = 0;
        let result = prepared.install_with(
            |scope| {
                calls += 1;
                assertion.require_current(scope, &redactor)?;
                if calls == 2 {
                    if changed == "other-absence" {
                        let appeared = RepositoryBinding::new(
                            expected.repository().to_owned(),
                            scope.discovery.invocation().recorded_path().to_owned(),
                            expected.git().clone(),
                        )
                        .unwrap();
                        store(&lock, &appeared).unwrap();
                    } else {
                        let file = path(
                            &lock,
                            if changed == "outer-association" {
                                &outer
                            } else {
                                &expected
                            },
                        );
                        if changed == "object" {
                            fs::rename(&file, file.with_extension("original")).unwrap();
                            fs::copy(file.with_extension("original"), file).unwrap();
                        } else {
                            let mut bytes = fs::read(&file).unwrap();
                            bytes.push(b'\n');
                            fs::write(file, bytes).unwrap();
                        }
                    }
                }
                Ok(())
            },
            BindingScope::sync_durable,
        );
        assert!(
            matches!(result, Err(InstallationError::Scope(_))),
            "{changed}"
        );
        assert_eq!(calls, 2);
    }
}
