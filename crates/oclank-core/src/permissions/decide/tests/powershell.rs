//! How the rules decide PowerShell commands: a plain one as a bash one,
//! one they can't read by its text.

use super::*;

/// Every mode, with full-auto in the sandbox.
const MODES: [PermissionMode; 4] = [ReadOnly, AskMode, AutoEdit, FullAuto];

impl Fixture {
    fn powershell(&self, mode: PermissionMode, command: &str) -> Verdict {
        self.verdict_in(Shell::PowerShell, true, mode, command, false)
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
fn a_force_push_inside_a_script_block_is_refused_in_every_mode() {
    let fixture = fixture("", None);
    let command = "if ($true) { git push --force }";
    for mode in MODES {
        assert_eq!(fixture.powershell(mode, command).decision, Deny, "{mode:?}");
    }
    let outside = fixture.verdict_in(Shell::PowerShell, true, FullAuto, command, true);
    assert_eq!(outside.decision, Deny);
    let unsandboxed = fixture.verdict_in(Shell::WindowsPowerShell, false, FullAuto, command, false);
    assert_eq!(unsandboxed.decision, Deny);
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
    for command in ["git push --force", "if ($ok) { git push -f origin main }"] {
        assert_eq!(
            allowed.powershell(AskMode, command).decision,
            Deny,
            "{command}"
        );
    }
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
fn a_secret_file_asks_unless_your_rule_names_it_and_always_asks_in_a_script() {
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
fn a_command_that_isnt_plain_runs_only_in_the_sandbox_and_never_offers_always() {
    let fixture = fixture(r#"ask = ["npm publish"]"#, None);
    for command in [
        "$files = Get-ChildItem; $files.Count",
        "Get-ChildItem | Where-Object { $_.Length -gt 0 }",
        "powershell -EncodedCommand ZQBjAGgAbwA=",
        "Invoke-Expression 'cargo build'",
        "iex 'cargo build'",
    ] {
        assert_eq!(
            fixture.powershell(FullAuto, command).decision,
            Allow,
            "{command}"
        );
        for mode in [ReadOnly, AskMode, AutoEdit] {
            let verdict = fixture.powershell(mode, command);
            assert_eq!(verdict.decision, Ask, "{mode:?} {command}");
            assert!(verdict.always.is_empty(), "{command}");
        }
        let unsandboxed = fixture.verdict_in(Shell::PowerShell, false, FullAuto, command, false);
        assert_eq!(unsandboxed.decision, Ask, "{command}");
        let outside = fixture.verdict_in(Shell::PowerShell, true, FullAuto, command, true);
        assert_eq!(outside.decision, Ask, "{command}");
    }
    for command in [
        "if ($ok) { npm publish }",
        "Invoke-Expression 'git push'",
        "iex 'Get-Content .env'",
    ] {
        assert_eq!(
            fixture.powershell(FullAuto, command).decision,
            Ask,
            "{command}"
        );
    }
}

#[test]
fn quoted_words_are_one_argument_in_a_plain_command_but_searched_in_a_script() {
    let fixture = fixture("", None);
    assert_eq!(
        fixture
            .powershell(AskMode, "Write-Output 'git push --force'")
            .decision,
        Allow
    );
    let here_string = "$message = @\"\ngit push --force\n\"@";
    assert_eq!(fixture.powershell(FullAuto, here_string).decision, Deny);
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
    for command in ["rm x", "DEL x", "& { ri x }", "remove-item.exe x"] {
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
        "git push -f",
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
    let opaque = r"Remove-Item -Recurse:$true C:\";
    assert_eq!(allowing.powershell(FullAuto, opaque).decision, Deny);
}

#[test]
fn a_comma_list_isnt_plain_and_each_of_its_names_is_searched() {
    let fixture = fixture("", None);
    for mode in [ReadOnly, AskMode, FullAuto] {
        let verdict = fixture.powershell(mode, "Get-Content README.md,.env");
        assert_eq!(verdict.decision, Ask, "{mode:?}");
    }
    let script = "if ($x) { Get-Content README.md,.env }";
    assert_eq!(fixture.powershell(FullAuto, script).decision, Ask);
}

#[test]
fn a_line_a_backtick_continues_is_searched_as_one() {
    let fixture = fixture(r#"ask = ["npm publish"]"#, None);
    for ending in ["\n", "\r\n"] {
        let force = format!("git `{ending}  push --force");
        assert_eq!(
            fixture.powershell(FullAuto, &force).decision,
            Deny,
            "{force:?}"
        );
        for asked in [
            format!("git `{ending}  push"),
            format!("npm `{ending}  publish"),
        ] {
            assert_eq!(
                fixture.powershell(FullAuto, &asked).decision,
                Ask,
                "{asked:?}"
            );
        }
    }
}

#[test]
fn a_version_check_finds_the_program_as_written() {
    fixture("", None).check_powershell(&[
        (AskMode, "cargo --version", Allow),
        (AskMode, "cargo.exe --version", Allow),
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
fn a_command_whose_output_is_assigned_is_still_searched() {
    let fixture = fixture(
        r#"deny = ["make clean"]
ask = ["npm publish"]"#,
        None,
    );
    for mode in MODES {
        for command in [
            "$result=git push --force",
            "$out = make clean",
            "[void](git push -f)",
        ] {
            assert_eq!(
                fixture.powershell(mode, command).decision,
                Deny,
                "{mode:?} {command}"
            );
        }
    }
    for command in [
        "$result=git push",
        "$out=npm publish",
        "$x,$y = npm publish",
    ] {
        assert_eq!(
            fixture.powershell(FullAuto, command).decision,
            Ask,
            "{command}"
        );
    }
}

#[test]
fn a_script_is_read_by_its_words_so_quoting_and_folders_hide_nothing() {
    let fixture = fixture(r#"deny = ["npm --prefix=app publish"]"#, None);
    for mode in MODES {
        for command in [
            "if ($true) { git -C 'my repo' push --force }",
            "$out=npm --prefix=app publish",
            r"if ($true) { & 'C:\Tools\git.exe' push origin +main }",
        ] {
            let verdict = fixture.powershell(mode, command);
            assert_eq!(verdict.decision, Deny, "{mode:?} {command}");
            assert!(
                verdict.reason.contains("write the command plainly"),
                "{command}"
            );
        }
    }
    for command in [
        r"if ($true) { C:\Tools\git.exe push }",
        "if ($x) { git -C 'my repo' push }",
        "$r = git `\n  p`ush",
    ] {
        assert_eq!(
            fixture.powershell(FullAuto, command).decision,
            Ask,
            "{command}"
        );
    }
    let unrelated = "if ($x) { Write-Output 'publish the npm docs' }";
    assert_eq!(fixture.powershell(FullAuto, unrelated).decision, Allow);
}
