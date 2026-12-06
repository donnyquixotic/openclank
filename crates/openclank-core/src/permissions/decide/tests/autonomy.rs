//! The autonomy switches as the decisions see them, and the git forms that
//! name a program, which no rule lets run unasked.

use super::*;
use crate::permissions::Autonomy;

/// Every shell commands are read in.
const SHELLS: [Shell; 3] = [Shell::Posix, Shell::PowerShell, Shell::WindowsPowerShell];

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
fn the_push_switch_covers_options_written_before_origin_but_not_others() {
    let fixture = switched(&[Autonomy::PushOrigin]);
    for command in [
        "git push -u origin main",
        "git push --set-upstream origin feature",
        "git push --force origin main",
        "git push -uf origin main",
        "git push --force-with-lease origin +main:other",
        "git push --force-with-lease=main:abc --force-if-includes origin main",
        "git push --delete origin other",
    ] {
        assert_eq!(outside(&fixture, command), Allow, "{command}");
        for shell in SHELLS {
            for leaving in [false, true] {
                let verdict = fixture.verdict_in(shell, AskMode, command, leaving);
                assert_eq!(
                    verdict.decision, Allow,
                    "{shell:?}, leaving {leaving}: {command}"
                );
            }
        }
    }
    for command in [
        "git push -u upstream main",
        "git push --force https://example.com/other.git main",
        // An option that takes a value, or names where to push, isn't
        // read past.
        "git push --repo=elsewhere origin main",
        "git push -o ci.skip origin main",
        "git push --receive-pack=evil origin main",
        "git push --mirror origin",
        "git push -- origin main",
    ] {
        for shell in SHELLS {
            let verdict = fixture.verdict_in(shell, AskMode, command, false);
            assert_eq!(verdict.decision, Ask, "{shell:?}: {command}");
        }
    }
}

#[test]
fn deny_and_ask_rules_for_a_push_to_origin_cover_options_before_origin_too() {
    let denied = fixture("deny = [\"git push origin\"]\n", None);
    let asked = fixture(
        "ask = [\"git push origin\"]\nallow = [\"git push\"]\n",
        None,
    );

    for shell in SHELLS {
        let verdict = |fixture: &Fixture| {
            fixture.verdict_in(shell, AskMode, "git push -f origin main", false)
        };
        assert_eq!(verdict(&denied).decision, Deny, "{shell:?}");
        assert_eq!(verdict(&asked).decision, Ask, "{shell:?}");
    }
}

#[test]
fn in_powershell_a_rule_naming_gits_path_covers_options_before_origin_too() {
    let allowed = fixture("allow = [\"C:/Tools/git.exe push origin\"]\n", None);
    let denied = fixture(
        "deny = [\"C:/Tools/git.exe push origin\"]\nallow = [\"C:/Tools/git.exe push\"]\n",
        None,
    );
    let asked = fixture(
        "ask = [\"C:/Tools/git.exe push origin\"]\nallow = [\"C:/Tools/git.exe push\"]\n",
        None,
    );

    for shell in [Shell::PowerShell, Shell::WindowsPowerShell] {
        let verdict =
            |fixture: &Fixture, command| fixture.verdict_in(shell, AskMode, command, false);
        let forced = "C:/Tools/git.exe push -f origin main";
        assert_eq!(
            verdict(&allowed, "C:/Tools/git.exe push -u origin main").decision,
            Allow,
            "{shell:?}"
        );
        assert_eq!(verdict(&denied, forced).decision, Deny, "{shell:?}");
        assert_eq!(verdict(&asked, forced).decision, Ask, "{shell:?}");
    }
}

#[test]
fn the_push_switch_pushes_to_origin_alone_force_pushes_included() {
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
        "git push origin main -f",
        "git push origin +main",
        "git push origin main --force-with-lease",
        "git push origin main --force-if-includes --force-with-lease=main:abc",
    ] {
        assert_eq!(outside(&fixture, command), Allow, "{command}");
        assert_eq!(
            fixture.verdict(AskMode, command).decision,
            Allow,
            "{command}"
        );
    }
    for command in [
        "git push upstream main --force",
        "git push https://example.com/other.git +main",
    ] {
        assert_eq!(outside(&fixture, command), Ask, "{command}");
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
        // The shell expands each into `--upload-pack=CMD`.
        "git fetch \"${X:---upload-pack=CMD;}\" .",
        "git pull \"${X:---upload-pack=CMD;}\" .",
        "git fetch --upload-pac{k,k}=CMD .",
        "git fetch --upload-pac[k]=CMD .",
        "git fetch $REMOTE",
        // A line continuation joins `$` and `{…}` into one expansion.
        "git fetch \"$\\\n{X:---upload-pack=CMD;}\" .",
    ] {
        assert_eq!(outside(&fixture, command), Ask, "{command}");
        assert_eq!(
            fixture.verdict(AskMode, command).decision,
            Ask,
            "in ask mode: {command}"
        );
    }
    // Their everyday forms of the same subcommands still run.
    for command in [
        "git commit -s -m x",
        "git add -u",
        "git merge main",
        "git add 'src/*.rs'",
        "git commit -m '{a,b} $HOME'",
    ] {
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
fn a_mirror_push_asks_whatever_the_switch_or_your_rules_allow() {
    let switched = switched(&[Autonomy::PushOrigin]);
    let yours = fixture("allow = [\"git push\"]\n", None);
    for fixture in [&switched, &yours] {
        for command in [
            "git push origin --mirror",
            "git push origin --mirr",
            "git -C . push origin --mirror",
        ] {
            assert_eq!(outside(fixture, command), Ask, "{command}");
            assert_eq!(fixture.verdict(AskMode, command).decision, Ask, "{command}");
            assert_eq!(
                fixture.verdict(FullAuto, command).decision,
                Ask,
                "{command}"
            );
        }
        for shell in [Shell::PowerShell, Shell::WindowsPowerShell] {
            let verdict = fixture.verdict_in(shell, FullAuto, "git push origin --mirror", true);
            assert_eq!(verdict.decision, Ask, "{shell:?}");
        }
    }
    // Your own rule reaches as far as it says, force pushes included.
    assert_eq!(outside(&yours, "git push upstream main --force"), Allow);
    assert_eq!(
        outside(&yours, "git push origin main --force-with-lease"),
        Allow
    );
}
