use std::path::Path;

use super::*;
use crate::permissions::Decision;

/// The parts of `text`, each as its words, or `None` when it isn't plain.
fn parts(text: &str) -> Option<Vec<Vec<String>>> {
    match read(text) {
        Reading::Plain(line) => Some(
            line.parts()
                .iter()
                .map(|part| part.words().iter().map(|w| w.text().to_owned()).collect())
                .collect(),
        ),
        Reading::Opaque(_) => None,
    }
}

fn split(text: &str) -> Vec<Vec<String>> {
    parts(text).unwrap_or_else(|| panic!("`{text}` is plain"))
}

fn line(text: &str) -> CommandLine {
    match read(text) {
        Reading::Plain(line) => line,
        Reading::Opaque(_) => panic!("`{text}` is plain"),
    }
}

#[test]
fn a_plain_command_splits_at_its_operators_with_names_read_as_they_run() {
    assert_eq!(
        split("GIT.EXE Status && gci src | sort Length; npm.cmd test || echo 'It''s done'\nwhoami"),
        [
            vec!["git", "status"],
            vec!["get-childitem", "src"],
            vec!["sort-object", "length"],
            vec!["npm", "test"],
            vec!["write-output", "it's done"],
            vec!["whoami"],
        ]
    );
    assert_eq!(
        split(r#"Write-Output "a ""b"" c""#),
        [vec!["write-output", "a \"b\" c"]]
    );
    assert_eq!(
        split(r"C:\Tools\Format.COM x"),
        [vec![r"c:\tools\format", "x"]]
    );
}

#[test]
fn redirects_that_write_no_file_keep_a_command_plain() {
    for text in [
        "cargo test 2>&1",
        "cargo test > $null",
        "cargo test 2>$null",
        "cargo test *> $NULL | Out-Null",
        "cargo test >> $null",
    ] {
        assert_eq!(split(text)[0][..2], ["cargo", "test"], "{text}");
    }
}

#[test]
fn anything_else_is_not_plain() {
    for text in [
        "Get-ChildItem $env:TEMP",
        "Write-Output \"$x\"",
        "Write-Output \"a`nb\"",
        "Get-Item (Get-Location)",
        "Get-ChildItem | ForEach-Object { $_ }",
        "& cargo build",
        "Start-Job cargo &",
        ". .\\setup.ps1",
        "cargo test > out.txt",
        "cargo test 2> err.txt",
        "echo hi>$null",
        "Get-Content < input.txt",
        "[System.IO.File]::Delete('x')",
        "Write-Output @args",
        "Write-Output `",
        "if ($true) { cargo build }",
        "foreach x",
        "function f { }",
        "Invoke-Expression 'cargo build'",
        "iex 'cargo build'",
        "pwsh -enc ZQBjAGgAbwA=",
        "powershell.exe -EncodedCommand ZQBjAGgAbwA=",
        "powershell -ec ZQBjAGgAbwA=",
        "cmd --% /c dir",
        "cargo test # all of them",
        "echo 'unclosed",
        "echo \"unclosed",
    ] {
        assert_eq!(parts(text), None, "`{text}` is plain");
    }
    assert!(parts("pwsh -NoProfile -Command Get-Date").is_some());
}

#[test]
fn text_that_isnt_plain_is_searched_word_by_word_from_every_start() {
    let Reading::Opaque(runs) =
        read("if ($ok) { & \"git\" PUSH '--force' }; Write-Output `\n@\"\nrm -rf x\n\"@")
    else {
        panic!("not plain");
    };
    let starts: Vec<String> = every_start(&runs)
        .map(|part| {
            part.words()
                .iter()
                .map(Word::text)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    for expected in ["git push --force", "push --force", "remove-item -rf x"] {
        assert!(
            starts.iter().any(|start| start == expected),
            "{expected}: {starts:?}"
        );
    }
}

#[test]
fn a_rule_matches_without_case_and_reads_its_program_as_a_command_does() {
    let rule = |text| Rule::parse(Decision::Deny, text, Path::new("")).unwrap();
    for (rule, command) in [
        (rule("Remove-Item"), "del x"),
        (rule("rm"), "Remove-Item x"),
        (rule("git push"), "GIT.exe Push origin"),
        (rule("cargo publish"), "cargo.EXE PUBLISH --dry-run"),
    ] {
        assert!(
            matches(&rule, &line(command).parts()[0]),
            "{rule} {command}"
        );
    }
    assert!(!matches(&rule("git push"), &line("git pull").parts()[0]));
    assert!(!matches(&rule("cargo publish"), &line("cargo").parts()[0]));
}
