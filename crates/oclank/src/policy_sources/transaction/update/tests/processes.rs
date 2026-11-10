//! Real grant merges must retain both processes' complete rules.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::*;

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn two_processes_keep_both_grants() {
    let f = Fixture::new();
    assert_eq!(f.store(&rule("initial")).unwrap(), Stored::Stored);
    let mut children = Vec::new();
    for token in ["first", "second"] {
        children.push(Running(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "policy_sources::transaction::update::tests::processes::grant_child",
                ])
                .env("OPENCLANK_GRANT_DATA", &f.data)
                .env("OPENCLANK_GRANT_REPOSITORY", &f.repository)
                .env("OPENCLANK_GRANT_WORKTREE", &f.worktree)
                .env("OPENCLANK_GRANT_NAME", token)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        ));
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while !["first", "second"]
        .iter()
        .all(|token| f.data.join(format!("ready-{token}")).exists())
    {
        assert!(Instant::now() < deadline, "grant readiness timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
    fs::write(f.data.join("go"), "").unwrap();
    for child in &mut children {
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert!(status.success(), "grant child failed");
                break;
            }
            assert!(Instant::now() < deadline, "grant merge timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let loaded = f.load();
    let rules = &loaded.get(SourceKind::Repository).unwrap().rules;
    assert_eq!(rules.len(), 3);
    for name in ["initial", "first", "second"] {
        assert_eq!(
            rules.iter().filter(|rule| rule.0["name"] == name).count(),
            1
        );
    }
}

#[test]
fn grant_child() {
    let Some(data) = std::env::var_os("OPENCLANK_GRANT_DATA") else {
        return;
    };
    let data = PathBuf::from(data);
    let repository = std::env::var("OPENCLANK_GRANT_REPOSITORY").unwrap();
    let worktree = std::env::var("OPENCLANK_GRANT_WORKTREE").unwrap();
    let name = std::env::var("OPENCLANK_GRANT_NAME").unwrap();
    fs::write(data.join(format!("ready-{name}")), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !data.join("go").exists() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let sandbox = SandboxState {
        available: false,
        kind: SandboxKind::None,
        reason: None,
    };
    let held = SecretExclusions::default();
    let budget = Budget {
        mode: PermissionMode::Ask,
        sandbox: &sandbox,
        held_exclusions: &held,
    };
    assert_eq!(
        store_rule(
            &data,
            &Scope {
                repository: &repository,
                worktree: &worktree
            },
            &rule(&name),
            &Redactor::new(),
            &budget
        )
        .unwrap(),
        Stored::Stored
    );
}
