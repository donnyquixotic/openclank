//! Missing-object and bundle fixtures expose transport that a selected-remote query cannot describe.

use super::*;

/// Emits actual scope/origin/key frames, including command-scope and repository-origin includes.
pub(super) fn scoped_config(scope: &str, key: &str, value: &str) -> (Fixture, Vec<u8>) {
    let fixture = Fixture::new(scope == "worktree");
    let common = fixture.common.join("config");
    fixture.set(&common, "remote.origin.url", "https://example.invalid/repo");
    if scope == "command" {
        let mut arguments = fixture.bound.bound_arguments().unwrap();
        arguments.extend(["-c".into(), format!("{key}={value}").into()]);
        arguments.extend(
            [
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
        return (fixture, config);
    }
    let path = match scope {
        "local" => common,
        "global" => fixture.root.join("home/.gitconfig"),
        "system" => fixture.root.join("system"),
        "worktree" => {
            fixture.set(&common, "extensions.worktreeConfig", "true");
            fixture.private.join("config.worktree")
        }
        "repository-include" => {
            let path = fixture.work.join("included");
            fixture.set(
                &fixture.root.join("home/.gitconfig"),
                "include.path",
                path.to_str().unwrap(),
            );
            path
        }
        _ => unreachable!(),
    };
    fixture.set(&path, key, value);
    let config = fixture.output();
    (fixture, config)
}

#[test]
fn implicit_transport_settings_refuse_at_every_scope_for_every_plan_and_query() {
    let mut accepted = Vec::new();
    for (key, value) in [
        ("extensions.partialClone", "origin"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.promisor", "false"),
        ("remote.origin.partialCloneFilter", "blob:none"),
        ("promisor.acceptFromServer", "all"),
        ("promisor.quiet", "false"),
        ("fetch.bundleURI", "/owned-fixture-bundle"),
        ("fetch.uriProtocols", "https"),
    ] {
        for scope in [
            "local",
            "global",
            "system",
            "worktree",
            "repository-include",
            "command",
        ] {
            let (fixture, config) = scoped_config(scope, key, value);
            let hooks = hooks(&fixture);
            let remote = RemoteName::new("origin").unwrap();
            let branch = BranchRef::new("refs/heads/main").unwrap();
            for operation in [
                Operation::Status,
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
                match plan::arguments(
                    &fixture.bound,
                    &config,
                    &operation,
                    &hooks,
                    FileRemotes::Forbidden,
                ) {
                    Ok(_) => accepted.push((key, scope, "plan")),
                    Err(error) => assert!(
                        matches!(error, PlanError::Audit(AuditError::Key(actual)) if actual.eq_ignore_ascii_case(key))
                    ),
                }
            }
            for direction in [Direction::Fetch, Direction::Push] {
                match UrlQuery::new(&fixture.bound, &remote, direction, &config) {
                    Ok(_) => accepted.push((key, scope, "query")),
                    Err(error) => assert!(
                        matches!(error, PlanError::Audit(AuditError::Key(actual)) if actual.eq_ignore_ascii_case(key))
                    ),
                }
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "implicit transport settings accepted: {accepted:?}"
    );
}

/// Removes a nonempty HEAD tree after clearing the index so status must read the missing tree.
fn missing_tree() -> Fixture {
    let fixture = Fixture::new(false);
    prepare_commit(&fixture);
    fs::write(fixture.work.join("tracked"), b"fixture\n").unwrap();
    run(
        &fixture.root,
        ["-C", fixture.work.to_str().unwrap(), "add", "tracked"],
    );
    run(
        &fixture.root,
        [
            "-C",
            fixture.work.to_str().unwrap(),
            "commit",
            "--quiet",
            "-m",
            "tree",
        ],
    );
    let oid = run(
        &fixture.root,
        [
            "-C",
            fixture.work.to_str().unwrap(),
            "rev-parse",
            "HEAD^{tree}",
        ],
    )
    .stdout;
    let oid = std::str::from_utf8(&oid).unwrap().trim();
    run(
        &fixture.root,
        ["-C", fixture.work.to_str().unwrap(), "read-tree", "--empty"],
    );
    fs::remove_file(
        fixture
            .common
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..]),
    )
    .unwrap();
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "ssh://user@host.invalid/repo",
    );
    fixture
}

#[test]
fn missing_tree_status_cannot_start_a_promisor_ssh_transport() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = missing_tree();
    let hooks = hooks(&fixture);
    let marker = fixture.root.join("ssh-ran");
    let ssh = fixture.root.join("ssh");
    fs::write(
        &ssh,
        format!("#!/bin/sh\nprintf ran > '{}'\nexit 1\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let arguments = plan::arguments(
        &fixture.bound,
        &fixture.output(),
        &Operation::Status,
        &hooks,
        FileRemotes::Forbidden,
    )
    .unwrap();
    let control = invoke_environment(
        &fixture.root,
        arguments,
        cfg!(target_os = "macos"),
        Some(&ssh),
    );
    assert!(!control.status.success(), "{control:?}");
    assert!(!marker.exists());
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.promisor",
        "true",
    );
    match plan::arguments(
        &fixture.bound,
        &fixture.output(),
        &Operation::Status,
        &hooks,
        FileRemotes::Forbidden,
    ) {
        Ok(arguments) => {
            let output = invoke_environment(
                &fixture.root,
                arguments,
                cfg!(target_os = "macos"),
                Some(&ssh),
            );
            assert!(!output.status.success(), "{output:?}");
        }
        Err(error) => assert!(
            matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remote.origin.promisor")
        ),
    }
    assert!(
        !marker.exists(),
        "promisor status started SSH: {:?}",
        fs::read(fixture.root.join("stderr")).unwrap()
    );
}

/// Observes packed or loose objects in fixtures that have no promisor remotes.
fn has_object(fixture: &Fixture, oid: &str) -> bool {
    let mut arguments = fixture.bound.bound_arguments().unwrap();
    arguments.extend(["cat-file", "-e", oid].map(OsString::from));
    invoke_environment(&fixture.root, arguments, cfg!(target_os = "macos"), None)
        .status
        .success()
}

#[test]
fn clone_only_bundle_and_creation_bookkeeping_settings_remain_accepted() {
    let fixture = Fixture::new(false);
    let hooks = hooks(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(&global, "transfer.bundleURI", "true");
    fixture.set(&global, "fetch.bundleCreationToken", "1");
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        "https://example.invalid/repo",
    );
    let config = fixture.output();
    plan::arguments(
        &fixture.bound,
        &config,
        &Operation::Status,
        &hooks,
        FileRemotes::Forbidden,
    )
    .unwrap();
    UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config).unwrap();
}

