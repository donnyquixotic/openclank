//! What the interface draws on its own: nothing while nothing runs; while
//! only a background command runs, an open `/tasks` once a second with the
//! command's time and mark moved on; and in the dark theme, the working
//! mark's fade, a cell at a time.

use super::*;
use crate::endpoint::{fixture_config, serve};

/// A stream of one chunk, `delta`, that finishes for `reason`.
fn stream(delta: &Value, reason: &str) -> String {
    let chunk = json!({"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// A stream whose one call starts `command` in the background.
fn background_call(command: &str) -> String {
    let arguments = json!({ "command": command, "background": true }).to_string();
    let call = json!({"tool_calls": [{
        "index": 0,
        "id": "call-1",
        "type": "function",
        "function": {"name": "shell", "arguments": arguments},
    }]});
    stream(&call, "tool_calls")
}

/// The seconds of the last `running <seconds>s` shown in `text`.
fn last_running(text: &str) -> Option<u64> {
    let (_, after) = text.rsplit_once("running ")?;
    after.split_once('s')?.0.parse().ok()
}

/// Whether `bytes` draw the working mark `•` in bold and dim both.
fn moved(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    ["\x1b[1m•", "\x1b[2m•"]
        .iter()
        .all(|drawn| text.contains(drawn))
}

#[test]
fn nothing_running_draws_nothing_and_a_background_command_moves_an_open_tasks() {
    let dir = scratch("activity");
    let reply = stream(&json!({ "content": "Started." }), "stop");
    let (port, _server) = serve(vec![background_call("sleep 300"), reply]);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "full-auto", "--no-sandbox"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    thread::sleep(Duration::from_millis(500));
    let idle = terminal.output.lock().unwrap().len();
    thread::sleep(Duration::from_millis(2500));
    let drawn = terminal.output.lock().unwrap()[idle..].to_vec();
    assert!(
        drawn.is_empty(),
        "nothing runs, yet {} bytes were drawn",
        drawn.len()
    );
    terminal.submit("Start the server.");
    terminal.wait_for("Started.");
    terminal.wait_for("○ full-auto (no sandbox)");
    // Ctrl+T.
    terminal.send(b"\x14");
    terminal.wait_for("running ");
    let opened = terminal.shown().len();
    let first = last_running(&terminal.shown()).unwrap();
    assert!(first < 8, "/tasks opened {first}s into the command");
    // Each second redraws the cells that changed: the mark, with the space
    // after it, and the time's digit.
    let ticks = [first + 1, first + 2].map(|second| format!("• {second}"));
    until(
        || {
            let since = &terminal.shown()[opened..];
            since
                .find(&ticks[0])
                .is_some_and(|one| since[one..].contains(&ticks[1]))
        },
        "the command's time to move on by two seconds",
        || terminal.shown(),
    );
    let bytes = terminal.output.lock().unwrap().clone();
    assert!(moved(&bytes), "{}", String::from_utf8_lossy(&bytes));
    assert!(terminal.quit(), "the session ends cleanly");
}

/// The most bytes a second the terminal may receive while only the fading
/// working mark moves: a redraw of its cell each 100 ms is a few hundred;
/// one of the whole screen each step is many times this.
const FADE_BYTES_A_SECOND: usize = 1024;

#[test]
fn while_a_background_command_runs_in_the_dark_theme_the_fade_writes_little() {
    let dir = scratch("activity-fade");
    let reply = stream(&json!({ "content": "Started." }), "stop");
    let (port, _server) = serve(vec![background_call("sleep 300"), reply]);
    let config = format!("theme = \"dark\"\n{}", fixture_config(port));
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "full-auto", "--no-sandbox"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal.submit("Start the server.");
    terminal.wait_for("Started.");
    terminal.wait_for("ctrl+t tasks");
    thread::sleep(Duration::from_millis(500));
    let before = terminal.output.lock().unwrap().len();
    let seconds = 3;
    thread::sleep(Duration::from_secs(seconds));
    let drawn = terminal.output.lock().unwrap()[before..].to_vec();
    let fades = String::from_utf8_lossy(&drawn).matches('•').count();
    assert!(fades >= 10, "the mark faded {fades} times in {seconds}s");
    let rate = drawn.len() / usize::try_from(seconds).unwrap();
    assert!(
        rate < FADE_BYTES_A_SECOND,
        "{rate} bytes a second while only the mark fades: {}",
        String::from_utf8_lossy(&drawn)
    );
    assert!(terminal.quit(), "the session ends cleanly");
}
