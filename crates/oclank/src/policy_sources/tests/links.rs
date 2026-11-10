//! Linked user files are ordinary inputs; linked managed and Project names are refused.

use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

#[test]
fn ordinary_modes_hardlinks_and_external_user_links_load() {
    let fixture = Fixture::new();
    fixture.populate();
    let paths = fixture.paths();
    for mode in [0o644, 0o664, 0o400] {
        for path in &paths {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
        assert!(Collected::read(&fixture.data, Some(&fixture.scope())).is_ok());
    }
    for path in &paths {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::hard_link(&paths[1], fixture.root.join("backup")).unwrap();
    assert!(Collected::read(&fixture.data, Some(&fixture.scope())).is_ok());
    fs::rename(&paths[0], fixture.root.join("global")).unwrap();
    symlink(fixture.root.join("global"), &paths[0]).unwrap();
    fs::rename(fixture.data.join("rules"), fixture.root.join("rules")).unwrap();
    symlink(fixture.root.join("rules"), fixture.data.join("rules")).unwrap();
    assert!(Collected::read(&fixture.data, Some(&fixture.scope())).is_ok());
}

#[test]
fn linked_user_sources_inside_reachable_roots_refuse_before_reading() {
    let fixture = Fixture::new();
    fixture.populate();
    let global = &fixture.paths()[0];
    for root in [&fixture.repository, &fixture.worktree] {
        fs::remove_file(global).unwrap();
        let target = Path::new(root).join("source.toml");
        fs::write(&target, "untrusted").unwrap();
        symlink(target, global).unwrap();
        let observed = Observed::default();
        assert!(matches!(
            Collected::with(&observed, &fixture.data, Some(&fixture.scope())),
            Err(ReadError {
                problem: ReadProblem::InsideWorktree,
                ..
            })
        ));
        assert!(observed.reads.borrow().is_empty());
    }
    fs::remove_dir_all(fixture.data.join("rules")).unwrap();
    let rules = Path::new(&fixture.worktree).join("rules");
    fs::create_dir(&rules).unwrap();
    symlink(&rules, fixture.data.join("rules")).unwrap();
    assert!(matches!(
        Collected::read(&fixture.data, Some(&fixture.scope())),
        Err(ReadError {
            problem: ReadProblem::InsideWorktree,
            ..
        })
    ));
}

#[test]
fn dangling_links_and_linked_managed_or_project_names_refuse() {
    let fixture = Fixture::new();
    fixture.populate();
    let paths = fixture.paths();
    for path in &paths {
        fs::remove_file(path).unwrap();
        symlink(fixture.root.join("missing"), path).unwrap();
        assert!(Collected::read(&fixture.data, Some(&fixture.scope())).is_err());
        fs::remove_file(path).unwrap();
        fs::write(path, "restored").unwrap();
    }
    let outside = fixture.root.join("outside");
    fs::write(&outside, "linked").unwrap();
    for path in &paths[1..] {
        fs::remove_file(path).unwrap();
        symlink(&outside, path).unwrap();
        assert!(matches!(
            Collected::read(&fixture.data, Some(&fixture.scope())),
            Err(ReadError {
                problem: ReadProblem::WrongKind,
                ..
            })
        ));
        fs::remove_file(path).unwrap();
        fs::write(path, "restored").unwrap();
    }
    fs::remove_dir_all(Path::new(&fixture.worktree).join(".oclank")).unwrap();
    let outside_dir = fixture.root.join("project");
    fs::create_dir(&outside_dir).unwrap();
    symlink(&outside_dir, Path::new(&fixture.worktree).join(".oclank")).unwrap();
    assert!(Collected::read(&fixture.data, Some(&fixture.scope())).is_err());
    fs::remove_dir_all(fixture.data.join("rules")).unwrap();
    symlink(fixture.root.join("missing"), fixture.data.join("rules")).unwrap();
    assert!(Collected::read(&fixture.data, None).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn fifo_sources_refuse_without_opening_the_body() {
    let fixture = Fixture::new();
    fixture.populate();
    let global = &fixture.paths()[0];
    fs::remove_file(global).unwrap();
    nix::unistd::mkfifo(global, nix::sys::stat::Mode::S_IRUSR).unwrap();
    let observed = Observed::default();
    assert!(Collected::with(&observed, &fixture.data, None).is_err());
    assert!(observed.reads.borrow().is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn native_fifo_acquisition_never_waits_for_a_writer() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let fixture = Fixture::new();
    let fifo = fixture.root.join("fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRUSR).unwrap();
    for follow in ["yes", "no"] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "policy_sources::tests::links::native_fifo_child"])
            .env("OPENCLANK_TEST_FIFO_PATH", &fifo)
            .env("OPENCLANK_TEST_FIFO_FOLLOW", follow)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "native FIFO refusal failed ({follow})");
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("native FIFO acquisition blocked ({follow})");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn native_fifo_child() {
    let Some(path) = std::env::var_os("OPENCLANK_TEST_FIFO_PATH") else {
        return;
    };
    let follow = std::env::var_os("OPENCLANK_TEST_FIFO_FOLLOW").unwrap() == "yes";
    assert!(native::Native.read(Path::new(&path), follow).is_err());
}
