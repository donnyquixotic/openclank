//! Resuming at the terminal: the recorded conversation is shown and goes on
//! where it stopped, in the folder it belongs to.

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

/// Opens each kind of next session in `terminal`, which has had a message,
/// and checks that each shows `mode`.
pub(super) fn every_next_session_starts_in(terminal: &Terminal, mode: &str) {
    let opened = |send: &dyn Fn()| {
        let starts = |shown: &str| shown.matches("openclank v").count();
        let before = starts(&terminal.shown());
        send();
        until(
            || {
                let shown = terminal.shown();
                let last = shown.rsplit("openclank v").next().unwrap_or_default();
                starts(&shown) > before && last.contains(&format!("{mode} · echo"))
            },
            &format!("the next session in {mode}"),
            || terminal.shown(),
        );
    };
    // A panel is drawn cell by cell, so its spaces aren't written.
    let picked = |command: &str, asks: &str| {
        let shown = || terminal.shown().replace(' ', "").matches(asks).count();
        let asked = shown();
        terminal.submit(command);
        until(|| shown() > asked, asks, || terminal.shown());
    };
    opened(&|| terminal.submit("/clear"));
    opened(&|| {
        picked("/resume", "Lastmessage:");
        terminal.send(b"\r");
    });
    opened(&|| {
        picked("/fork", "conversation:");
        terminal.send(b"\r");
    });
    opened(&|| {
        picked("/setup", "Endpoints:");
        terminal.send(b"\x1b");
    });
    opened(&|| terminal.submit("/mcp add files -- true"));
    opened(&|| terminal.submit("/mcp remove files"));
}

/// The modes Shift+Tab records in `terminal`, whose sessions are in `dir`,
/// pressed once for each of `drawn`, what the status line then draws; and
/// whether the presses say the sandbox is off.
pub(super) fn pressed(dir: &Path, terminal: &Terminal, drawn: &[&str]) -> (Vec<Value>, bool) {
    // The sessions' files come in no order, so by when each was recorded.
    let modes = || {
        let mut switched: Vec<Value> = records(dir)
            .into_iter()
            .filter(|record| record["type"] == "mode")
            .collect();
        switched.sort_by_key(|record| record["at"].to_string());
        switched
    };
    let started = modes().len();
    let shown = terminal.shown().len();
    for drawn in drawn {
        let before = terminal.shown().len();
        terminal.send(b"\x1b[Z");
        // The next press goes on from the mode shown.
        until(
            || terminal.shown()[before..].contains(drawn),
            &format!("the press to show {drawn}"),
            || terminal.shown(),
        );
    }
    let off = terminal.shown()[shown..].contains("The sandbox is off");
    let recorded = modes().split_off(started);
    let modes = recorded.iter().map(|record| record["mode"].clone());
    (modes.collect(), off)
}

#[test]
fn each_next_session_starts_as_the_last_one_stood_and_a_new_process_as_its_launch_says() {
    let dir = scratch("carried-mode");
    let config = format!("model = \"echo/echo\"\n{SCROLLBACK}");
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "auto", "--no-sandbox"]);
    terminal.trust();
    terminal.wait_for("auto (no sandbox) · echo");
    terminal.submit("before-the-switch");
    until(
        || {
            records(&dir)
                .iter()
                .any(|record| record["type"] == "turn_finished")
        },
        "the turn to end",
        || terminal.shown(),
    );
    // The launch line's flag is spent once the sandbox is back on.
    terminal.submit("/permissions auto");
    terminal.wait_for("● sandbox ready");
    every_next_session_starts_in(&terminal, "auto");
    // Each handed on that Shift+Tab reaches auto without the sandbox.
    // The status line redraws only the cells that change: auto's `a` stays
    // for ask, and ask's for allow. The separator tells auto from auto (no
    // sandbox).
    let both = ["sk", "llow", "read", "auto (no sandbox)", "auto · ", "sk"];
    let (modes, off) = pressed(&dir, &terminal, &both);
    assert_eq!(modes, ["ask", "allow", "read", "auto", "auto", "ask"]);
    assert!(off, "{}", terminal.shown());
    terminal.submit("/permissions auto --no-sandbox");
    terminal.wait_for("auto (no sandbox) · echo");
    every_next_session_starts_in(&terminal, "auto (no sandbox)");
    assert!(terminal.quit(), "{}", terminal.shown());
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("○ ask · echo");
    let (modes, off) = pressed(&dir, &terminal, &["llow", "read", "auto", "sk"]);
    assert_eq!(modes, ["allow", "read", "auto", "ask"]);
    assert!(!off, "{}", terminal.shown());
    assert!(terminal.quit(), "{}", terminal.shown());
}

#[test]
fn a_session_handed_auto_whose_sandbox_broke_does_not_start() {
    let dir = scratch("carried-broken");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "auto"]);
    terminal.trust();
    terminal.wait_for("○ auto · echo");
    fs::create_dir(dir.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join("work/.openclank")).unwrap();
    terminal.submit("/clear");
    terminal.wait_for("openclank: Not run: the sandbox can't protect");
    assert!(!terminal.child.wait().unwrap().success());
}
