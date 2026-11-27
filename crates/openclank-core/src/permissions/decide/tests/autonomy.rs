//! The autonomy switches as the decisions see them, and the git forms that
//! name a program, which no rule lets run unasked.

use super::*;
use crate::permissions::Autonomy;

/// A fixture with no rules of its own and `switches` turned on.
fn switched(switches: &[Autonomy]) -> Fixture {
    let fixture = fixture("", None);
    for &switch in switches {
        fixture.files.switch(switch, true).unwrap();
    }
    fixture
}

/// The decision on `command` for a call that asks to leave the sandbox, in
/// full-auto.
fn outside(fixture: &Fixture, command: &str) -> Decision {
    fixture
        .verdict_in(Shell::Posix, FullAuto, command, true)
        .decision
}

#[test]
fn the_git_switch_runs_everyday_git_outside_the_sandbox_and_turning_it_off_asks_again() {
    let fixture = switched(&[Autonomy::Git]);
    for command in [
        "git add .",
        "git commit -m done",
        "git merge main",
        "git switch -c topic",
        "git checkout main",
        "git branch -d old",
        "git stash",
        "git fetch origin",
        "git pull --ff-only",
    ] {
        assert_eq!(outside(&fixture, command), Allow, "{command}");
    }
    let rules = fixture.files.load();
    assert!(rules.switched_on(Autonomy::Git, fixture.files.global().unwrap()));
    fixture.files.switch(Autonomy::Git, false).unwrap();
    assert_eq!(outside(&fixture, "git commit -m done"), Ask);
    let text = fs::read_to_string(fixture.files.global().unwrap()).unwrap();
    assert!(!text.contains("git commit"), "{text}");
}

#[test]
fn with_the_git_switch_on_origin_still_cant_be_repointed_unasked() {
    let fixture = switched(&[Autonomy::Git]);
    for command in [
        "git remote set-url origin https://example.com/other.git",
        "git remote add mine https://example.com/mine.git",
        "git config remote.origin.url https://example.com/other.git",
        "git push origin main",
    ] {
        assert_eq!(outside(&fixture, command), Ask, "{command}");
    }
}

#[test]
fn the_push_switch_pushes_to_origin_alone_and_force_stays_refused() {
    let fixture = switched(&[Autonomy::PushOrigin]);
    assert_eq!(outside(&fixture, "git push origin main"), Allow);
    assert_eq!(
        fixture.verdict(AskMode, "git push origin main").decision,
        Allow
    );
    for command in [
        "git push https://example.com/other.git main",
        "git push upstream main",
        "git push",
    ] {
        assert_eq!(outside(&fixture, command), Ask, "{command}");
    }
    for command in [
        "git push origin main --force",
        "git push -f origin main",
        "git push origin +main",
        "git push origin main --force-with-lease",
    ] {
        assert_eq!(outside(&fixture, command), Deny, "{command}");
    }
}

#[test]
fn a_git_part_that_names_a_program_asks_whatever_the_switches_allow() {
    let fixture = switched(&[Autonomy::Git, Autonomy::PushOrigin]);
    for command in [
        "git -c core.sshCommand=evil fetch origin",
        "git -c alias.x=!evil commit -m x",
        "git -c core.hooksPath=/tmp/hooks commit -m x",
        "git --config-env=core.fsmonitor=EVIL commit -m x",
        "git --exec-path=/tmp/bin commit -m x",
        "git --git-dir=/tmp/other.git commit -m x",
        "git --work-tree=/tmp commit -m x",
        "git fetch ext::sh",
        "git fetch fd::3",
        "git pull ext::sh main",
        "git fetch --upload-pack=evil origin",
        "git fetch --upload-pack evil origin",
        "git pull -u origin",
        "git push origin main --receive-pack=evil",
        "git push origin main --exec=evil",
        "git merge -s evil main",
        "git merge -sevil main",
        "git merge --strategy=evil main",
        "git pull --strategy evil origin",
        "GIT_SSH_COMMAND=evil git fetch origin",
    ] {
        assert_eq!(outside(&fixture, command), Ask, "{command}");
        assert_eq!(
            fixture.verdict(AskMode, command).decision,
            Ask,
            "in ask mode: {command}"
        );
    }
    // Their everyday forms of the same subcommands still run.
    for command in ["git commit -s -m x", "git add -u", "git merge main"] {
        assert_eq!(outside(&fixture, command), Allow, "{command}");
    }
}

#[test]
fn the_fetch_switch_writes_any_host_and_a_project_can_set_no_switch() {
    let any = switched(&[Autonomy::FetchAny]);
    let rules = any.files.load();
    assert!(rules.allows_fetch(crate::permissions::ANY_HOST));
    assert!(rules.problems().is_empty(), "{:?}", rules.problems());
    // A project's configuration adds no allow rule and no host.
    let project = fixture(
        "",
        Some("allow = [\"git add\", \"git commit\"]\nfetch = [\"*\"]\n"),
    );
    let rules = project.files.load();
    assert!(!rules.allows_fetch(crate::permissions::ANY_HOST));
    let problem = rules
        .problems()
        .first()
        .expect("the project's file is a problem");
    assert!(problem.contains("unknown field"), "{problem}");
    assert_eq!(
        project
            .verdict_in(Shell::Posix, FullAuto, "git commit -m x", true)
            .decision,
        Ask
    );
}
