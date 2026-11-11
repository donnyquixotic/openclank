use super::*;

#[test]
fn data_retention_needs_no_bindings_or_private_profile() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "repository::linux::tests::data::private_data_child",
        ])
        .env("OPENCLANK_DATA_MODE_CHILD", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn private_data_child() {
    use std::os::unix::fs::PermissionsExt;

    if std::env::var_os("OPENCLANK_DATA_MODE_CHILD").is_none() {
        return;
    }
    rustix::process::umask(rustix::fs::Mode::empty());
    let Some((scratch, reads)) = repository(&[("ordinary", b"readable")]) else {
        return;
    };
    let data = scratch.join("data");
    assert!(!data.join("bindings").exists());
    assert_eq!(
        fs::metadata(&data).unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::set_permissions(&data, fs::Permissions::from_mode(0o777)).unwrap();
    fs::write(data.join("bindings"), "ignored leftover").unwrap();
    let discovery = RepositoryDiscovery::within_fixture(&scratch.join("work"), &scratch).unwrap();
    let reach = observe(&discovery, &data).unwrap();
    let backend = RepositoryReads::new(reach, reads.worktree);
    assert_eq!(read(&backend, "ordinary").unwrap(), "     1\treadable\n");
    assert_eq!(
        fs::read_to_string(data.join("bindings")).unwrap(),
        "ignored leftover"
    );
    assert!(!data.join("rules").exists());
}

#[test]
fn a_tmpfs_data_root_keeps_supported_repository_tools_available() {
    use std::os::fd::AsFd;

    let parent = Path::new("/dev/shm");
    if !parent.is_dir() {
        return;
    }
    let filesystem = fs::File::open(parent).unwrap();
    if rustix::fs::fstatfs(filesystem.as_fd()).unwrap().f_type != 0x0102_1994 {
        return;
    }
    let Some((scratch, reads)) = repository(&[("ordinary", b"readable")]) else {
        return;
    };
    let data = Scratch::created_in(parent, "context-data-filesystem");
    let discovery = RepositoryDiscovery::within_fixture(&scratch.join("work"), &scratch).unwrap();
    let reach = observe(&discovery, &data).unwrap();
    assert_eq!(
        reach.context.origins().data().canonical_path(),
        data.as_ref()
    );
    let backend = RepositoryReads::new(reach, reads.worktree);
    assert_eq!(read(&backend, "ordinary").unwrap(), "     1\treadable\n");
    assert!(!data.join("bindings").exists());
}
