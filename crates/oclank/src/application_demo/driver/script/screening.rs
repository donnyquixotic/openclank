//! Native script admission refuses the actual interpreter and every known outside redirect coordinate.

use super::*;
use std::os::unix::fs::symlink;

pub(super) fn configure(root: &Path, case: &str) {
    let executable = match case {
        "script-refresh" => Some(root.join("work/client")),

        "script-wrapper-deny" => Some(fs::canonicalize("/bin/sh").unwrap()),
        _ => None,
    };
    if let Some(executable) = executable {
        fs::create_dir(root.join("data/rules")).unwrap();
        fs::write(
            root.join("data/rules/global.toml"),
            format!(
                "version=1\n[[deny]]\nname='blocked-command'\nexecutable={:?}",
                executable.to_str().unwrap()
            ),
        )
        .unwrap();
    }
    if case == "script-wrapper-refresh" {
        fs::create_dir(root.join("data/rules")).unwrap();
        fs::write(root.join("data/rules/global.toml"), b"version=1").unwrap();
    }
    if case == "script-redirect-escape" {
        fs::create_dir(root.join("outside")).unwrap();
        fs::write(root.join("outside/result"), b"unchanged").unwrap();
        symlink(root.join("outside/result"), root.join("work/out")).unwrap();
    }
}

pub(super) fn initial(case: &str) -> bool {
    matches!(case, "script-wrapper-deny" | "script-redirect-escape")
}

pub(super) fn denied(root: &Path, case: &str, terminal: &mut Terminal) {
    terminal.until(|_| {
        assert!(
            !records(root)
                .iter()
                .any(|record| record["type"] == "approval_requested"),
            "denied script must not ask"
        );
        root.join("finished").exists()
    });
    finish(root, terminal);
    let all = records(root);
    assert!(!all.iter().any(|record| matches!(
        record["type"].as_str(),
        Some("tool_intent" | "process_started")
    )));
    assert!(all.iter().any(|record| record["type"] == "tool_outcome"
        && record["status"] == "denied"
        && record["reason"]
            == if case == "script-wrapper-deny" {
                "rule"
            } else {
                "protected_path"
            }));
    if case == "script-wrapper-refresh" {
        fs::create_dir(root.join("data/rules")).unwrap();
        fs::write(root.join("data/rules/global.toml"), b"version=1").unwrap();
    }
    if case == "script-redirect-escape" {
        assert_eq!(fs::read(root.join("outside/result")).unwrap(), b"unchanged");
    } else {
        assert!(!root.join("work/out").exists());
    }
    fs::write(root.join("terminal.log"), terminal.shown()).unwrap();
}

#[test]
fn native_interpreter_current_source_deny_applies_before_consent() {
    isolated("script-wrapper-deny");
}

#[test]
fn native_interpreter_deny_activates_on_reload_before_delayed_yes() {
    isolated("script-wrapper-refresh");
}

#[test]
fn native_known_output_symlink_escape_denies_before_consent_intent_or_spawn() {
    isolated("script-redirect-escape");
}
