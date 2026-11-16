//! Owned native queries prove matching preparation and rejection of changed closing evidence.

use std::ffi::OsStr;
use std::fs;
use std::process::Command;
use std::time::Instant;

use super::*;
use crate::git::plan::input::{BranchRef, RemoteName};
use crate::git::tests::Fixture;

pub(super) fn binding(fixture: &Fixture) -> Binding {
    Binding::Repository {
        repository: fixture.common.parent().unwrap().to_str().unwrap().into(),
        worktree: fixture.work.to_str().unwrap().into(),
        git: oclank_core::record::GitDirectories::new(
            fixture.private.to_str().unwrap().into(),
            fixture.common.to_str().unwrap().into(),
        )
        .unwrap(),
    }
}

fn inputs(
    fixture: &Fixture,
) -> (
    SearchPath,
    Vec<(OsString, OsString)>,
    Arc<DirectoryIdentity>,
) {
    let search = SearchPath::new(&fixture.work, Some(OsStr::new("/usr/bin:/bin"))).unwrap();
    let snapshot = vec![
        ("HOME".into(), fixture.root.join("home").into_os_string()),
        (
            "SSH_AUTH_SOCK".into(),
            fixture.root.join("agent").into_os_string(),
        ),
        ("GIT_DIR".into(), "ambient-ignored".into()),
        ("GIT_ASKPASS".into(), "ambient-ignored".into()),
    ];
    let hooks = fixture.root.join("empty-hooks");
    fs::create_dir(&hooks).unwrap();
    (search, snapshot, DirectoryIdentity::open(&hooks).unwrap())
}

fn configured(fixture: &Fixture) {
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "https://ordinary-user@git.example.invalid/repository",
    );
}

fn plan<'a>(
    binding: &'a Binding,
    remote: &'a RemoteName,
    search: &SearchPath,
    snapshot: &[(OsString, OsString)],
    hooks: Arc<DirectoryIdentity>,
) -> RemotePlan<'a> {
    RemotePlan::new(
        binding,
        search,
        snapshot,
        Operation::Fetch(remote),
        hooks,
        Duration::from_secs(30),
    )
    .unwrap()
}

fn observe<'plan, 'inputs>(plan: &'plan RemotePlan<'inputs>) -> Observation<'plan, 'inputs> {
    let config = query(plan, plan.bound.audit_arguments().unwrap());
    let direction = if matches!(plan.operation, Operation::Push { .. }) {
        Direction::Push
    } else {
        Direction::Fetch
    };
    let query_arguments = UrlQuery::new(
        &plan.bound,
        plan.operation.remote().unwrap(),
        direction,
        &config,
    )
    .unwrap()
    .arguments()
    .unwrap();
    Observation {
        plan,
        config,
        urls: query(plan, query_arguments),
    }
}

fn query(plan: &RemotePlan<'_>, arguments: Vec<OsString>) -> Vec<u8> {
    let home = std::path::Path::new(&plan.environment.variables()["HOME"]);
    let stdout = home.join("query-stdout");
    let stderr = home.join("query-stderr");
    let mut child = Command::new(plan.selected.executable().lookup())
        .args(arguments)
        .current_dir(plan.bound.worktree.recorded_path())
        .env_clear()
        .envs(plan.environment.variables())
        .env("GIT_CONFIG_SYSTEM", home.parent().unwrap().join("system"))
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
            panic!("native preparation query exceeded its deadline");
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(status.success(), "{}", fs::read_to_string(stderr).unwrap());
    fs::read(stdout).unwrap()
}

#[test]
fn native_observations_use_only_the_owned_system_configuration() {
    let fixture = Fixture::new(false);
    configured(&fixture);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let plan = plan(&binding, &remote, &search, &snapshot, hooks);
    assert!(
        !plan
            .environment
            .variables()
            .contains_key("GIT_CONFIG_SYSTEM")
    );
    let ordinary = observe(&plan).urls;
    let system = fixture.root.join("system");
    fixture.set(
        &system,
        "url.https://owned-system.example.invalid/.insteadOf",
        "https://ordinary-user@git.example.invalid/",
    );
    let rewritten = observe(&plan);
    assert_eq!(
        rewritten.urls,
        b"https://owned-system.example.invalid/repository\n"
    );
    let fields: Vec<_> = rewritten
        .config
        .strip_suffix(&[0])
        .unwrap()
        .split(|byte| *byte == 0)
        .collect();
    let system_origins: Vec<_> = fields
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|entry| entry[0] == b"system")
        .map(|entry| entry[1])
        .collect();
    assert_eq!(
        system_origins,
        [format!("file:{}", system.display()).as_bytes()]
    );
    fs::write(system, b"").unwrap();
    assert_eq!(observe(&plan).urls, ordinary);
}

