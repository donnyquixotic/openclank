//! A rules file that can't be read keeps every session from starting.

use std::fs;

use openclank_core::workspace::plain;

use super::*;

/// Runs `openclank` with `args` in `folder` under `root`, on the
/// configuration and data beside it.
fn run(root: &Path, folder: &str, args: &[&str]) -> Output {
    binary()
        .current_dir(root.join(folder))
        .args(args)
        .env("OPENCLANK_CONFIG_DIR", root.join("config"))
        .env("OPENCLANK_DATA_DIR", root.join("data"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A folder that isn't a repository, `above`, with one in it, `repo`, with
/// the folder `app` in it.
fn project(label: &str) -> fixture::Scratch {
    let root = data_dir(label);
    for dir in ["config", "above/repo/.git", "above/repo/app"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join("above/repo/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    root
}

/// Writes `text` to the project configuration of `folder` under `root`, and
/// returns the path as a message names it.
fn configure(root: &Path, folder: &str, text: &str) -> PathBuf {
    let dir = root.join(folder).join(".openclank");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("config.toml");
    fs::write(&file, text).unwrap();
    plain(&fs::canonicalize(file).unwrap())
}

/// How many sessions `root` holds.
fn sessions(root: &Path) -> usize {
    fs::read_dir(root.join("data/sessions")).map_or(0, Iterator::count)
}

/// Checks that a new session and the last one continued both end with the
/// one line `said` before they start.
fn refused(root: &Path, said: &str) {
    let before = sessions(root);
    for args in [&["exec", "Hello."][..], &["exec", "--continue", "Hello."]] {
        let output = run(root, "above/repo/app", args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), said, "{args:?}");
        assert_eq!(output.stdout, b"", "{args:?}");
    }
    assert_eq!(sessions(root), before);
}

#[test]
fn each_way_a_project_configuration_can_break_starts_no_session() {
    let root = project("rules-broken");
    configure(&root, "above/repo", "exclude = [\"secrets/\"]\n");
    let started = run(&root, "above/repo/app", &["exec", "Hello."]);
    assert!(started.status.success(), "{started:?}");
    let file = configure(&root, "above/repo/app", "");
    for (text, why) in [
        (
            "exclude = [\n  \"secrets/\",\n",
            ", line 2: unclosed array, expected `]`",
        ),
        (
            "ask = []\n<<<<<<< HEAD\nexclude = []\n=======\n",
            ", line 2: key with no value, expected `=`",
        ),
        (
            "\nallow = [\"make\"]\n",
            ", line 2: unknown field `allow`, expected one of `ask`, `deny`, `exclude`",
        ),
        (
            "exclude = \"secrets/\"\n",
            ", line 1: invalid type: string \"secrets/\", expected a sequence",
        ),
        (
            "exclude = [\"secrets/\", \"{a\"]\n",
            ": error parsing glob '{a': unclosed alternate group; missing '}' (maybe escape '{' with '[{]'?)",
        ),
        (
            "deny = [\"make\", \"a && b\"]\n",
            ": `a && b`: a rule is a command prefix: plain words, no operators or assignments",
        ),
        (
            "\"\\u202eyna\" = 1\n",
            ", line 1: unknown field `\\u{202e}yna`, expected one of `ask`, `deny`, `exclude`",
        ),
        (
            "\"\\u001b[2J\" = 1\n",
            ", line 1: unknown field `\\u{1b}[2J`, expected one of `ask`, `deny`, `exclude`",
        ),
    ] {
        fs::write(&file, text).unwrap();
        let file = file.display();
        refused(
            &root,
            &format!("openclank: {file}{why}; nothing was started. Fix the file and run again.\n"),
        );
    }
    fs::write(&file, "exclude = [\"secrets/\"]\n").unwrap();
    let fixed = run(&root, "above/repo/app", &["exec", "Hello."]);
    assert!(fixed.status.success(), "{fixed:?}");
}

#[cfg(unix)]
#[test]
fn a_rules_file_of_yours_that_cant_be_read_starts_no_session_but_the_rest_still_runs() {
    let root = project("rules-directory");
    let started = run(&root, "above/repo/app", &["exec", "Hello."]);
    assert!(started.status.success(), "{started:?}");
    let rules = root.join("config/rules.toml");
    fs::create_dir(&rules).unwrap();
    let configured = configure(&root, "above/repo", "deny = 1\n");
    refused(
        &root,
        &format!(
            "openclank: {}: Is a directory (os error 21); {}, line 1: invalid type: integer `1`, expected a sequence; nothing was started. Fix the file and run again.\n",
            rules.display(),
            configured.display(),
        ),
    );
    let doctor = run(&root, "above/repo/app", &["doctor"]);
    assert!(
        String::from_utf8_lossy(&doctor.stdout).contains("file tools"),
        "{doctor:?}"
    );
    let help = run(&root, "above/repo/app", &["--help"]);
    assert!(help.status.success(), "{help:?}");
}

#[test]
fn a_broken_configuration_above_the_repository_is_not_read() {
    let root = project("rules-above");
    configure(&root, "above", "exclude = [\n");
    let output = run(&root, "above/repo/app", &["exec", "Hello."]);
    assert!(output.status.success(), "{output:?}");
}
