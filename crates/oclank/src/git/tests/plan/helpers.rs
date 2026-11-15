//! Configured foreign helpers cannot replace a selected remote's otherwise permitted URL transport.

use std::os::unix::fs::PermissionsExt;

use super::*;

fn helper_fixture(selected: &str) -> Fixture {
    let fixture = Fixture::new(false);
    for name in ["origin", "Origin"] {
        fixture.set(
            &fixture.common.join("config"),
            &format!("remote.{name}.url"),
            "ssh://user@primary.invalid/repo",
        );
    }
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(&global, &format!("remote.{selected}.vcs"), "fixturehelper");
    fixture.set(&global, "protocol.fixturehelper.allow", "always");
    fs::create_dir(fixture.root.join("bin")).unwrap();
    let helper = fixture.root.join("bin/git-remote-fixturehelper");
    fs::write(
        &helper,
        format!(
            "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{}'\nexit 1\n",
            fixture.root.join("helper-ran").display()
        ),
    )
    .unwrap();
    fs::set_permissions(helper, fs::Permissions::from_mode(0o700)).unwrap();
    let ssh = fixture.root.join("ssh");
    fs::write(
        &ssh,
        format!(
            "#!/bin/sh\nprintf ran > '{}'\nexit 1\n",
            fixture.root.join("ssh-ran").display()
        ),
    )
    .unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o700)).unwrap();
    fixture
}

fn invoke(fixture: &Fixture, arguments: Vec<OsString>) -> Output {
    invoke_with_exec_path(
        &fixture.root,
        arguments,
        cfg!(target_os = "macos"),
        Some(&fixture.root.join("ssh")),
        Some(&fixture.root.join("bin")),
    )
}

#[test]
fn selected_vcs_settings_refuse_at_every_scope_for_plans_and_queries() {
    let mut accepted = Vec::new();
    for scope in [
        "local",
        "global",
        "system",
        "worktree",
        "repository-include",
        "command",
    ] {
        let (fixture, config) =
            automatic::scoped_config(scope, "remote.origin.vcs", "fixturehelper");
        let hooks = hooks(&fixture);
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
            match plan::arguments(
                &fixture.bound,
                &config,
                &operation,
                &hooks,
                FileRemotes::Forbidden,
            ) {
                Ok(_) => accepted.push((scope, "plan")),
                Err(error) => assert!(
                    matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remote.origin.vcs")
                ),
            }
        }
        for direction in [Direction::Fetch, Direction::Push] {
            match UrlQuery::new(&fixture.bound, &remote, direction, &config) {
                Ok(_) => accepted.push((scope, "query")),
                Err(error) => assert!(
                    matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remote.origin.vcs")
                ),
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "selected vcs settings accepted: {accepted:?}"
    );
}

#[test]
fn an_owned_helper_cannot_replace_a_selected_ssh_url_before_launch() {
    let fixture = helper_fixture("origin");
    let hooks = hooks(&fixture);
    let remote = RemoteName::new("origin").unwrap();
    let config = fixture.output();
    match UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config) {
        Ok(query) => {
            let urls = run(&fixture.root, query.arguments().unwrap()).stdout;
            assert_eq!(
                query
                    .parse(&urls, FileRemotes::Forbidden)
                    .unwrap()
                    .as_slice(),
                ["ssh://user@primary.invalid/repo"]
            );
        }
        Err(error) => assert!(
            matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remote.origin.vcs")
        ),
    }
    match plan::arguments(
        &fixture.bound,
        &config,
        &Operation::Fetch(&remote),
        &hooks,
        FileRemotes::Forbidden,
    ) {
        Ok(arguments) => {
            let output = invoke(&fixture, arguments);
            assert!(!output.status.success(), "{output:?}");
            let arguments = fs::read(fixture.root.join("helper-ran")).unwrap();
            assert!(
                arguments
                    .split(|byte| *byte == 0)
                    .any(|word| word == b"ssh://user@primary.invalid/repo")
            );
        }
        Err(error) => assert!(
            matches!(error, PlanError::Audit(AuditError::Key(key)) if key == "remote.origin.vcs")
        ),
    }
    assert!(
        !fixture.root.join("helper-ran").exists(),
        "selected foreign helper ran: {:?}",
        String::from_utf8_lossy(&fs::read(fixture.root.join("helper-ran")).unwrap())
    );
    assert!(!fixture.root.join("ssh-ran").exists());
}

#[test]
fn foreign_helper_selection_preserves_exact_remote_name_case() {
    let fixture = helper_fixture("Origin");
    let hooks = hooks(&fixture);
    let lower = RemoteName::new("origin").unwrap();
    let upper = RemoteName::new("Origin").unwrap();
    let config = fixture.output();
    let query = UrlQuery::new(&fixture.bound, &lower, Direction::Fetch, &config).unwrap();
    let urls = run(&fixture.root, query.arguments().unwrap()).stdout;
    assert_eq!(
        query
            .parse(&urls, FileRemotes::Forbidden)
            .unwrap()
            .as_slice(),
        ["ssh://user@primary.invalid/repo"]
    );
    let arguments = plan::arguments(
        &fixture.bound,
        &config,
        &Operation::Fetch(&lower),
        &hooks,
        FileRemotes::Forbidden,
    )
    .unwrap();
    let output = invoke(&fixture, arguments);
    assert!(!output.status.success(), "{output:?}");
    assert!(fixture.root.join("ssh-ran").is_file());
    assert!(!fixture.root.join("helper-ran").exists());
    assert!(
        matches!(UrlQuery::new(&fixture.bound, &upper, Direction::Fetch, &config), Err(PlanError::Audit(AuditError::Key(key))) if key == "remote.Origin.vcs")
    );
    assert!(
        matches!(plan::arguments(&fixture.bound, &config, &Operation::Fetch(&upper), &hooks, FileRemotes::Forbidden), Err(PlanError::Audit(AuditError::Key(key))) if key == "remote.Origin.vcs")
    );
}
