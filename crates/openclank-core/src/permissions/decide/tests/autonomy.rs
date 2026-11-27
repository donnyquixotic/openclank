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

#[test]
fn turning_a_switch_off_takes_out_every_entry_that_reads_as_its_rule() {
    let fixture = fixture(
        "# mine\nallow = [\"git  push origin\", \"cargo test\", \"git push origin\"]\n",
        None,
    );
    let global = fixture.files.global().unwrap().to_owned();
    assert!(
        fixture
            .files
            .load()
            .switched_on(Autonomy::PushOrigin, &global)
    );
    fixture.files.switch(Autonomy::PushOrigin, false).unwrap();
    let text = fs::read_to_string(&global).unwrap();
    assert!(!text.contains("push"), "{text}");
    assert!(
        text.contains("# mine") && text.contains("\"cargo test\""),
        "{text}"
    );
    assert!(
        !fixture
            .files
            .load()
            .switched_on(Autonomy::PushOrigin, &global)
    );
    assert_eq!(outside(&fixture, "git push origin main"), Ask);
}

#[test]
fn every_way_git_reads_a_guarded_option_asks_even_under_a_rule_that_allows_all_git() {
    let fixture = fixture("allow = [\"git\"]\n", None);
    for command in [
        "git -c core.sshCommand=evil fetch origin",
        "git -C . -c core.fsmonitor=./helper status",
        "git -C . --git-dir=/tmp/other.git status",
        "git --namespace x -c alias.x=!evil log",
        "git --config-env=core.fsmonitor=EVIL status",
        "git --exec-path=/tmp/bin status",
        "git --work-tree=/tmp status",
        "git fetch --upload-pa=./helper .",
        "git fetch --upl ./helper .",
        "git push origin main --rece=./helper",
        "git push origin main --exe=./helper",
        "git push --repo=ext::sh main",
        "git merge --strateg=evil main",
        "git fetch ext::sh",
        "git clone -u ./helper repo",
    ] {
        assert_eq!(outside(&fixture, command), Ask, "{command}");
    }
    // Text that only looks like an address, in a message, is no address.
    let switched = switched(&[Autonomy::Git]);
    assert_eq!(outside(&switched, "git commit -m Foo::bar"), Allow);
    assert_eq!(outside(&switched, "git commit -m 'Fix Foo::bar'"), Allow);
}

#[test]
fn an_abbreviated_force_push_is_refused_with_the_push_switch_on() {
    let fixture = switched(&[Autonomy::PushOrigin]);
    assert_eq!(outside(&fixture, "git push origin main --forc"), Deny);
    assert_eq!(
        outside(&fixture, "git push origin main --follow-tags"),
        Allow
    );
}

#[test]
fn bundled_options_addresses_with_an_equals_and_unknown_globals_ask_and_everyday_forms_run() {
    let switched = switched(&[Autonomy::Git, Autonomy::PushOrigin]);
    for command in [
        "git merge -qsreview main",
        "git fetch 'ext::/usr/bin/printf probe=1'",
        "git pull -qu origin",
    ] {
        assert_eq!(outside(&switched, command), Ask, "{command}");
    }
    for command in [
        "git merge -X ours main",
        "git push origin --delete old",
        "git push origin :old",
    ] {
        assert_eq!(outside(&switched, command), Allow, "{command}");
    }
    let all_git = fixture("allow = [\"git\"]\n", None);
    for command in [
        "git --attr-source HEAD -c core.fsmonitor=./helper status",
        "git --bare status",
    ] {
        assert_eq!(outside(&all_git, command), Ask, "{command}");
    }
    assert_eq!(outside(&all_git, "git -C . --no-pager log"), Allow);
}

#[test]
fn a_mirror_push_is_a_force_push_and_is_refused() {
    let switched = switched(&[Autonomy::PushOrigin]);
    for command in [
        "git push origin --mirror",
        "git push origin --mirr",
        "git --attr-source HEAD push --force origin main",
    ] {
        assert_eq!(outside(&switched, command), Deny, "{command}");
    }
}

/// A switched fixture whose repository's `origin/HEAD` names `main`.
fn with_default(switches: &[Autonomy]) -> Fixture {
    let fixture = switched(switches);
    let head = fixture
        .workspace
        .root()
        .join(".git/refs/remotes/origin/HEAD");
    fs::create_dir_all(head.parent().unwrap()).unwrap();
    fs::write(head, "ref: refs/remotes/origin/main\n").unwrap();
    let config =
        "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = https://example.com/repo.git\n";
    fs::write(fixture.workspace.root().join(".git/config"), config).unwrap();
    fixture
}

