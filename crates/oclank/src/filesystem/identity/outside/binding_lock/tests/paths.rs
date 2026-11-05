use std::os::unix::ffi::OsStringExt;
use std::process::Command;

use super::*;

#[test]
fn binding_lock_creates_missing_native_data_paths_beneath_shared_ancestors() {
    let fixture = Fixture::new().unwrap();
    if !fixture.supported().unwrap() {
        return;
    }
    let name = std::ffi::OsString::from_vec(b"native-\xff".to_vec());
    let data = fixture.scratch.join("data").join(name).join("missing");
    let held = BindingLock::acquire(
        &data,
        &fixture.repository,
        &fixture.worktree,
        InvocationUser::capture(),
    )
    .unwrap();
    assert_eq!(
        held.file.parent().outside().canonical_path(),
        data.join("bindings")
    );
    assert_eq!(fs::metadata(&data).unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        fs::metadata(fixture.scratch.join("data")).unwrap().mode() & 0o777,
        0o755
    );
    held.sync_durable().unwrap();
}

#[test]
fn binding_lock_refuses_namespaces_or_lock_targets_inside_either_root_before_lock_io() {
    for collision in ["data", "bindings", "worktrees", "lock"] {
        for root in ["repository", "worktree"] {
            let fixture = Fixture::new().unwrap();
            if !fixture.supported().unwrap() {
                return;
            }
            let path = match collision {
                "data" => fixture.scratch.join("data"),
                "bindings" => fixture.scratch.join("data/bindings"),
                "worktrees" => fixture.scratch.join("data/bindings/worktrees"),
                "lock" => fixture.lock_path(),
                _ => unreachable!(),
            };
            fs::create_dir_all(&path).unwrap();
            if collision != "data" {
                fs::set_permissions(
                    fixture.scratch.join("data/bindings"),
                    fs::Permissions::from_mode(0o700),
                )
                .unwrap();
            }
            let identity = DirectoryIdentity::open(&path).unwrap();
            let (repository, worktree) = if root == "repository" {
                (&identity, &fixture.worktree)
            } else {
                (&fixture.repository, &identity)
            };
            let called = Cell::new(false);
            assert!(
                BindingLock::acquire_with(
                    &fixture.scratch.join("data"),
                    repository,
                    worktree,
                    InvocationUser::capture(),
                    |_| {
                        called.set(true);
                        Ok(())
                    },
                )
                .is_err()
            );
            assert!(!called.get());
        }
    }
}

#[test]
fn binding_lock_serializes_two_processes_without_substitute_files() {
    const CHILD: &str = "OPENCLANK_BINDING_LOCK_TEST_CHILD";
    const BUSY: &str = "OPENCLANK_BINDING_LOCK_TEST_BUSY";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = Path::new(&root);
        let repository = DirectoryIdentity::open(&root.join("repository")).unwrap();
        let worktree = DirectoryIdentity::open(&root.join("worktree")).unwrap();
        let result = BindingLock::acquire(
            &root.join("data"),
            &repository,
            &worktree,
            InvocationUser::capture(),
        );
        if std::env::var_os(BUSY).is_some() {
            assert!(matches!(result, Err(BindingLockError::LockBusy)));
        } else {
            result.unwrap().sync_durable().unwrap();
        }
        return;
    }
    let fixture = Fixture::new().unwrap();
    if !fixture.supported().unwrap() {
        return;
    }
    let held = fixture.acquire().unwrap();
    let original = fs::metadata(fixture.lock_path()).unwrap().ino();
    let child = |busy| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "filesystem::identity::outside::binding_lock::tests::paths::binding_lock_serializes_two_processes_without_substitute_files"])
            .env(CHILD, fixture.scratch.as_ref()).env_remove(BUSY);
        if busy {
            command.env(BUSY, "1");
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("1 passed; 0 failed")
        );
    };
    child(true);
    drop(held);
    child(false);
    assert_eq!(fs::metadata(fixture.lock_path()).unwrap().ino(), original);
}
