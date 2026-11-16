//! Actual Git output supplies the audit protocol, scopes and executable settings.

use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use super::*;
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::fixture::Scratch;
use crate::repository::Selection;

mod binding;
mod config;
#[cfg(target_os = "linux")]
mod environment;
mod http;
mod plan;
#[cfg(unix)]
mod provenance;
mod selectors;

pub(super) struct Fixture {
    pub(super) root: Scratch,
    pub(super) work: PathBuf,
    pub(super) private: PathBuf,
    pub(super) common: PathBuf,
    bound: BoundGit,
}

impl Fixture {
    pub(super) fn new(linked: bool) -> Self {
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
        let binding = if linked {
            // The audit tests own this tuple; linked bootstrap's separate backlink proof is Linux-only.
            Binding::Repository {
                repository: common.parent().unwrap().to_str().unwrap().to_owned(),
                worktree: work.to_str().unwrap().to_owned(),
                git: oclank_core::record::GitDirectories::new(
                    private.to_str().unwrap().to_owned(),
                    common.to_str().unwrap().to_owned(),
                )
                .unwrap(),
            }
        } else {
            let selected = RepositoryDiscovery::within_fixture(&work, &root).unwrap();
            Selection::Repository(selected).binding().unwrap()
        };
        let bound = BoundGit::open(&binding).unwrap();
        Self {
            root,
            work,
            private,
            common,
            bound,
        }
    }

    pub(super) fn set(&self, file: &Path, key: &str, value: &str) {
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
        let bytes = run(&self.root, self.bound.audit_arguments().unwrap()).stdout;
        #[cfg(target_os = "macos")]
        {
            // Component fixtures isolate vendor defaults and retain actual owned system-scope output.
            let mut arguments = self.bound.audit_arguments().unwrap();
            arguments.push("--system".into());
            let mut bytes = bytes;
            bytes.extend(run(&self.root, arguments).stdout);
            bytes
        }
        #[cfg(not(target_os = "macos"))]
        bytes
    }

    fn audit(&self) -> Result<(), AuditError> {
        self.audit_bytes(&self.output())
    }

    fn audit_bytes(&self, bytes: &[u8]) -> Result<(), AuditError> {
        let result = self.bound.audit_output(bytes);
        if matches!(&result, Err(AuditError::Malformed)) {
            writeln!(io::stderr().lock(), "{}", self.diagnostic(bytes)).unwrap();
        }
        result
    }

    fn diagnostic(&self, bytes: &[u8]) -> String {
        let version = run(&self.root, ["--version"]).stdout;
        let fields: Vec<_> = bytes[..bytes.len().min(8192)]
            .split(|byte| *byte == 0)
            .enumerate()
            .map(|(index, field)| {
                if index % 3 == 2 {
                    field
                        .split(|byte| *byte == b'\n')
                        .next()
                        .unwrap_or_default()
                } else {
                    field
                }
            })
            .collect();
        format!(
            "Git fixture framing: version={version:?} length={} scope/origin/key={fields:?}",
            bytes.len(),
        )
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
    run_environment(root, args, cfg!(target_os = "macos"))
}

fn run_environment(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    isolate_system: bool,
) -> Output {
    let output = invoke_environment(root, args, isolate_system, None);
    assert!(output.status.success(), "{output:?}");
    output
}

/// Keeps expected native failures observable without weakening successful-command assertions.
fn invoke_environment(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    isolate_system: bool,
    ssh: Option<&Path>,
) -> Output {
    invoke_with_exec_path(root, args, isolate_system, ssh, None)
}

/// Owned auxiliary transport programs make native protocol effects observable without networking.
fn invoke_with_exec_path(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    isolate_system: bool,
    ssh: Option<&Path>,
    exec_path: Option<&Path>,
) -> Output {
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let mut command = Command::new("git");
    command
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("home/.config"))
        .env("GIT_CONFIG_SYSTEM", root.join("system"))
        .stdout(fs::File::create(&stdout).unwrap())
        .stderr(fs::File::create(&stderr).unwrap());
    if isolate_system {
        command.env("GIT_CONFIG_NOSYSTEM", "1");
    }
    if let Some(ssh) = ssh {
        command.env("GIT_SSH", ssh).env("GIT_SSH_VARIANT", "ssh");
    }
    if let Some(exec_path) = exec_path {
        command.env("GIT_EXEC_PATH", exec_path);
    }
    let mut child = command.spawn().unwrap();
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
    Output {
        status,
        stdout: fs::read(stdout).unwrap(),
        stderr: fs::read(stderr).unwrap(),
    }
}
