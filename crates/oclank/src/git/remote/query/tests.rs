//! Owned native fixtures exercise only fixed config and URL query components, without transport.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oclank_core::record::{Exit, Ownership};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::command::SearchPath;
use crate::filesystem::identity::DirectoryIdentity;
use crate::git::plan::input::RemoteName;
use crate::git::tests::Fixture;
use crate::repository::Binding;

mod native;
mod ownership;

struct Owned {
    fixture: Fixture,
    binding: Binding,
    search: SearchPath,
    snapshot: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    hooks: Arc<DirectoryIdentity>,
    remote: RemoteName,
}

impl Owned {
    fn new(linked: bool) -> Self {
        let fixture = Fixture::new(linked);
        fixture.set(
            &fixture.common.join("config"),
            "remote.origin.url",
            "https://git.example.invalid/repository",
        );
        let binding = crate::git::remote::tests::binding(&fixture);
        let bin = fixture.root.join("bin");
        fs::create_dir(&bin).unwrap();
        let path = std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
            .unwrap();
        let search = SearchPath::new(&fixture.work, Some(&path)).unwrap();
        let snapshot = vec![
            ("HOME".into(), fixture.root.join("home").into_os_string()),
            (
                "SSH_AUTH_SOCK".into(),
                fixture.root.join("agent").into_os_string(),
            ),
            ("GIT_NO_LAZY_FETCH".into(), "0".into()),
            ("GIT_CONFIG_SYSTEM".into(), "ambient-ignored".into()),
        ];
        let hooks = fixture.root.join("empty-hooks");
        fs::create_dir(&hooks).unwrap();
        let owned = Self {
            fixture,
            binding,
            search,
            snapshot,
            hooks: DirectoryIdentity::open(&hooks).unwrap(),
            remote: RemoteName::new("origin").unwrap(),
        };
        owned.git("export GIT_CONFIG_SYSTEM=\"$HOME/../system\"\nexec /usr/bin/git \"$@\"\n");
        owned
    }

    fn git(&self, source: &str) {
        let path = self.fixture.root.join("bin/git");
        fs::write(
            &path,
            format!("#!/bin/sh\nprintf x >> \"$HOME/invocations\"\n{source}"),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn plan(&self) -> RemotePlan<'_> {
        RemotePlan::new(
            &self.binding,
            &self.search,
            &self.snapshot,
            Operation::Fetch(&self.remote),
            Arc::clone(&self.hooks),
            Duration::from_secs(30),
        )
        .unwrap()
    }

    fn control(plan: &RemotePlan<'_>, words: &[&str]) {
        let query = Query::config(plan).unwrap();
        let status = Command::new(query.command.executable().lookup())
            .args(plan.bound.bound_arguments().unwrap())
            .args(words)
            .env_clear()
            .envs(query.environment.variables())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }
}

fn stop() -> Stop {
    Stop::new(
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(15),
    )
}

fn execute<'plan, 'inputs>(
    query: Query<'plan, 'inputs>,
    executable: &Path,
) -> NativeQuery<'plan, 'inputs> {
    query.run(executable, &stop(), || {}, |_, _| true).unwrap()
}

#[test]
fn fixed_git_query_environment_and_words_share_the_held_plan_without_ambient_overrides() {
    let owned = Owned::new(true);
    let plan = owned.plan();
    let query = Query::config(&plan).unwrap();
    let spec = query.specification().unwrap();
    assert_eq!(
        spec.argv[1..],
        plan.bound
            .audit_arguments()
            .unwrap()
            .iter()
            .map(|word| word.to_str().unwrap())
            .collect::<Vec<_>>()
    );
    assert_eq!(spec.timeout_ms, 10_000);
    assert!(spec.terminal == Terminal::Detached);
    assert_eq!(spec.environment["GIT_NO_LAZY_FETCH"], "1");
    assert_eq!(
        spec.environment["GIT_DIR"],
        owned.fixture.private.to_str().unwrap()
    );
    assert_eq!(
        spec.environment["GIT_WORK_TREE"],
        owned.fixture.work.to_str().unwrap()
    );
    assert_eq!(spec.environment["GIT_ASKPASS"], "");
    assert_eq!(spec.environment["SSH_ASKPASS_REQUIRE"], "never");
    assert!(!spec.environment.contains_key("GIT_CONFIG_SYSTEM"));
    assert!(
        !plan
            .environment
            .variables()
            .contains_key("GIT_NO_LAZY_FETCH")
    );
    assert_eq!(
        query.env_policy(),
        &ContentHash::of(&serde_json::to_vec(spec.environment.as_ref()).unwrap())
    );
    assert_ne!(query.env_policy(), plan.environment.hash());
}

#[test]
fn native_fixed_git_queries_keep_raw_output_private_and_reject_audited_programs() {
    crate::command::native_client_fixture("git-query-native");
}

#[test]
fn native_fixed_git_query_stop_and_loss_keep_their_process_accounts() {
    crate::command::native_client_fixture("git-query-stops");
}

#[test]
fn native_private_query_collection_requires_valid_reports_and_reaped_supervisors() {
    crate::command::native_client_fixture("git-query-release");
}

pub(crate) fn native(root: &Path, executable: &Path, case: &str) {
    match case {
        "git-query-native" => native::case(executable),
        "git-query-stops" => ownership::stops(executable),
        "git-query-release" => ownership::release(root, executable),
        _ => panic!("unknown native Git query fixture"),
    }
}
