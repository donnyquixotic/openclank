//! Structured arguments run only against owned local repositories and never contact a network.

use super::*;
use crate::git::plan::input::{BranchRef, RemoteName};
use crate::git::plan::transport::{Direction, FileRemotes, UrlQuery};
use crate::git::plan::{self, Class, Operation, PlanError};

mod automatic;
mod groups;
mod helpers;
mod legacy;
mod packfile;
mod transport;

#[test]
fn status_suppresses_a_real_post_index_change_hook() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(false);
    prepare_commit(&fixture);
    let hooks = hooks(&fixture);
    let tracked = fixture.work.join("tracked");
    fs::write(&tracked, b"fixture\n").unwrap();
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
            "tracked",
        ],
    );
    let marker = fixture.root.join("index-hook-ran");
    let hook = fixture.common.join("hooks/post-index-change");
    fs::write(
        &hook,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
    fs::File::open(&tracked)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(2))
        .unwrap();
    fixture.audit().unwrap();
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
    assert!(!marker.exists());
}

fn hooks(fixture: &Fixture) -> Arc<DirectoryIdentity> {
    let path = fixture.root.join("empty-hooks");
    fs::create_dir(&path).unwrap();
    DirectoryIdentity::open(&path).unwrap()
}

fn prepare_commit(fixture: &Fixture) {
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(&global, "user.name", "Fixture");
    fixture.set(&global, "user.email", "fixture@example.invalid");
    run(
        &fixture.root,
        [
            "-C",
            fixture.work.to_str().unwrap(),
            "symbolic-ref",
            "HEAD",
            "refs/heads/main",
        ],
    );
    run(
        &fixture.root,
        [
            "-C",
            fixture.work.to_str().unwrap(),
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "fixture",
        ],
    );
}

fn remote(fixture: &Fixture) -> (RemoteName, PathBuf) {
    let path = fixture.root.join("remote");
    run(
        &fixture.root,
        [
            OsStr::new("init"),
            OsStr::new("--bare"),
            OsStr::new("--quiet"),
            path.as_os_str(),
        ],
    );
    let config = fixture.common.join("config");
    fixture.set(&config, "remote.origin.url", path.to_str().unwrap());
    fixture.set(
        &config,
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    );
    (RemoteName::new("origin").unwrap(), path)
}

#[test]
fn operands_reject_flags_force_deletions_and_revision_expressions() {
    for value in [
        "",
        "-vf",
        "--force",
        "--mirror",
        "--delete",
        "../origin",
        "https://host/repo",
        "a.b",
        "a\nb",
    ] {
        assert!(RemoteName::new(value).is_err(), "{value:?}");
    }
    for value in [
        "",
        "HEAD",
        "+refs/heads/main",
        ":refs/heads/main",
        "refs/heads/main:refs/heads/other",
        "refs/heads/a^",
        "refs/heads/a..b",
        "refs/heads/a.lock",
        "refs/heads/.a",
        "refs/heads/a/",
        "refs/heads/a\nb",
    ] {
        assert!(BranchRef::new(value).is_err(), "{value:?}");
    }
    let fixture = Fixture::new(false);
    for value in [
        "refs/heads/main",
        "refs/heads/team/topic-1.2",
        "refs/heads/-operand",
    ] {
        let reference = BranchRef::new(value).unwrap();
        run(&fixture.root, ["check-ref-format", reference.as_str()]);
    }
}

