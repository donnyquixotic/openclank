//! `/setup` inside a session: setup's questions at the terminal, then the
//! same conversation again, on the model set up, with the key typed shown
//! and kept nowhere but where setup saves it.

use super::*;

/// The key typed at setup's question.
const PASTED: &str = "pasted-key-9876543210";

/// A session on the built-in echo model, in scrollback, trusted.
fn echo_session(dir: &Path) -> Terminal {
    let config = format!("model = \"echo/echo\"\n{SCROLLBACK}");
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let terminal = Terminal::bare(dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    terminal
}

/// Starts `/setup` for the `round`th time, from 0, and answers up to the
/// model's question: a server on this computer, and [`PASTED`] pasted as
/// its key.
fn up_to_the_model(terminal: &Terminal, round: usize) {
    let asked = |question: &str| {
        until(
            || terminal.shown().matches(question).count() > round,
            question,
            || terminal.shown(),
        );
    };
    terminal.submit("/setup");
    asked("Endpoints:");
    terminal.answer("13");
    asked("Base URL");
    terminal.answer(&failing_server());
    asked("nothing for none");
    terminal.send(format!("\x1b[200~{PASTED}\x1b[201~\r").as_bytes());
    asked("Model, as the endpoint names it");
}

/// The files under `dir` that hold `text`.
fn holding(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if fs::read(&path)
                .unwrap()
                .windows(text.len())
                .any(|window| window == text.as_bytes())
            {
                found.push(path);
            }
        }
    }
    found
}

/// How many sessions the data directory holds.
fn sessions(dir: &Path) -> usize {
    fs::read_dir(dir.join("data/sessions")).unwrap().count()
}

/// Sends `text` and waits for the echo model's turn on it to finish.
fn sent(terminal: &Terminal, dir: &Path, text: &str) {
    let before = records(dir)
        .iter()
        .filter(|record| record["type"] == "turn_finished")
        .count();
    terminal.submit(text);
    until(
        || {
            records(dir)
                .iter()
                .filter(|record| record["type"] == "turn_finished")
                .count()
                > before
        },
        "the turn to finish",
        || terminal.shown(),
    );
}

#[test]
fn setup_in_a_session_goes_on_in_it_on_the_model_set_up_and_shows_no_key() {
    let dir = scratch("setup-in-session");
    let mut terminal = echo_session(&dir);
    sent(&terminal, &dir, "the first question");
    up_to_the_model(&terminal, 0);
    terminal.answer("qwen3-coder");
    terminal.wait_for("Save anyway?");
    terminal.answer("y");
    terminal.wait_for("this session now runs on it");
    terminal.wait_for("○ ask · qwen3-coder");
    assert_eq!(sessions(&dir), 1, "the same session opened again");
    let model = json!({"endpoint": "local", "model": "qwen3-coder", "effort": null});
    assert!(
        has(&records(&dir), "model", "model", &model),
        "{:?}",
        records(&dir)
    );
    assert!(
        terminal.shown().matches("the first question").count() >= 3,
        "the conversation shows again: {}",
        terminal.shown()
    );
    let config = fs::read_to_string(dir.join("config/config.toml")).unwrap();
    assert!(config.contains("[endpoints.local]"), "{config}");
    assert!(!terminal.shown().contains(PASTED), "{}", terminal.shown());
    assert_eq!(holding(&dir.join("data"), PASTED), Vec::<PathBuf>::new());
    assert_eq!(
        holding(&dir.join("config"), PASTED).len(),
        1,
        "the key is kept"
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn ctrl_c_ctrl_d_and_esc_at_setup_return_to_the_session_unchanged() {
    let dir = scratch("setup-ended");
    let mut terminal = echo_session(&dir);
    let config = fs::read_to_string(dir.join("config/config.toml")).unwrap();
    for (ended, key) in [b"\x03", b"\x04", b"\x1b"].iter().enumerate() {
        up_to_the_model(&terminal, ended);
        terminal.send(*key);
        until(
            || terminal.shown().matches("nothing was saved").count() > ended,
            "setup to end",
            || terminal.shown(),
        );
        terminal.wait_for("○ ask · echo");
        assert_eq!(
            fs::read_to_string(dir.join("config/config.toml")).unwrap(),
            config
        );
        assert_eq!(sessions(&dir), 1);
    }
    // The key typed before setup ended is masked in the session after it.
    sent(&terminal, &dir, &format!("the key is {PASTED}"));
    assert!(!terminal.shown().contains(PASTED), "{}", terminal.shown());
    assert_eq!(holding(&dir, PASTED), Vec::<PathBuf>::new());
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn setup_returns_to_auto_without_the_sandbox_where_clear_does_not() {
    let dir = scratch("setup-no-sandbox");
    let mut terminal = echo_session(&dir);
    terminal.submit("/permissions auto --no-sandbox");
    terminal.wait_for("The sandbox is off");
    terminal.submit("/setup");
    terminal.wait_for("Endpoints:");
    terminal.send(b"\x1b");
    let after = |text: &str, wanted: &str| {
        let shown = terminal.shown();
        shown
            .rsplit_once(text)
            .is_some_and(|(_, after)| after.contains(wanted))
    };
    until(
        || after("nothing was saved", "auto (no sandbox)"),
        "the same session in auto without the sandbox",
        || terminal.shown(),
    );
    terminal.submit("/clear");
    let headers = || {
        records(&dir)
            .iter()
            .filter(|record| record["type"] == "header")
            .count()
    };
    until(|| headers() == 2, "a second session", || terminal.shown());
    // What the new session drew since its start.
    until(
        || after("OpenClank v", "ask · echo"),
        "a new session as the program started",
        || terminal.shown(),
    );
    assert!(!after("OpenClank v", "no sandbox"), "{}", terminal.shown());
    assert!(terminal.quit(), "the session ends cleanly");
}