#[test]
fn unchanged_owned_observations_preserve_native_facts_and_detached_environment() {
    for linked in [false, true] {
        let fixture = Fixture::new(linked);
        configured(&fixture);
        let binding = binding(&fixture);
        let (search, snapshot, hooks) = inputs(&fixture);
        let remote = RemoteName::new("origin").unwrap();
        let branch = BranchRef::new("refs/heads/main").unwrap();
        for operation in [
            Operation::Fetch(&remote),
            Operation::Pull {
                remote: &remote,
                branch: &branch,
            },
            Operation::Push {
                remote: &remote,
                local: &branch,
                destination: &branch,
            },
        ] {
            let plan = RemotePlan::new(
                &binding,
                &search,
                &snapshot,
                operation,
                Arc::clone(&hooks),
                Duration::from_secs(30),
            )
            .unwrap();
            let prepared = plan
                .prepare(observe(&plan), FileRemotes::Forbidden)
                .unwrap();
            assert_eq!(
                prepared.urls.as_slice(),
                &["https://ordinary-user@git.example.invalid/repository"]
            );
            let words = prepared.command.executable().argv().to_vec();
            let canonical = prepared.command.executable().canonical().to_owned();
            let ready = prepared
                .recheck(observe(&plan), FileRemotes::Forbidden)
                .unwrap();
            let spec = ready.specification().unwrap();
            assert_eq!(spec.argv.as_ref(), &words);
            assert_eq!(spec.lookup, plan.selected.executable().lookup());
            assert_eq!(ready.0.command.executable().canonical(), canonical);
            assert_eq!(spec.cwd, fixture.work.to_str().unwrap());
            assert!(
                spec.argv
                    .contains(&format!("--git-dir={}", fixture.private.display()))
            );
            assert!(
                spec.argv
                    .contains(&format!("--work-tree={}", fixture.work.display()))
            );
            assert!(spec.terminal == Terminal::Detached);
            assert_eq!(spec.timeout_ms, 30_000);
            assert_eq!(spec.environment.as_ref(), plan.environment.variables());
            assert_eq!(
                spec.environment["GIT_DIR"],
                fixture.private.to_str().unwrap()
            );
            assert_eq!(
                spec.environment["GIT_WORK_TREE"],
                fixture.work.to_str().unwrap()
            );
            assert_eq!(spec.environment["GIT_ASKPASS"], "");
            assert_eq!(spec.environment["GIT_TERMINAL_PROMPT"], "0");
            assert_eq!(spec.environment["SSH_ASKPASS_REQUIRE"], "never");
            assert_eq!(
                spec.environment["SSH_AUTH_SOCK"],
                fixture.root.join("agent").to_str().unwrap()
            );
            assert_eq!(
                plan.environment.hash(),
                &oclank_core::record::ContentHash::of(
                    &serde_json::to_vec(spec.environment.as_ref()).unwrap()
                )
            );
        }
    }
}

#[test]
fn an_identically_masked_userinfo_change_refuses_the_closing_observation() {
    let fixture = Fixture::new(true);
    configured(&fixture);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let plan = plan(&binding, &remote, &search, &snapshot, hooks);
    let prepared = plan
        .prepare(observe(&plan), FileRemotes::Forbidden)
        .unwrap();
    let config = fixture.common.join("config");
    let bytes = fs::read_to_string(&config).unwrap();
    fs::write(&config, bytes.replace("ordinary-user@", "another-user@")).unwrap();
    let changed = observe(&plan);
    assert_eq!(
        prepared.urls.as_slice()[0].split_once('@').unwrap().1,
        std::str::from_utf8(&changed.urls)
            .unwrap()
            .trim_end()
            .split_once('@')
            .unwrap()
            .1
    );
    assert!(matches!(
        prepared.recheck(changed, FileRemotes::Forbidden),
        Err(RemoteError::UrlsChanged)
    ));
}

