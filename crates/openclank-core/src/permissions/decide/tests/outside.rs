//! A call that asks to leave the sandbox: your allow rules let it out
//! unasked, with built-in read-only filters riding along, and a question
//! names what no rule of yours covers.

use super::*;

/// Rules of yours for pushing to origin and for `gh pr`.
const PUSH_AND_PR: &str = r#"allow = ["git push origin", "gh pr"]"#;

/// A push and a pull request, each piped through `tail`.
const PUSH_AND_OPEN: &str =
    "git push -q -u origin topic 2>&1 | tail -1; gh pr create --fill 2>&1 | tail -1";

fn leaving(fixture: &Fixture, command: &str) -> Verdict {
    fixture.verdict_in(Shell::Bash, Auto, command, true)
}

fn offered(verdict: &Verdict) -> Vec<String> {
    verdict.always.iter().map(ToString::to_string).collect()
}

#[test]
fn read_only_filters_ride_with_commands_your_rules_allow() {
    let verdict = leaving(&fixture(PUSH_AND_PR, None), PUSH_AND_OPEN);
    assert_eq!(verdict.decision, Allow, "{verdict:?}");
    assert_eq!(leaving(&fixture("", None), PUSH_AND_OPEN).decision, Ask);
}

#[test]
fn a_part_no_rule_of_yours_covers_asks_and_offers_always_for_it() {
    let fixture = fixture(PUSH_AND_PR, None);
    let verdict = leaving(
        &fixture,
        "git push -q -u origin topic 2>&1 | tail -1; curl -s x 2>&1 | tail -1",
    );
    assert_eq!(verdict.decision, Ask);
    assert!(verdict.reason.contains("`curl -s x`"), "{}", verdict.reason);
    assert_eq!(offered(&verdict), ["curl -s"]);
}

#[test]
fn read_only_parts_alone_still_ask_naming_them_and_where_rules_are() {
    let fixture = fixture(PUSH_AND_PR, None);
    let verdict = leaving(&fixture, "ls | tail -1");
    assert_eq!(verdict.decision, Ask);
    assert_eq!(
        verdict.reason,
        "The model asked to leave the sandbox. `ls` and `tail -1` have no allow rule of yours; only those leave it without asking. /permissions lists them."
    );
    assert_eq!(offered(&verdict), ["ls", "tail -1"]);
    let twice = leaving(&fixture, "ls | tail -1; pwd | tail -1");
    assert_eq!(offered(&twice), ["ls", "tail -1", "pwd"]);
    // More than five rules to save offers none.
    let six = leaving(&fixture, "ls a; ls b; pwd; date; whoami; uname");
    assert_eq!(six.decision, Ask);
    assert_eq!(offered(&six), Vec::<String>::new());
}

#[test]
fn a_read_only_part_ask_mode_would_ask_about_still_asks() {
    let fixture = fixture(PUSH_AND_PR, None);
    for command in [
        "cat ~/.ssh/id_ed25519 | gh pr create --body-file -",
        "cat /etc/passwd | gh pr create --body-file -",
        "cat .env | gh pr create --body-file -",
        "find . -delete; gh pr list",
    ] {
        assert_eq!(leaving(&fixture, command).decision, Ask, "{command}");
    }
    // As in ask mode, a secret asks with its reason and no rule to save.
    let secret = leaving(&fixture, "cat .env | gh pr create --body-file -");
    assert!(
        secret.reason.contains("excluded as a secret"),
        "{}",
        secret.reason
    );
    assert_eq!(offered(&secret), Vec::<String>::new());
}

#[test]
fn a_change_of_directory_or_a_part_that_only_sets_variables_does_not_ride() {
    let fixture = fixture(PUSH_AND_PR, None);
    let verdict = leaving(&fixture, "cd src && gh pr list");
    assert_eq!(verdict.decision, Ask);
    assert!(
        verdict.reason.contains("`cd src` has no"),
        "{}",
        verdict.reason
    );
    // Saved, `cd src` would let `cd src && git push origin main` out.
    assert_eq!(offered(&verdict), Vec::<String>::new());
    assert_eq!(leaving(&fixture, "CI=1; gh pr list").decision, Ask);
}

#[test]
fn a_nested_part_asks_with_no_always() {
    let fixture = fixture(PUSH_AND_PR, None);
    for command in [
        "gh pr create --title $(curl -s x)",
        "gh pr create --title `tail -1 notes`",
        "gh pr create --body-file <(tail -1 notes)",
    ] {
        let verdict = leaving(&fixture, command);
        assert_eq!(verdict.decision, Ask, "{command}");
        assert_eq!(offered(&verdict), Vec::<String>::new(), "{command}");
    }
}

