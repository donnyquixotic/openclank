//! Actual Git output supplies the audit protocol, scopes and executable settings.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use super::*;
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::fixture::Scratch;
use crate::repository::Selection;

mod binding;
mod config;

struct Fixture {
    root: Scratch,
    work: PathBuf,
    private: PathBuf,
    common: PathBuf,
    bound: BoundGit,
}

impl Fixture {
    fn new(linked: bool) -> Self {
        let root = Scratch::created("git-audit");
        fs::create_dir(root.join("home")).unwrap();
        fs::write(root.join("system"), b"").unwrap();
        let repository = root.join("repository");
        run(
            &root,
            [
                OsStr::new("init"),
                OsStr::new("--quiet"),
                repository.as_os_str(),
            ],
        );
        let repository = fs::canonicalize(repository).unwrap();
        let common = repository.join(".git");
        let (work, private) = if linked {
            let work = root.join("branch");
            let private = common.join("worktrees/branch");
            fs::create_dir(&work).unwrap();
            let work = fs::canonicalize(work).unwrap();
            fs::create_dir_all(&private).unwrap();
            fs::write(private.join("HEAD"), b"ref: refs/heads/branch\n").unwrap();
            fs::write(private.join("commondir"), b"../..\n").unwrap();
            fs::write(
                private.join("gitdir"),
                format!("{}\n", work.join(".git").display()),
            )
            .unwrap();
            fs::write(
                work.join(".git"),
                format!("gitdir: {}\n", private.display()),
            )
            .unwrap();
            (work, private)
        } else {
            (repository, common.clone())
        };
        let selected = RepositoryDiscovery::within_fixture(&work, &root).unwrap();
        let binding = Selection::Repository(selected).binding().unwrap();
        let bound = BoundGit::open(&binding).unwrap();
        Self {
            root,
            work,
            private,
            common,
            bound,
        }
    }

    fn set(&self, file: &Path, key: &str, value: &str) {
        run(
            &self.root,
            [
                OsStr::new("config"),
                OsStr::new("--file"),
                file.as_os_str(),
                OsStr::new("--add"),
                OsStr::new(key),
                OsStr::new(value),
            ],
        );
    }

    fn output(&self) -> Vec<u8> {
        run(&self.root, self.bound.audit_arguments().unwrap()).stdout
    }

    fn audit(&self) -> Result<(), AuditError> {
        self.bound.audit_output(&self.output())
    }

    fn denied(&self, key: &str) {
        let error = self.audit().unwrap_err();
        assert!(
            matches!(&error, AuditError::Key(actual) if actual.eq_ignore_ascii_case(key)),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .to_ascii_lowercase()
                .contains(key.to_ascii_lowercase().as_str()),
            "{error}"
        );
        assert!(!self.root.join("marker").exists());
    }
}

/// File-backed output keeps even a failed child from filling a pipe before its finite reap.
fn run(root: &Path, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Output {
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let mut child = Command::new("git")
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("home/.config"))
        .env("GIT_CONFIG_SYSTEM", root.join("system"))
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("finite Git fixture command exceeded its deadline");
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let output = Output {
        status,
        stdout: fs::read(stdout).unwrap(),
        stderr: fs::read(stderr).unwrap(),
    };
    assert!(status.success(), "{output:?}");
    output
}