#[test]
fn every_original_push_url_and_its_order_must_match() {
    for replacement in [
        "pushurl = https://second.example.invalid/repo\n\tpushurl = https://first.example.invalid/repo",
        "pushurl = https://first.example.invalid/repo",
        "pushurl = https://first.example.invalid/repo\n\tpushurl = https://changed.example.invalid/repo",
    ] {
        let fixture = Fixture::new(false);
        configured(&fixture);
        let config = fixture.common.join("config");
        fixture.set(
            &config,
            "remote.origin.pushurl",
            "https://first.example.invalid/repo",
        );
        fixture.set(
            &config,
            "remote.origin.pushurl",
            "https://second.example.invalid/repo",
        );
        let binding = binding(&fixture);
        let (search, snapshot, hooks) = inputs(&fixture);
        let remote = RemoteName::new("origin").unwrap();
        let branch = BranchRef::new("refs/heads/main").unwrap();
        let plan = RemotePlan::new(
            &binding,
            &search,
            &snapshot,
            Operation::Push {
                remote: &remote,
                local: &branch,
                destination: &branch,
            },
            hooks,
            Duration::from_secs(30),
        )
        .unwrap();
        let prepared = plan
            .prepare(observe(&plan), FileRemotes::Forbidden)
            .unwrap();
        assert_eq!(prepared.urls.as_slice().len(), 2);
        let bytes = fs::read_to_string(&config).unwrap();
        fs::write(&config, bytes.replace("pushurl = https://first.example.invalid/repo\n\tpushurl = https://second.example.invalid/repo", replacement)).unwrap();
        assert!(matches!(
            prepared.recheck(observe(&plan), FileRemotes::Forbidden),
            Err(RemoteError::UrlsChanged)
        ));
    }
}

#[test]
fn observations_from_another_plan_cannot_replace_held_inputs() {
    let fixture = Fixture::new(false);
    configured(&fixture);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let initial = plan(&binding, &remote, &search, &snapshot, Arc::clone(&hooks));
    let other = plan(&binding, &remote, &search, &snapshot, hooks);
    assert!(matches!(
        initial.prepare(observe(&other), FileRemotes::Forbidden),
        Err(RemoteError::Observation)
    ));
    let prepared = initial
        .prepare(observe(&initial), FileRemotes::Forbidden)
        .unwrap();
    assert!(matches!(
        prepared.recheck(observe(&other), FileRemotes::Forbidden),
        Err(RemoteError::Observation)
    ));
}

#[test]
fn closing_audit_refuses_a_new_repository_selected_program() {
    let fixture = Fixture::new(false);
    configured(&fixture);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let plan = plan(&binding, &remote, &search, &snapshot, hooks);
    let prepared = plan
        .prepare(observe(&plan), FileRemotes::Forbidden)
        .unwrap();
    let mut closing = observe(&plan);
    fixture.set(
        &fixture.common.join("config"),
        "core.fsmonitor",
        "must-not-run",
    );
    closing.config = query(&plan, plan.bound.audit_arguments().unwrap());
    assert!(
        matches!(prepared.recheck(closing, FileRemotes::Forbidden), Err(RemoteError::Plan(PlanError::Audit(AuditError::Key(key)))) if key == "core.fsmonitor")
    );
}

#[test]
fn closing_checks_reject_a_retargeted_common_directory_or_replaced_root() {
    enum Change {
        Worktree,
        GitDirectory,
        CommonTarget,
    }
    for change in [Change::Worktree, Change::GitDirectory, Change::CommonTarget] {
        let fixture = Fixture::new(true);
        configured(&fixture);
        let binding = binding(&fixture);
        let (search, snapshot, hooks) = inputs(&fixture);
        let remote = RemoteName::new("origin").unwrap();
        let plan = plan(&binding, &remote, &search, &snapshot, hooks);
        let prepared = plan
            .prepare(observe(&plan), FileRemotes::Forbidden)
            .unwrap();
        let closing = observe(&plan);
        match change {
            Change::Worktree => {
                fs::rename(&fixture.work, fixture.root.join("old-worktree")).unwrap();
                fs::create_dir(&fixture.work).unwrap();
            }
            Change::GitDirectory => {
                fs::rename(&fixture.private, fixture.root.join("old-gitdir")).unwrap();
                fs::create_dir(&fixture.private).unwrap();
            }
            Change::CommonTarget => {
                fs::write(fixture.private.join("commondir"), b"../../../other\n").unwrap();
                fs::create_dir(fixture.root.join("other")).unwrap();
            }
        }
        assert!(prepared.recheck(closing, FileRemotes::Forbidden).is_err());
    }
}