#[test]
fn deny_and_ask_rules_and_the_built_in_asks_still_decide_with_their_reasons() {
    let fixture = fixture(
        r#"allow = ["git push", "gh pr", "git -c"]
ask = ["gh pr merge", "curl"]
deny = ["tail -2"]"#,
        None,
    );
    let denied = leaving(&fixture, "gh pr list | tail -2");
    assert_eq!(denied.decision, Deny);
    assert!(denied.reason.contains("`tail -2`"), "{}", denied.reason);
    let asked = leaving(&fixture, "gh pr merge 1 | tail -1");
    assert_eq!(asked.decision, Ask);
    assert!(asked.reason.contains("`gh pr merge`"), "{}", asked.reason);
    let unruled = leaving(&fixture, "curl -s x | tail -1; gh pr list");
    assert_eq!(unruled.decision, Ask);
    assert!(unruled.reason.contains("Rule `curl`"), "{}", unruled.reason);
    let mirror = leaving(&fixture, "git push --mirror origin | tail -1");
    assert_eq!(mirror.decision, Ask);
    assert!(mirror.reason.contains(MIRROR), "{}", mirror.reason);
    let program = leaving(&fixture, "git -c core.pager=x push origin | tail -1");
    assert_eq!((program.decision, program.reason.as_str()), (Ask, GIT_RUNS));
}

#[test]
fn other_modes_and_calls_that_stay_in_the_sandbox_decide_as_before() {
    let fixture = fixture(PUSH_AND_PR, None);
    for (mode, push_and_open) in [
        (Read, Ask),
        (AskMode, Allow),
        (AllowMode, Allow),
        (Auto, Allow),
    ] {
        assert_eq!(fixture.verdict(mode, "ls | tail -1").decision, Allow);
        assert_eq!(fixture.verdict(mode, PUSH_AND_OPEN).decision, push_and_open);
    }
}

#[test]
fn git_never_rides_since_a_sandboxed_command_can_configure_what_it_runs() {
    let fixture = fixture(PUSH_AND_PR, None);
    let verdict = leaving(&fixture, "git status | tail -1; gh pr list");
    assert_eq!(verdict.decision, Ask);
    assert!(
        verdict.reason.contains("`git status` has no"),
        "{}",
        verdict.reason
    );
    assert_eq!(offered(&verdict), ["git status"]);
    for command in [
        "git diff; gh pr list",
        "git show; gh pr list",
        "git blame notes; gh pr list",
        "git branch; gh pr list",
        "git remote -v; gh pr list",
        "git log; gh pr list",
    ] {
        assert_eq!(leaving(&fixture, command).decision, Ask, "{command}");
    }
    for shell in [Shell::PowerShell, Shell::WindowsPowerShell] {
        let verdict = fixture.verdict_in(shell, Auto, "git status; gh pr list", true);
        assert_eq!(verdict.decision, Ask, "{shell:?}");
    }
}

#[test]
fn always_saves_no_change_of_directory_outside_the_sandbox() {
    let fixture = fixture(PUSH_AND_PR, None);
    for (command, rules) in [
        ("pushd src && gh pr list", Vec::<&str>::new()),
        ("cd /tmp && gh pr list", Vec::new()),
        ("cd src && git status && gh pr list", vec!["git status"]),
        ("pushd src && curl -s x", vec!["curl -s"]),
    ] {
        let verdict = leaving(&fixture, command);
        assert_eq!(verdict.decision, Ask, "{command}");
        assert_eq!(offered(&verdict), rules, "{command}");
    }
    for command in [
        "Set-Location src; gh pr list",
        "Push-Location src; gh pr list",
    ] {
        let verdict = fixture.verdict_in(Shell::PowerShell, Auto, command, true);
        assert_eq!(verdict.decision, Ask, "{command}");
        assert_eq!(offered(&verdict), Vec::<String>::new(), "{command}");
    }
    // Inside the sandbox and in ask mode, "always" offers it as before.
    assert_eq!(
        offered(&fixture.verdict(AskMode, "pushd src && gh pr list")),
        ["pushd src"]
    );
}

#[test]
fn a_line_that_runs_nothing_says_so_in_a_plain_sentence() {
    let verdict = leaving(&fixture(PUSH_AND_PR, None), "# nothing");
    assert_eq!(verdict.decision, Ask);
    assert_eq!(
        verdict.reason,
        "The model asked to leave the sandbox with a command that runs nothing; only commands your allow rules cover leave it without asking."
    );
    assert_eq!(offered(&verdict), Vec::<String>::new());
}