#[test]
fn every_plan_is_explicitly_bound_after_pointer_replacement_and_classified() {
    let fixture = Fixture::new(true);
    let hooks = hooks(&fixture);
    let (remote, _) = remote(&fixture);
    let branch = BranchRef::new("refs/heads/main").unwrap();
    fs::write(fixture.work.join(".git"), b"gitdir: /missing\n").unwrap();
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
        let args = plan::arguments(
            &fixture.bound,
            &fixture.output(),
            &operation,
            &hooks,
            FileRemotes::Forbidden,
        )
        .unwrap();
        assert!(args.contains(&format!("--git-dir={}", fixture.private.display()).into()));
        assert!(args.contains(&format!("--work-tree={}", fixture.work.display()).into()));
        assert!(args.contains(&"submodule.recurse=false".into()));
        let class = operation.class();
        assert_eq!(
            class,
            if matches!(operation, Operation::Status) {
                Class::Read
            } else {
                Class::Privileged
            }
        );
        if class == Class::Privileged {
            for setting in [
                "protocol.allow=never",
                "protocol.https.allow=always",
                "protocol.ssh.allow=always",
                "protocol.file.allow=never",
                "remote.origin.mirror=false",
            ] {
                assert!(args.contains(&setting.into()), "{args:?}");
            }
        }
    }
    let args = plan::arguments(
        &fixture.bound,
        &fixture.output(),
        &Operation::Status,
        &hooks,
        FileRemotes::Forbidden,
    )
    .unwrap();
    run(&fixture.root, args);
}

#[test]
fn privileged_plans_refuse_nonempty_or_repository_controlled_hooks_directories() {
    let fixture = Fixture::new(false);
    let hooks = hooks(&fixture);
    let (remote, _) = remote(&fixture);
    fs::write(
        Path::new(hooks.recorded_path()).join("pre-push"),
        b"fixture",
    )
    .unwrap();
    assert!(matches!(
        plan::arguments(
            &fixture.bound,
            &fixture.output(),
            &Operation::Fetch(&remote),
            &hooks,
            FileRemotes::Forbidden
        ),
        Err(PlanError::Hooks)
    ));
    let inside = fixture.work.join("empty");
    fs::create_dir(&inside).unwrap();
    let inside = DirectoryIdentity::open(&inside).unwrap();
    assert!(matches!(
        plan::arguments(
            &fixture.bound,
            &fixture.output(),
            &Operation::Fetch(&remote),
            &inside,
            FileRemotes::Forbidden
        ),
        Err(PlanError::Hooks)
    ));
}

#[test]
fn fetch_and_pull_override_every_tag_pruning_scope_and_disable_recursion() {
    for scope in ["local", "global"] {
        let fixture = Fixture::new(false);
        prepare_commit(&fixture);
        let hooks = hooks(&fixture);
        let (remote, _) = remote(&fixture);
        run(
            &fixture.root,
            [
                "-C",
                fixture.work.to_str().unwrap(),
                "push",
                "origin",
                "refs/heads/main:refs/heads/main",
            ],
        );
        let config = if scope == "local" {
            fixture.common.join("config")
        } else {
            fixture.root.join("home/.gitconfig")
        };
        for key in [
            "fetch.prune",
            "fetch.pruneTags",
            "remote.origin.prune",
            "remote.origin.pruneTags",
        ] {
            fixture.set(&config, key, "true");
        }
        run(
            &fixture.root,
            ["-C", fixture.work.to_str().unwrap(), "tag", "local-only"],
        );
        fixture.audit().unwrap();
        for operation in [
            Operation::Fetch(&remote),
            Operation::Pull {
                remote: &remote,
                branch: &BranchRef::new("refs/heads/main").unwrap(),
            },
        ] {
            let args = plan::arguments(
                &fixture.bound,
                &fixture.output(),
                &operation,
                &hooks,
                FileRemotes::UserRule,
            )
            .unwrap();
            run(&fixture.root, &args);
            run(
                &fixture.root,
                [
                    "-C",
                    fixture.work.to_str().unwrap(),
                    "show-ref",
                    "--verify",
                    "refs/tags/local-only",
                ],
            );
            for value in [
                "fetch.prune=false",
                "fetch.pruneTags=false",
                "remote.origin.prune=false",
                "remote.origin.pruneTags=false",
                "--recurse-submodules=no",
            ] {
                assert!(args.contains(&value.into()));
            }
        }
    }
}