#[test]
fn incomplete_query_bytes_refuse_and_unrelated_config_changes_preserve_preparation() {
    let fixture = Fixture::new(false);
    configured(&fixture);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let plan = plan(&binding, &remote, &search, &snapshot, hooks);
    let mut malformed = observe(&plan);
    assert_eq!(malformed.urls.pop(), Some(b'\n'));
    assert!(matches!(
        plan.prepare(malformed, FileRemotes::Forbidden),
        Err(RemoteError::Plan(PlanError::UrlOutput))
    ));
    let mut malformed = observe(&plan);
    assert_eq!(malformed.config.pop(), Some(0));
    assert!(matches!(
        plan.prepare(malformed, FileRemotes::Forbidden),
        Err(RemoteError::Plan(PlanError::Audit(AuditError::Malformed)))
    ));
    let prepared = plan
        .prepare(observe(&plan), FileRemotes::Forbidden)
        .unwrap();
    fixture.set(&fixture.common.join("config"), "color.ui", "always");
    let ready = prepared
        .recheck(observe(&plan), FileRemotes::Forbidden)
        .unwrap();
    assert!(ready.specification().is_ok());
}

#[test]
fn hooks_must_stay_empty_and_held_through_parameter_borrow() {
    for replace in [false, true] {
        let fixture = Fixture::new(false);
        configured(&fixture);
        let binding = binding(&fixture);
        let (search, snapshot, hooks) = inputs(&fixture);
        let remote = RemoteName::new("origin").unwrap();
        let plan = plan(&binding, &remote, &search, &snapshot, hooks);
        let prepared = plan
            .prepare(observe(&plan), FileRemotes::Forbidden)
            .unwrap();
        let ready = prepared
            .recheck(observe(&plan), FileRemotes::Forbidden)
            .unwrap();
        if replace {
            fs::rename(
                fixture.root.join("empty-hooks"),
                fixture.root.join("old-hooks"),
            )
            .unwrap();
            fs::create_dir(fixture.root.join("empty-hooks")).unwrap();
        } else {
            fs::write(fixture.root.join("empty-hooks/pre-push"), b"must-not-run").unwrap();
        }
        assert!(ready.specification().is_err());
    }
}

#[test]
fn closing_file_permission_and_exact_command_words_cannot_change() {
    let fixture = Fixture::new(false);
    configured(&fixture);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let plan = plan(&binding, &remote, &search, &snapshot, hooks);
    let prepared = plan.prepare(observe(&plan), FileRemotes::UserRule).unwrap();
    assert!(matches!(
        prepared.recheck(observe(&plan), FileRemotes::Forbidden),
        Err(RemoteError::CommandChanged)
    ));
}

#[test]
fn reads_and_invalid_timeouts_never_receive_remote_authentication_parameters() {
    let fixture = Fixture::new(false);
    let binding = binding(&fixture);
    let (search, snapshot, hooks) = inputs(&fixture);
    assert!(matches!(
        RemotePlan::new(
            &binding,
            &search,
            &snapshot,
            Operation::Status,
            Arc::clone(&hooks),
            Duration::from_secs(30)
        ),
        Err(RemoteError::Operation)
    ));
    let remote = RemoteName::new("origin").unwrap();
    for timeout in [Duration::ZERO, Duration::from_nanos(1), Duration::MAX] {
        assert!(matches!(
            RemotePlan::new(
                &binding,
                &search,
                &snapshot,
                Operation::Fetch(&remote),
                Arc::clone(&hooks),
                timeout
            ),
            Err(RemoteError::Timeout)
        ));
    }
}