#[test]
fn a_push_by_lease_runs_under_the_switch_to_a_branch_it_names_and_asks_for_the_default() {
    let switched = with_default(&[Autonomy::PushOrigin]);
    for command in [
        "git push origin HEAD:refs/heads/feature --force-with-lease",
        "git push origin feature:refs/heads/feature --force-with-lease=feature:abc",
        "git push origin HEAD:refs/heads/feature/x --force-if-includes --force-with-lease",
        "git push origin HEAD:refs/heads/feature -u --force-with-lease",
    ] {
        assert_eq!(outside(&switched, command), Allow, "{command}");
    }
    for command in [
        "git push origin HEAD:refs/heads/main --force-with-lease",
        "git push origin HEAD:refs/heads/MAIN --force-with-lease",
        // The option before the remote misses the switch's prefix.
        "git push --force-with-lease origin HEAD:refs/heads/feature",
    ] {
        assert_eq!(outside(&switched, command), Ask, "{command}");
    }
    let without = with_default(&[]);
    let command = "git push origin HEAD:refs/heads/feature --force-with-lease";
    assert_eq!(outside(&without, command), Ask);
    assert_eq!(
        without.verdict(FullAuto, command).decision,
        Ask,
        "in full-auto too"
    );
}

#[test]
fn a_plain_force_push_is_refused_and_told_to_push_by_lease() {
    let switched = with_default(&[Autonomy::PushOrigin]);
    for command in [
        "git push --force origin feature",
        "git push -f origin feature",
        "git push origin +feature",
        "git push origin --mirror",
    ] {
        let verdict = switched.verdict_in(Shell::Posix, FullAuto, command, true);
        assert_eq!(verdict.decision, Deny, "{command}");
        assert!(
            verdict.reason.contains("--force-with-lease"),
            "{}",
            verdict.reason
        );
    }
}

#[test]
fn a_push_by_lease_whose_destination_isnt_named_outright_asks() {
    let switched = with_default(&[Autonomy::PushOrigin]);
    for command in [
        // Git chooses these destinations, through HEAD, `@`, a short name
        // or the configuration's push mapping.
        "git push origin feature --force-with-lease",
        "git push origin @ --force-with-lease",
        "git push origin HEAD --force-with-lease",
        "git push origin HEAD:heads/main --force-with-lease",
        "git push origin HEAD:main --force-with-lease",
        "git push origin 'refs/heads/*:refs/heads/*' --force-with-lease",
        "git push origin HEAD:refs/heads/feature --repo feature --all --force-with-lease",
        "git push origin HEAD:refs/heads/feature --force-with-lease --tags",
        "git push origin HEAD:refs/heads/feature --force-with-lease --{force,verbose}",
        "git push origin HEAD:refs/heads/${PWD:+main} --force-with-lease",
        "git -C nested push origin HEAD:refs/heads/release --force-with-lease",
        "cd nested && git push origin HEAD:refs/heads/release --force-with-lease",
    ] {
        assert_eq!(outside(&switched, command), Ask, "{command}");
    }
    // Inside the sandbox in full-auto, too, where an expansion is no
    // compound command.
    for command in [
        "git push origin HEAD:refs/heads/${PWD:+main} --force-with-lease",
        "git push origin HEAD:$BRANCH --force-with-lease",
        "cd nested && git push origin HEAD:refs/heads/release --force-with-lease",
    ] {
        assert_eq!(
            switched.verdict(FullAuto, command).decision,
            Ask,
            "{command}"
        );
    }
}

#[test]
fn a_projects_exclusion_lets_no_push_by_lease_past_its_guard() {
    let excluded = fixture("", Some("exclude = [\"origin\"]\n"));
    excluded.files.switch(Autonomy::PushOrigin, true).unwrap();
    let head = excluded
        .workspace
        .root()
        .join(".git/refs/remotes/origin/HEAD");
    fs::create_dir_all(head.parent().unwrap()).unwrap();
    fs::write(head, "ref: refs/remotes/origin/main\n").unwrap();
    for command in [
        "git push origin HEAD:refs/heads/main --force-with-lease",
        "git push origin HEAD:refs/heads/feature --force-with-lease --{force,verbose}",
    ] {
        assert_eq!(outside(&excluded, command), Ask, "{command}");
        assert_eq!(
            excluded.verdict(AskMode, command).decision,
            Ask,
            "{command}"
        );
    }
}

#[test]
fn in_powershell_too_a_push_by_lease_to_the_default_asks_and_plain_force_is_told_why() {
    let switched = with_default(&[Autonomy::PushOrigin]);
    let unicode = with_default(&[Autonomy::PushOrigin]);
    let head = unicode
        .workspace
        .root()
        .join(".git/refs/remotes/origin/HEAD");
    fs::write(head, "ref: refs/remotes/origin/MÄIN\n").unwrap();
    for shell in [Shell::PowerShell, Shell::WindowsPowerShell] {
        for command in [
            "git push origin HEAD --force-with-lease",
            "git push origin HEAD:refs/heads/Main --force-with-lease",
        ] {
            let verdict = switched.verdict_in(shell, FullAuto, command, true);
            assert_eq!(verdict.decision, Ask, "{shell:?} {command}");
        }
        let verdict = unicode.verdict_in(
            shell,
            FullAuto,
            "git push origin HEAD:refs/heads/MÄIN --force-with-lease",
            true,
        );
        assert_eq!(verdict.decision, Ask, "{shell:?} a non-ASCII default");
        let verdict = switched.verdict_in(shell, FullAuto, "git push --force origin feature", true);
        assert_eq!(verdict.decision, Deny);
        assert!(
            verdict.reason.contains("--force-with-lease"),
            "{}",
            verdict.reason
        );
    }
}
