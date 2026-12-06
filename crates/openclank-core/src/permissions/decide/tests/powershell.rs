//! How the rules decide PowerShell commands: a plain one as a bash one,
//! one they can't read by its text.

use super::*;

/// Every mode, with full-auto in the sandbox.
const MODES: [PermissionMode; 4] = [ReadOnly, AskMode, AutoEdit, FullAuto];

impl Fixture {
    fn powershell(&self, mode: PermissionMode, command: &str) -> Verdict {
        self.verdict_in(Shell::PowerShell, mode, command, false)
    }

    fn check_powershell(&self, rows: &[(PermissionMode, &str, Decision)]) {
        for &(mode, command, expected) in rows {
            let verdict = self.powershell(mode, command);
            assert_eq!(
                verdict.decision, expected,
                "{mode:?} `{command}`: {verdict:?}"
            );
        }
    }
}

#[test]
fn allowing_git_push_lifts_the_prompt_for_a_plain_push_only() {
    let allowed = fixture(r#"allow = ["git push"]"#, None);
    for mode in [AskMode, AutoEdit, FullAuto] {
        assert_eq!(
            allowed.powershell(mode, "git push").decision,
            Allow,
            "{mode:?}"
        );
    }
    for mode in MODES {
        let verdict = allowed.powershell(mode, "if ($ok) { git push }");
        assert_eq!(verdict.decision, Ask, "{mode:?}");
    }
    assert_eq!(
        allowed.powershell(AskMode, "git push --force").decision,
        Allow
    );
    assert_eq!(
        allowed.powershell(AskMode, "git push --mirror").decision,
        Ask
    );
    let without = fixture("", None);
    assert_eq!(without.powershell(AskMode, "git push").decision, Ask);
    assert_eq!(
        without
            .powershell(FullAuto, "if ($ok) { git push }")
            .decision,
        Ask
    );
}

#[test]
fn a_secret_file_asks_unless_your_rule_names_it() {
    let named = fixture(r#"allow = ["Get-Content .env"]"#, None);
    let broad = fixture(r#"allow = ["Get-Content"]"#, None);
    assert_eq!(
        named.powershell(AskMode, "Get-Content .env").decision,
        Allow
    );
    assert_eq!(broad.powershell(AskMode, "Get-Content .env").decision, Ask);
    assert_eq!(
        broad.powershell(AskMode, "Get-Content -Path:.env").decision,
        Ask
    );
    for fixture in [&named, &broad] {
        for mode in MODES {
            let verdict = fixture.powershell(mode, "if ($true) { Get-Content .env }");
            assert_eq!(verdict.decision, Ask, "{mode:?}");
        }
    }
}

#[test]
fn always_saves_the_exact_command_for_a_program_that_runs_its_arguments() {
    let fixture = fixture("", None);
    let always = |command| -> Vec<String> {
        fixture
            .powershell(AskMode, command)
            .always
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    assert_eq!(always(r#"python -c "print(1)""#), ["python -c 'print(1)'"]);
    assert_eq!(
        always("Start-Process notepad.exe readme.txt"),
        ["start-process notepad.exe readme.txt"]
    );
    assert_eq!(always("cargo build --release"), ["cargo build"]);
}

#[test]
fn a_deny_rule_catches_every_alias_and_spelling_and_no_rule_lifts_a_built_in_deny() {
    let denying = fixture(r#"deny = ["Remove-Item"]"#, None);
    for command in ["rm x", "DEL x", "remove-item.exe x"] {
        assert_eq!(
            denying.powershell(FullAuto, command).decision,
            Deny,
            "{command}"
        );
    }
    let allowing = fixture(
        r#"allow = ["Remove-Item", "format", "Format-Volume", "Clear-Disk", "git push"]"#,
        None,
    );
    for command in [
        r"Remove-Item -Recurse C:\",
        "rd /s D:",
        r"ri -r -Force C:\*",
        "format C: /q",
        "Format-Volume -DriveLetter C",
        "Clear-Disk -Number 0",
    ] {
        assert_eq!(
            allowing.powershell(AskMode, command).decision,
            Deny,
            "{command}"
        );
    }
    assert_eq!(
        allowing
            .powershell(AskMode, r"Remove-Item -Recurse build")
            .decision,
        Allow
    );
}

#[test]
fn programs_are_named_without_case_or_extension() {
    fixture("", None).check_powershell(&[
        (AskMode, "GIT.EXE PUSH", Ask),
        (AskMode, "git.exe status", Allow),
        (AskMode, "Git Log --oneline", Allow),
    ]);
}

#[test]
fn reading_cmdlets_run_unasked_unless_an_argument_reaches_outside() {
    fixture("", None).check_powershell(&[
        (AskMode, "Get-ChildItem | Select-String foo", Allow),
        (AskMode, "gci src -Recurse | sort Length | ft", Allow),
        (AskMode, "Get-Content src/main.rs 2>&1 | Out-Null", Allow),
        (ReadOnly, "Test-Path src; whoami", Allow),
        (AskMode, "Set-Location src; Get-ChildItem", Allow),
        (AskMode, "Get-ChildItem $x", Ask),
        (AskMode, r"Get-ChildItem C:\Users", Ask),
        (AskMode, r"Get-ChildItem \\server\share", Ask),
        (AskMode, "Get-ChildItem HKLM:", Ask),
        (AskMode, "Get-ChildItem *.env", Ask),
        (AskMode, r"Get-Content ..\secrets.txt", Ask),
        (AskMode, "Get-Content notes.txt > out.txt", Ask),
        (AskMode, "mkdir build", Ask),
        (AutoEdit, "mkdir build", Ask),
        (AskMode, "Set-Location ..; git status", Ask),
    ]);
}

#[test]
fn a_root_named_as_a_parameters_value_is_still_refused() {
    let allowing = fixture(r#"allow = ["Remove-Item"]"#, None);
    let home = std::env::home_dir().unwrap().display().to_string();
    for command in [
        r"Remove-Item -Recurse -Path:C:\",
        r"ri -r -LiteralPath:C:\*",
        &format!("Remove-Item -Recurse -Path:{home}"),
    ] {
        assert_eq!(
            allowing.powershell(AskMode, command).decision,
            Deny,
            "{command}"
        );
    }
}

#[test]
fn a_version_check_finds_the_program_as_written() {
    fixture("", None).check_powershell(&[
        (AskMode, "git --version", Allow),
        (AskMode, "git.exe --version", Allow),
        (AskMode, "cargo --version", Ask),
        // The PATH finds `git.cmd` in the workspace, whatever `git` would be.
        (AskMode, "git.cmd --version", Ask),
    ]);
}

#[test]
fn every_path_check_reads_an_options_value_too() {
    let fixture = fixture("", None);
    for command in [
        r"rg --ignore-file=\\server\share\ignore --files",
        "rg --ignore-file=../ignore --files",
        r"Get-ChildItem -Path:\\server\share",
        "Get-Content -Path:..\\secrets.txt",
    ] {
        for mode in [ReadOnly, AskMode] {
            let verdict = fixture.powershell(mode, command);
            assert_eq!(verdict.decision, Ask, "{mode:?} {command}");
        }
    }
    assert_eq!(
        fixture.powershell(AskMode, "rg --files src").decision,
        Allow
    );
}

#[test]
fn rg_takes_only_its_safe_options() {
    let fixture = fixture("", None);
    // Words are lowercased, so `-F` would read as `-f`, which takes a value.
    for command in [
        "rg --hostname-bin=x TODO",
        "rg --pre=x TODO",
        "rg --pr=x TODO",
        "rg -F --pre=x TODO src",
        "rg -i TODO src",
    ] {
        assert_eq!(
            fixture.powershell(AskMode, command).decision,
            Ask,
            "{command}"
        );
    }
    assert_eq!(
        fixture
            .powershell(AskMode, "rg --ignore-case TODO src")
            .decision,
        Allow
    );
    // A named parameter's value is the value, not a root.
    assert_ne!(
        fixture
            .powershell(AskMode, "Remove-Item -Recurse -Path:build/")
            .decision,
        Deny
    );
}

#[test]
fn a_command_that_isnt_plain_asks_in_every_mode_whatever_it_names() {
    let fixture = fixture(
        r#"allow = ["git push", "Remove-Item", "cargo build"]
deny = ["npm --prefix=app publish"]"#,
        None,
    );
    for command in [
        "$files = Get-ChildItem; $files.Count",
        "Get-ChildItem | Where-Object { $_.Length -gt 0 }",
        "if ($true) { git push --force }",
        "if ($true) { git -C 'my repo' push --force }",
        "if ($true) { git push origin +refs/heads/main:refs/heads/main }",
        r"if ($true) { C:\Tools\git.exe push }",
        "$out=npm --prefix=app publish",
        "$result=git push --force",
        "git `\n  push --force",
        "Get-Content README.md,.env",
        "& { ri x }",
        r"Remove-Item -Recurse:$true C:\",
        "$message = @\"\ngit push --force\n\"@",
        "powershell -EncodedCommand ZQBjAGgAbwA=",
        "Invoke-Expression 'cargo build'",
        "iex 'cargo build'",
    ] {
        for mode in MODES {
            let verdict = fixture.powershell(mode, command);
            assert_eq!(verdict.decision, Ask, "{mode:?} {command}");
            assert_eq!(verdict.always, Vec::new(), "{command}");
        }
        let outside = fixture.verdict_in(Shell::WindowsPowerShell, FullAuto, command, true);
        assert_eq!(outside.decision, Ask, "{command}");
    }
}

#[test]
fn a_rule_naming_a_secret_in_an_attached_value_lets_it_run_whichever_comes_first() {
    for rules in [
        "allow = [\"rg\", \"rg -f.env\"]\n",
        "allow = [\"rg -f.env\", \"rg\"]\n",
    ] {
        let fixture = fixture(rules, None);
        assert_eq!(
            fixture.powershell(AskMode, "rg -f.env src").decision,
            Allow,
            "{rules}"
        );
    }
    let broad = fixture("allow = [\"rg\"]\n", None);
    assert_eq!(broad.powershell(AskMode, "rg -f.env src").decision, Ask);
}
