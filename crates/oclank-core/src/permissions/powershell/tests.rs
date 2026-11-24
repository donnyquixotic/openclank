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
fn text_that_isnt_plain_is_its_words_read_alike_from_a_rule_and_a_script() {
    let Reading::Opaque(found) = read(
        "if ($ok) { & \"C:\\Tools\\GIT.exe\" -C 'my repo' P`ush '--force' }; $out=npm --prefix=app publish\n@\"\nrm -rf x\n\"@",
    ) else {
        panic!("not plain");
    };
    let texts: Vec<&str> = found.iter().map(Word::text).collect();
    assert_eq!(
        texts,
        [
            "if",
            "ok",
            "git",
            "-c",
            "my",
            "repo",
            "push",
            "--force",
            "out",
            "npm",
            "--prefix",
            "app",
            "publish",
            "remove-item",
            "-rf",
            "x"
        ]
    );
    assert_eq!(found[2].written(), r"c:\tools\git.exe");
    let rule = Rule::parse(Decision::Deny, "npm --prefix=app publish", Path::new("")).unwrap();
    assert!(mentions(&found, &rule));
    let rule = Rule::parse(Decision::Deny, "publish npm", Path::new("")).unwrap();
    assert!(!mentions(&found, &rule));
    assert!(mentions_push(&found));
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
