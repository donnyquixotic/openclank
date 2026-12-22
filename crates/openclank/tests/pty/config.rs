//! `/config`'s model lines apply to the session that is open.

use std::fs;
use std::net::TcpListener;

use super::{SCROLLBACK, Terminal, failing_server, records, scratch, until};

#[test]
fn a_fallback_model_picked_in_the_session_becomes_its_model_and_not_the_default() {
    let dir = scratch("config-fallback");
    // A port nothing listens on once the listener is dropped.
    let gone = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let endpoint = |id: &str, base_url: &str| {
        format!(
            "[endpoints.{id}]\nprotocol = \"openai_compatible\"\nbase_url = \"{base_url}\"\n\n[[models]]\nendpoint = \"{id}\"\nmodel = \"{id}-m\"\n\n"
        )
    };
    let config = format!(
        "model = \"gone/gone-m\"\n{SCROLLBACK}\n{}{}",
        endpoint("gone", &format!("http://{gone}/v1")),
        endpoint("other", &failing_server())
    );
    fs::write(dir.join("config/config.toml"), config).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · gone-m");
    // Picks the first match for `filter` on the fallback model's line.
    let pick_fallback = |filter: &str| {
        terminal.submit("/config");
        for _ in 0..7 {
            terminal.send(b"\x1b[B");
        }
        terminal.send(b"\r");
        terminal.send(filter.as_bytes());
        terminal.send(b"\r");
        let saved = || fs::read_to_string(dir.join("config/config.toml")).unwrap();
        until(
            || saved().contains("fallback_model") == (filter == "other"),
            "the choice to be saved",
            saved,
        );
        terminal.send(b"\x1b");
    };
    let count = |kind: &str, class: Option<&str>| {
        records(&dir)
            .iter()
            .filter(|record| record["type"] == kind)
            .filter(|record| class.is_none_or(|class| record["class"] == class))
            .count()
    };
    let turn = |text: &str, turns: usize| {
        terminal.submit(text);
        until(
            || count("turn_finished", None) == turns,
            "the turn to end",
            || terminal.shown(),
        );
    };
    pick_fallback("other");
    turn("One.", 1);
    terminal.wait_for("Switched to other/other-m, your fallback model; /model switches back.");
    terminal.wait_for("○ ask · other-m");
    let saved = fs::read_to_string(dir.join("config/config.toml")).unwrap();
    assert!(saved.contains("model = \"gone/gone-m\"\n"), "{saved}");
    terminal.submit("/model gone/gone-m");
    terminal.wait_for("switched to gone/gone-m, from the next turn");
    pick_fallback("none");
    turn("Two.", 2);
    assert_eq!(count("error", Some("fallback")), 1);
    assert!(terminal.quit(), "the session ends cleanly");
}