#[test]
fn native_file_transport_is_off_without_an_explicit_user_rule() {
    let source = Fixture::new(false);
    prepare_commit(&source);
    let fixture = Fixture::new(false);
    let hooks = hooks(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.url",
        source.work.to_str().unwrap(),
    );
    fixture.set(
        &fixture.common.join("config"),
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    );
    fixture.audit().unwrap();
    let arguments = plan::arguments(
        &fixture.bound,
        &fixture.output(),
        &Operation::Fetch(&remote),
        &hooks,
        FileRemotes::Forbidden,
    )
    .unwrap();
    let output = invoke_environment(&fixture.root, arguments, cfg!(target_os = "macos"), None);
    assert!(!output.status.success());
    assert!(
        std::str::from_utf8(&output.stderr)
            .unwrap()
            .contains("transport 'file' not allowed"),
        "{output:?}"
    );
    assert_eq!(
        fs::read(fixture.common.join("FETCH_HEAD")).unwrap(),
        [] as [u8; 0]
    );
    assert!(!fixture.common.join("refs/remotes/origin/main").exists());
}

#[test]
fn status_never_enters_a_populated_submodule_with_a_local_fsmonitor() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(false);
    prepare_commit(&fixture);
    let hooks = hooks(&fixture);
    let nested = fixture.work.join("nested");
    run(&fixture.root, ["init", "--quiet", nested.to_str().unwrap()]);
    run(
        &fixture.root,
        [
            "-C",
            nested.to_str().unwrap(),
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "nested",
        ],
    );
    let oid = run(
        &fixture.root,
        ["-C", nested.to_str().unwrap(), "rev-parse", "HEAD"],
    )
    .stdout;
    let oid = std::str::from_utf8(&oid).unwrap().trim();
    run(
        &fixture.root,
        [
            "-C",
            fixture.work.to_str().unwrap(),
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{oid},nested"),
        ],
    );
    let marker = fixture.root.join("nested-helper-ran");
    let helper = fixture.root.join("fsmonitor");
    fs::write(
        &helper,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.set(
        &nested.join(".git/config"),
        "core.fsmonitor",
        helper.to_str().unwrap(),
    );
    fixture.audit().unwrap();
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
    assert!(!marker.exists());
}

#[test]
fn push_names_one_nonforcing_branch_and_disables_hooks_and_tag_following() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(false);
    prepare_commit(&fixture);
    let hooks = hooks(&fixture);
    let (remote, destination) = remote(&fixture);
    let branch = BranchRef::new("refs/heads/main").unwrap();
    let marker = fixture.root.join("hook-ran");
    let hook = fixture.common.join("hooks/pre-push");
    fs::write(
        &hook,
        format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.set(
        &fixture.root.join("home/.gitconfig"),
        "push.followTags",
        "true",
    );
    run(
        &fixture.root,
        [
            "-C",
            fixture.work.to_str().unwrap(),
            "tag",
            "-a",
            "-m",
            "fixture",
            "local-only",
        ],
    );
    fixture.audit().unwrap();
    let query = UrlQuery::new(&fixture.bound, &remote, Direction::Push, &fixture.output()).unwrap();
    let urls = run(&fixture.root, query.arguments().unwrap()).stdout;
    assert!(query.parse(&urls, FileRemotes::Forbidden).is_err());
    query.parse(&urls, FileRemotes::UserRule).unwrap();
    let operation = Operation::Push {
        remote: &remote,
        local: &branch,
        destination: &branch,
    };
    run(
        &fixture.root,
        plan::arguments(
            &fixture.bound,
            &fixture.output(),
            &operation,
            &hooks,
            FileRemotes::UserRule,
        )
        .unwrap(),
    );
    assert!(!marker.exists());
    assert!(destination.join("refs/heads/main").is_file());
    assert!(!destination.join("refs/tags/local-only").exists());
}
