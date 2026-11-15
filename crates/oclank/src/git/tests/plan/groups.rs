//! A selected remote cannot expand into a configured group with unchecked member destinations.

use super::*;

/// Owned member repositories keep every native group transport inside the fixture.
struct Group {
    fixture: Fixture,
    sources: [Fixture; 2],
}

impl Group {
    fn new(scope: &str) -> Self {
        let fixture = Fixture::new(scope == "worktree");
        let sources = [Fixture::new(false), Fixture::new(false)];
        for source in &sources {
            prepare_commit(source);
        }
        let common = fixture.common.join("config");
        fixture.set(
            &common,
            "remote.origin.url",
            sources[0].work.to_str().unwrap(),
        );
        for (name, source) in ["secondary", "third"].into_iter().zip(&sources) {
            fixture.set(
                &common,
                &format!("remote.{name}.url"),
                source.work.to_str().unwrap(),
            );
            fixture.set(
                &common,
                &format!("remote.{name}.fetch"),
                &format!("+refs/heads/*:refs/remotes/{name}/*"),
            );
        }
        let selected = match scope {
            "local" => common,
            "global" => fixture.root.join("home/.gitconfig"),
            "system" => fixture.root.join("system"),
            "repository-include" => {
                let path = fixture.work.join("group-config");
                fixture.set(
                    &fixture.root.join("home/.gitconfig"),
                    "include.path",
                    path.to_str().unwrap(),
                );
                path
            }
            "worktree" => {
                fixture.set(&common, "extensions.worktreeConfig", "true");
                fixture.private.join("config.worktree")
            }
            _ => unreachable!(),
        };
        fixture.set(&selected, "remotes.origin", "secondary third");
        Self { fixture, sources }
    }

    fn updated(&self) -> Vec<&'static str> {
        ["secondary", "third"]
            .into_iter()
            .filter(|name| {
                self.fixture
                    .common
                    .join(format!("refs/remotes/{name}/main"))
                    .exists()
            })
            .collect()
    }
}

#[test]
fn matching_remote_groups_refuse_query_and_plan_at_every_scope_without_updating_refs() {
    let mut accepted = Vec::new();
    let mut changed_members = Vec::new();
    for scope in [
        "local",
        "global",
        "system",
        "worktree",
        "repository-include",
    ] {
        let group = Group::new(scope);
        let fixture = &group.fixture;
        let hooks = hooks(fixture);
        let remote = RemoteName::new("origin").unwrap();
        let branch = BranchRef::new("refs/heads/main").unwrap();
        let config = fixture.output();
        for (label, direction) in [
            ("fetch-query", Direction::Fetch),
            ("push-query", Direction::Push),
        ] {
            match UrlQuery::new(&fixture.bound, &remote, direction, &config) {
                Ok(query) => {
                    let output = run(&fixture.root, query.arguments().unwrap()).stdout;
                    let urls = query.parse(&output, FileRemotes::UserRule).unwrap();
                    assert_eq!(urls.as_slice(), [group.sources[0].work.to_str().unwrap()]);
                    accepted.push((scope, label));
                }
                Err(error) => assert!(
                    matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remotes.origin")
                ),
            }
        }
        for (label, operation) in [
            ("fetch", Operation::Fetch(&remote)),
            (
                "pull",
                Operation::Pull {
                    remote: &remote,
                    branch: &branch,
                },
            ),
            (
                "push",
                Operation::Push {
                    remote: &remote,
                    local: &branch,
                    destination: &branch,
                },
            ),
        ] {
            match plan::arguments(
                &fixture.bound,
                &config,
                &operation,
                &hooks,
                FileRemotes::UserRule,
            ) {
                Ok(args) => {
                    if label == "fetch" {
                        run(&fixture.root, args);
                    }
                    accepted.push((scope, label));
                }
                Err(error) => assert!(
                    matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remotes.origin")
                ),
            }
        }
        let updated = group.updated();
        if !updated.is_empty() {
            changed_members.push((scope, updated));
        }
    }
    assert!(
        changed_members.is_empty(),
        "group destinations updated: {changed_members:?}"
    );
    assert!(accepted.is_empty(), "remote groups accepted: {accepted:?}");
}

#[test]
fn command_scope_group_output_refuses_before_query_or_plan_arguments() {
    let fixture = Fixture::new(false);
    let hooks = hooks(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let mut arguments = fixture.bound.bound_arguments().unwrap();
    arguments.extend(
        [
            "-c",
            "remotes.origin=secondary third",
            "config",
            "--null",
            "--list",
            "--show-origin",
            "--show-scope",
            "--includes",
        ]
        .map(OsString::from),
    );
    let config = run(&fixture.root, arguments).stdout;
    assert!(
        config
            .windows(b"command\0command line:\0remotes.origin\n".len())
            .any(|part| part == b"command\0command line:\0remotes.origin\n")
    );
    assert!(
        matches!(UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config), Err(PlanError::Audit(AuditError::Key(key))) if key == "remotes.origin")
    );
    assert!(
        matches!(plan::arguments(&fixture.bound, &config, &Operation::Fetch(&remote), &hooks, FileRemotes::UserRule), Err(PlanError::Audit(AuditError::Key(key))) if key == "remotes.origin")
    );
}

#[test]
fn native_pull_with_an_explicit_ref_refuses_a_remote_group_before_fetching_members() {
    let group = Group::new("local");
    let fixture = &group.fixture;
    let mut arguments = fixture.bound.bound_arguments().unwrap();
    arguments.extend(
        [
            "-c",
            "protocol.file.allow=always",
            "pull",
            "--recurse-submodules=no",
            "--",
            "origin",
            "refs/heads/main",
        ]
        .map(OsString::from),
    );
    let output = invoke_environment(&fixture.root, arguments, cfg!(target_os = "macos"), None);
    assert!(!output.status.success());
    assert!(
        std::str::from_utf8(&output.stderr)
            .unwrap()
            .to_ascii_lowercase()
            .contains("group"),
        "{output:?}"
    );
    assert_eq!(group.updated(), [] as [&str; 0]);
}

#[test]
fn an_unrelated_group_does_not_block_a_named_remote_or_local_status() {
    let fixture = Fixture::new(false);
    let hooks = hooks(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "remotes.other",
        "secondary third",
    );
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "https://example.invalid/repo",
    );
    let config = fixture.output();
    UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config).unwrap();
    plan::arguments(
        &fixture.bound,
        &config,
        &Operation::Fetch(&remote),
        &hooks,
        FileRemotes::Forbidden,
    )
    .unwrap();
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "remotes.origin",
        "secondary third",
    );
    run(
        &fixture.root,
        plan::arguments(
            &fixture.bound,
            &fixture.output(),
            &Operation::Status,
            &hooks,
            FileRemotes::Forbidden,
        )
        .unwrap(),
    );
}