#[test]
fn an_unlisted_bundle_cannot_import_objects_before_the_selected_remote_fetch() {
    let selected = Fixture::new(false);
    prepare_commit(&selected);
    let extra = Fixture::new(false);
    prepare_commit(&extra);
    run(
        &extra.root,
        [
            "-C",
            extra.work.to_str().unwrap(),
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "bundle-only",
        ],
    );
    let oid = run(
        &extra.root,
        ["-C", extra.work.to_str().unwrap(), "rev-parse", "HEAD"],
    )
    .stdout;
    let oid = std::str::from_utf8(&oid).unwrap().trim();
    assert!(!has_object(&selected, oid));
    let fixture = Fixture::new(false);
    let hooks = hooks(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let bundle = fixture.root.join("extra.bundle");
    run(
        &extra.root,
        [
            "-C",
            extra.work.to_str().unwrap(),
            "bundle",
            "create",
            bundle.to_str().unwrap(),
            "--all",
        ],
    );
    assert!(!has_object(&fixture, oid));
    let config_file = fixture.common.join("config");
    fixture.set(
        &config_file,
        "remote.origin.url",
        selected.work.to_str().unwrap(),
    );
    fixture.set(
        &config_file,
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    );
    fixture.set(&config_file, "fetch.bundleURI", bundle.to_str().unwrap());
    let config = fixture.output();
    match UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config) {
        Ok(query) => {
            let output = run(&fixture.root, query.arguments().unwrap()).stdout;
            assert_eq!(
                query
                    .parse(&output, FileRemotes::UserRule)
                    .unwrap()
                    .as_slice(),
                [selected.work.to_str().unwrap()]
            );
        }
        Err(error) => assert!(
            matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "fetch.bundleuri")
        ),
    }
    match plan::arguments(
        &fixture.bound,
        &config,
        &Operation::Fetch(&remote),
        &hooks,
        FileRemotes::UserRule,
    ) {
        Ok(arguments) => {
            run(&fixture.root, arguments);
        }
        Err(error) => assert!(
            matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "fetch.bundleuri")
        ),
    }
    assert!(!has_object(&fixture, oid), "unlisted bundle imported {oid}");
    assert!(!fixture.common.join("refs/remotes/origin/main").exists());
}
