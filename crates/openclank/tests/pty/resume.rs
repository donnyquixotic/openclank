//! Resuming at the terminal: the recorded conversation is shown and goes on
//! where it stopped, in the folder it belongs to.

use super::*;
use std::process::{Command, Stdio};

/// Runs `openclank exec prompt` on the built-in echo model in `dir`'s `folder`.
fn exec(dir: &Path, folder: &str, prompt: &str) {
    let output = Command::new(env!("CARGO_BIN_EXE_openclank"))
        .env_clear()
        .env("HOME", dir)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("OPENCLANK_CONFIG_DIR", dir.join("config"))
        .env("OPENCLANK_DATA_DIR", dir.join("data"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .current_dir(dir.join(folder))
        .args(["exec", prompt])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn continue_shows_the_newest_conversation_and_goes_on_with_it() {
    let dir = scratch("resume-continue");
    fs::write(dir.join("config/config.toml"), SCROLLBACK).unwrap();
    exec(&dir, "work", "the first question");
    let mut terminal = Terminal::arguments(&dir, &["--continue"]);
    terminal.trust();
    terminal.wait_for("nothing that was interrupted runs again");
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
    assert!(terminal.quit(), "the new session ends cleanly");
    let continue_line = "Continue this conversation with openclank --continue.";
    assert_eq!(
        terminal.shown().matches(continue_line).count(),
        1,
        "only the last session says how to continue it: {}",
        terminal.shown()
    );
}

#[test]
fn clear_and_resume_keep_the_mode_the_session_is_in_not_the_one_it_started_in() {
    let dir = scratch("clear-mode");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "auto-edit"]);
    terminal.trust();
    terminal.wait_for("○ auto-edit · echo");
    terminal.submit("/permissions read-only");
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
    terminal.wait_for("○ read-only · echo");
    terminal.submit("after-the-clear");
    turns(2);
    terminal.submit("/resume");
    terminal.wait_for("Enter to pick");
    terminal.send(b"\r");
    terminal.wait_for("resumed;");
    terminal.submit("after-the-resume");
    turns(3);
    let modes: Vec<Value> = records(&dir)
        .into_iter()
        .filter(|record| record["type"] == "turn_started")
        .map(|record| record["mode"].clone())
        .collect();
    assert_eq!(modes, ["read-only"; 3], "{}", terminal.shown());
    assert!(terminal.quit());
}
