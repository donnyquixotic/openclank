//! Resuming at the terminal: the recorded conversation is shown and goes on
//! where it stopped, in the folder it belongs to.

use super::keys::shift_tab;
use super::*;
use std::process::{Command, Output, Stdio};

/// What quitting a session you sent something in leaves on the screen.
const CONTINUE_LINE: &str = "Continue this conversation with openclank --continue.";

/// Runs `openclank exec prompt` on the built-in echo model in `dir`'s `folder`.
fn exec(dir: &Path, folder: &str, prompt: &str) {
    let output = exec_with(dir, folder, &[prompt]);
    assert!(output.status.success(), "{output:?}");
}

/// Runs `openclank exec` with `args` on the built-in echo model in `dir`'s
/// `folder`.
fn exec_with(dir: &Path, folder: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openclank"))
        .env_clear()
        .env("HOME", dir)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("OPENCLANK_CONFIG_DIR", dir.join("config"))
        .env("OPENCLANK_DATA_DIR", dir.join("data"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .current_dir(dir.join(folder))
        .arg("exec")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn continue_shows_the_conversation_used_last_and_goes_on_with_it() {
    let dir = scratch("resume-continue");
    fs::write(dir.join("config/config.toml"), SCROLLBACK).unwrap();
    exec(&dir, "work", "the first question");
    let mut terminal = Terminal::arguments(&dir, &["--continue"]);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    // A resumed session isn't a first one, so it doesn't name `/init`.
    assert!(!terminal.shown().contains("/init"), "{}", terminal.shown());
    // The echo model answered with the question, so the earlier
    // conversation shows it twice: as the input, and as the answer.
    until(
        || terminal.shown().matches("the first question").count() >= 2,
        "the earlier answer",
        || terminal.shown(),
    );
    terminal.submit("the second question");
    until(
        || {
            records(&dir)
                .iter()
                .any(|record| record["type"] == "turn_finished" && record["turn"] == 2)
        },
        "the second turn",
        || terminal.shown(),
    );
    assert!(terminal.quit(), "{}", terminal.shown());
    assert!(terminal.cooked());
    let records = records(&dir);
    let headers: Vec<&Value> = records
        .iter()
        .filter(|record| record["type"] == "header")
        .collect();
    assert_eq!(headers.len(), 1, "the session was continued, not replaced");
    assert!(
        records
            .iter()
            .all(|record| record["session"] == headers[0]["session"])
    );
    let inputs: Vec<&Value> = records
        .iter()
        .filter(|record| record["type"] == "user_input")
        .map(|record| &record["text"])
        .collect();
    assert_eq!(inputs, ["the first question", "the second question"]);
    assert_eq!(
        records
            .iter()
            .filter(|record| record["type"] == "resumed")
            .count(),
        1
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_session_of_another_folder_is_not_resumed_here() {
    let dir = scratch("resume-elsewhere");
    fs::create_dir(dir.join("other")).unwrap();
    exec(&dir, "other", "elsewhere");
    let id = records(&dir)[0]["session"].as_str().unwrap().to_owned();
    let before = records(&dir).len();
    let mut terminal = Terminal::arguments(&dir, &["--resume", &id]);
    terminal.wait_for("run openclank from there to resume it");
    assert!(!terminal.quit());
    assert!(terminal.cooked());
    assert_eq!(records(&dir).len(), before);
    let mut fresh = Terminal::arguments(&dir, &["--continue"]);
    fresh.wait_for("no earlier session in");
    assert!(!fresh.quit());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_delegated_agents_session_names_its_parent_instead() {
    let dir = scratch("resume-agent");
    exec(&dir, "work", "the question");
    let header = records(&dir)[0].clone();
    let parent = header["session"].as_str().unwrap().to_owned();
    let agent = openclank_core::record::SessionId::generate().to_string();
    let mut agent_header = header;
    agent_header["session"] = agent.clone().into();
    let link = serde_json::json!({
        "seq": 2,
        "session": agent,
        "at": agent_header["at"],
        "type": "child_of",
        "parent": parent,
        "op": 5,
    });
    let session = dir.join("data/sessions").join(&agent);
    fs::create_dir_all(&session).unwrap();
    fs::write(
        session.join("session.jsonl"),
        format!("{agent_header}\n{link}\n"),
    )
    .unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--resume", &agent]);
    terminal.wait_for(&format!(
        "That session belongs to a delegated agent; resume {parent} instead."
    ));
    assert!(!terminal.quit());
    assert!(terminal.cooked());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clear_mcp_and_setup_keep_the_model_and_effort_switched_to_over_the_launch_lines() {
    let dir = scratch("clear-model");
    // The fixture's endpoint is never asked.
    let large = "\n[[models]]\nendpoint = \"fixture\"\nmodel = \"large\"\nreasoning = \"effort\"\n";
    let config = format!("{}{large}", endpoint::fixture_config(1));
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let terminal = Terminal::arguments(&dir, &["--model", "fixture/small"]);
    terminal.trust();
    terminal.wait_for("○ ask · Small");
    let named = |kind: &str| -> Vec<String> {
        records(&dir)
            .iter()
            .filter(|record| record["type"] == kind)
            .map(|record| record["model"].to_string())
            .collect()
    };
    terminal.submit("/model fixture/large");
    until(
        || named("model").len() == 1,
        "the switch",
        || terminal.shown(),
    );
    terminal.submit("/effort");
    terminal.wait_for("model default");
    // Model default, low, medium, then high.
    terminal.send(b"\x1b[B\x1b[B\x1b[B\r");
    until(
        || named("model").len() == 2,
        "the effort",
        || terminal.shown(),
    );
    terminal.submit("/clear");
    until(
        || named("header").len() == 2,
        "a second session",
        || terminal.shown(),
    );
    let large = r#"{"effort":"high","endpoint":"fixture","model":"large"}"#;
    assert!(
        named("header").contains(&large.to_owned()),
        "{:?}",
        named("header")
    );
    until(
        || {
            let shown = terminal.shown();
            let after = shown.rsplit("/clear").next().unwrap_or_default();
            after.contains("○ ask · large · high")
        },
        "the new session to draw",
        || terminal.shown(),
    );
    // `/mcp` and a cancelled `/setup` open the same session again on the
    // same model and effort, so neither records a switch.
    terminal.submit("/mcp add files -- true");
    terminal.wait_for("Added MCP server `files`");
    terminal.submit("/setup");
    terminal.wait_for("Endpoints:");
    terminal.send(b"\x1b");
    terminal.wait_for("nothing was saved");
    assert_eq!(named("model").len(), 2, "{:?}", named("model"));
}

#[test]
fn a_fork_runs_at_the_effort_the_session_last_ran_at() {
    let dir = scratch("fork-effort");
    // The fixture's endpoint is never asked.
    let large = "\n[[models]]\nendpoint = \"fixture\"\nmodel = \"large\"\nreasoning = \"effort\"\n";
    let config = format!("{}{large}", endpoint::fixture_config(1)).replacen("small", "large", 1);
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · large");
    let switches = || {
        records(&dir)
            .iter()
            .filter(|record| record["type"] == "model")
            .count()
    };
    terminal.submit("/effort");
    terminal.wait_for("model default");
    // Model default, low, medium, then high.
    terminal.send(b"\x1b[B\x1b[B\x1b[B\r");
    until(|| switches() == 1, "the effort", || terminal.shown());
    terminal.submit("/fork");
    terminal.wait_for("conversation:");
    terminal.send(b"\r");
    // The fork draws once it is resumed.
    terminal.wait_for("Forked");
    // It holds a copy of the switch and records none of its own.
    assert_eq!(switches(), 2);
}

#[test]
fn a_fork_runs_on_the_model_the_session_last_ran_on_not_the_launch_lines() {
    let dir = scratch("fork-model");
    // The fixture's endpoint is never asked.
    let large = "\n[[models]]\nendpoint = \"fixture\"\nmodel = \"large\"\n";
    let config = format!("{}{large}", endpoint::fixture_config(1));
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let terminal = Terminal::arguments(&dir, &["--model", "fixture/large"]);
    terminal.trust();
    terminal.wait_for("○ ask · large");
    let switches = || {
        records(&dir)
            .iter()
            .filter(|record| record["type"] == "model")
            .count()
    };
    terminal.submit("/model fixture/small");
    until(|| switches() == 1, "the switch", || terminal.shown());
    terminal.submit("/fork");
    terminal.wait_for("conversation:");
    terminal.send(b"\r");
    terminal.wait_for("Forked");
    // It holds a copy of the switch and records none of its own.
    assert_eq!(switches(), 2);
}

#[test]
fn clear_opens_a_new_session_and_leaves_the_old_one_to_resume() {
    let dir = scratch("clear");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo · $0");
    terminal.submit("before-the-clear");
    until(
        || {
            records(&dir)
                .iter()
                .any(|record| record["type"] == "turn_finished")
        },
        "the turn to end",
        || terminal.shown(),
    );
    terminal.submit("/clear");
    until(
        || {
            records(&dir)
                .iter()
                .filter(|record| record["type"] == "header")
                .count()
                == 2
        },
        "a second session to start",
        || terminal.shown(),
    );
    until(
        || {
            let shown = terminal.shown();
            shown
                .rsplit("/clear")
                .next()
                .is_some_and(|after| after.contains("○ ask · echo · $0"))
        },
        "the new session to draw",
        || terminal.shown(),
    );
    terminal.submit("after-the-clear");
    until(
        || {
            records(&dir)
                .iter()
                .filter(|record| record["type"] == "turn_finished")
                .count()
                == 2
        },
        "the new session's turn to end",
        || terminal.shown(),
    );
    assert!(terminal.quit(), "the new session ends cleanly");
    assert_eq!(
        terminal.shown().matches(CONTINUE_LINE).count(),
        1,
        "only the last session says how to continue it: {}",
        terminal.shown()
    );
}

#[test]
fn continue_opens_the_session_used_last_and_passes_over_one_you_sent_nothing_in() {
    let dir = scratch("continue-used");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let quit_empty = |first: bool| {
        let mut empty = Terminal::bare(&dir);
        if first {
            empty.trust();
        }
        empty.wait_for("○ ask · echo · $0");
        assert!(empty.quit(), "the session ends cleanly");
        assert!(!empty.shown().contains(CONTINUE_LINE), "{}", empty.shown());
    };
    // With only a session you sent nothing in, there is none to continue.
    quit_empty(true);
    let none = exec_with(&dir, "work", &["--continue", "anything"]);
    assert_eq!(none.status.code(), Some(1), "{none:?}");
    assert!(String::from_utf8_lossy(&none.stderr).contains("no earlier session in"));
    exec(&dir, "work", "alpha");
    let older = records(&dir)
        .iter()
        .find(|record| record["text"] == "alpha")
        .unwrap()["session"]
        .as_str()
        .unwrap()
        .to_owned();
    exec(&dir, "work", "bravo");
    let turns = |count: usize| {
        records(&dir)
            .iter()
            .filter(|record| record["type"] == "turn_finished")
            .count()
            == count
    };
    let mut resumed = Terminal::arguments(&dir, &["--resume", &older]);
    resumed.wait_for("○ ask · echo");
    resumed.submit("charlie");
    until(|| turns(3), "the resumed turn", || resumed.shown());
    assert!(resumed.quit(), "{}", resumed.shown());
    assert!(
        resumed.shown().contains(CONTINUE_LINE),
        "{}",
        resumed.shown()
    );
    quit_empty(false);
    let output = exec_with(&dir, "work", &["--continue", "delta"]);
    assert!(output.status.success(), "{output:?}");
    let inputs: Vec<(String, String)> = records(&dir)
        .iter()
        .filter(|record| record["type"] == "user_input")
        .map(|record| (record["text"].to_string(), record["session"].to_string()))
        .collect();
    let delta = inputs.iter().find(|(text, _)| text == "\"delta\"").unwrap();
    assert_eq!(
        delta.1,
        format!("\"{older}\""),
        "exec went on in the session used last"
    );
    let mut terminal = Terminal::arguments(&dir, &["--continue"]);
    terminal.wait_for("delta");
    assert!(terminal.shown().contains("charlie"), "{}", terminal.shown());
    assert!(!terminal.shown().contains("bravo"), "{}", terminal.shown());
    assert!(terminal.quit(), "{}", terminal.shown());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clear_and_resume_keep_the_mode_the_session_is_in_not_the_one_it_started_in() {
    let dir = scratch("clear-mode");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "allow"]);
    terminal.trust();
    terminal.wait_for("○ allow · echo");
    terminal.submit("/permissions read");
    let turns = |count: usize| {
        until(
            || {
                records(&dir)
                    .iter()
                    .filter(|record| record["type"] == "turn_finished")
                    .count()
                    == count
            },
            "the turn to end",
            || terminal.shown(),
        );
    };
    let headers = |count: usize| {
        until(
            || {
                records(&dir)
                    .iter()
                    .filter(|record| record["type"] == "header")
                    .count()
                    == count
            },
            "a session to start",
            || terminal.shown(),
        );
    };
    terminal.submit("before-the-clear");
    turns(1);
    terminal.submit("/clear");
    headers(2);
    terminal.wait_for("○ read · echo");
    terminal.submit("after-the-clear");
    turns(2);
    terminal.submit("/resume");
    terminal.wait_for("Last message:");
    let start = terminal.written().len();
    terminal.send(b"\r");
    // Written as each session shows the fullscreen view.
    until(
        || terminal.written()[start..].contains("\x1b[?1000h"),
        "the session to be resumed",
        || terminal.shown(),
    );
    terminal.submit("after-the-resume");
    turns(3);
    let modes: Vec<Value> = records(&dir)
        .into_iter()
        .filter(|record| record["type"] == "turn_started")
        .map(|record| record["mode"].clone())
        .collect();
    assert_eq!(modes, ["read"; 3], "{}", terminal.shown());
    assert!(terminal.quit());
}

/// Turns the sandbox off with the command.
fn by_the_command(terminal: &Terminal) {
    terminal.submit("/permissions auto --no-sandbox");
}

/// Starts a session on the echo model in `dir`, turns the sandbox off,
/// submits `then`, and clears: the mode the next session records first,
/// and what was drawn after the clear.
fn cleared_after_the_sandbox_went_off(
    dir: &Path,
    turn_off: fn(&Terminal),
    then: Option<&str>,
) -> (Value, String) {
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::arguments(dir, &[]);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    turn_off(&terminal);
    terminal.wait_for("The sandbox is off");
    if let Some(then) = then {
        terminal.submit(then);
        until(
            || modes(dir).len() == 3,
            "the switch to be recorded",
            || terminal.shown(),
        );
    }
    terminal.submit("/clear");
    let next = || {
        records(dir)
            .iter()
            .filter(|record| record["type"] == "header")
            .map(|header| header["session"].clone())
            .max_by(|one, other| one.as_str().cmp(&other.as_str()))
    };
    until(
        || {
            records(dir)
                .iter()
                .filter(|record| record["type"] == "header")
                .count()
                == 2
        },
        "a second session to start",
        || terminal.shown(),
    );
    let session = next().unwrap();
    let first_mode = || {
        records(dir)
            .into_iter()
            .find(|record| record["type"] == "mode" && record["session"] == session)
    };
    until(|| first_mode().is_some(), "its mode", || terminal.shown());
    until(
        || {
            terminal
                .shown()
                .rsplit("/clear")
                .next()
                .is_some_and(|after| after.contains(" · echo"))
        },
        "the new session to draw",
        || terminal.shown(),
    );
    let after = terminal.shown().rsplit("/clear").next().unwrap().to_owned();
    assert!(terminal.quit(), "{}", terminal.shown());
    (first_mode().unwrap()["mode"].clone(), after)
}

/// Each mode the sessions in `dir` have recorded, in order.
fn modes(dir: &Path) -> Vec<Value> {
    records(dir)
        .into_iter()
        .filter(|record| record["type"] == "mode")
        .map(|record| record["mode"].clone())
        .collect()
}

#[test]
fn clear_starts_as_the_program_did_after_the_sandbox_went_off_in_auto() {
    let by_shift_tab =
        |terminal: &Terminal| shift_tab(terminal, &["llow", "read", "auto", "(no sandbox)"]);
    for turn_off in [by_the_command, by_shift_tab] {
        let dir = scratch("clear-sandbox-off");
        let (mode, after) = cleared_after_the_sandbox_went_off(&dir, turn_off, None);
        assert_eq!(mode, "ask", "{after}");
        assert!(after.contains("ask · echo"), "{after}");
        assert!(!after.contains("no sandbox"), "{after}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn clear_keeps_another_mode_picked_after_the_sandbox_went_off() {
    let dir = scratch("clear-sandbox-off-read");
    let (mode, after) =
        cleared_after_the_sandbox_went_off(&dir, by_the_command, Some("/permissions read"));
    assert_eq!(mode, "read", "{after}");
    assert!(after.contains("read · echo"), "{after}");
    fs::remove_dir_all(dir).unwrap();
}
