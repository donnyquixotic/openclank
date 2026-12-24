//! Keys the terminal sends as escape sequences reach the interface: Shift+Tab
//! switches the mode in turn, and Esc twice clears
//! a draft into the history, where Up and Ctrl+R find it, the `/` menu
//! completes and sends a command, `/permissions add` and `remove` typed
//! key by key say what they did, and Ctrl+Z leaves the screen and draws it
//! again once continued.

use super::*;
use crate::endpoint::{fixture_config, serve};

/// Each message the session in `dir` has recorded, in order.
fn sent(dir: &Path) -> Vec<Value> {
    records(dir)
        .into_iter()
        .filter(|record| record["type"] == "user_input")
        .map(|record| record["text"].clone())
        .collect()
}

/// A stream whose reply is `text`.
fn reply(text: &str) -> String {
    let chunk =
        json!({"choices": [{"index": 0, "delta": {"content": text}, "finish_reason": "stop"}]});
    format!("data: {chunk}\n\ndata: [DONE]\n\n")
}

/// Each mode the session in `dir` has recorded switching to, in order.
fn modes(dir: &Path) -> Vec<Value> {
    records(dir)
        .into_iter()
        .filter(|record| record["type"] == "mode")
        .map(|record| record["mode"].clone())
        .collect()
}

#[test]
fn shift_tab_switches_the_mode_in_turn_and_after_no_sandbox_reaches_both_autos() {
    let dir = scratch("shift-tab");
    let (port, _server) = serve(Vec::<String>::new());
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--mode", "auto", "--no-sandbox"]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    let started = modes(&dir).len();
    // The status line redraws only the cells that change: auto's `a`
    // stays for ask, and ask's for allow. The separator tells auto from
    // the start's auto (no sandbox).
    for drawn in ["auto · ", "sk", "llow", "read", "sandbox is off"] {
        let before = terminal.shown().len();
        // Shift+Tab.
        terminal.send(b"\x1b[Z");
        until(
            || terminal.shown()[before..].contains(drawn),
            &format!("the press to show {drawn}"),
            || terminal.shown(),
        );
    }
    until(
        || modes(&dir).len() == started + 5,
        "the five switches to be recorded",
        || format!("{:?}", modes(&dir)),
    );
    assert_eq!(
        modes(&dir)[started..],
        ["auto", "ask", "allow", "read", "auto"].map(|mode| json!(mode))
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn esc_twice_clears_a_draft_that_up_and_ctrl_r_bring_back() {
    let dir = scratch("history-keys");
    let (port, _server) = serve(vec![reply("One."), reply("Two.")]);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::arguments(&dir, &[]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal.send(b"a draft");
    // Two presses, as a person makes them, so the terminal sends each Esc
    // on its own.
    for _ in 0..2 {
        thread::sleep(Duration::from_millis(150));
        terminal.send(b"\x1b");
    }
    thread::sleep(Duration::from_millis(150));
    // Enter on the cleared input sends nothing; Up brings the draft back.
    terminal.send(b"\r");
    terminal.send(b"\x1b[A");
    terminal.send(b"\r");
    terminal.wait_for("One.");
    // Ctrl+R, a query, Enter to take the match, Enter to send it.
    terminal.send(b"\x12dra");
    terminal.send(b"\r");
    terminal.send(b"\r");
    terminal.wait_for("Two.");
    assert_eq!(sent(&dir), [json!("a draft"), json!("a draft")]);
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn the_menu_lists_your_skills_completes_with_tab_and_waits_for_plans_task() {
    let dir = scratch("slash-menu");
    let (port, _server) = serve(vec![reply("Drafted."), reply("A plan.")]);
    fs::write(
        dir.join("config/config.toml"),
        format!("{SCROLLBACK}{}", fixture_config(port)),
    )
    .unwrap();
    let skill = dir.join("config/skills/release-notes");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: release-notes\ndescription: |\n  draft release notes\n  from the merged pull requests\n---\n",
    )
    .unwrap();
    let mut terminal = Terminal::arguments(&dir, &[]);
    terminal.trust();
    terminal.wait_for("· Small ·");
    // Your skill shows with the first line of what it's for.
    terminal.send(b"/rel");
    terminal.wait_for("/release-notes  draft release notes");
    terminal.send(b"\x7f\x7f\x7f\x7f");
    terminal.send(b"/ini\t\r");
    terminal.wait_for("Drafted.");
    // Enter on `/plan` puts it in the input, to wait for the task.
    terminal.send(b"/pl\r");
    terminal.send(b"look\r");
    terminal.wait_for("A plan.");
    let sent = sent(&dir);
    let [init, plan] = &sent[..] else {
        panic!("two messages, not {sent:?}");
    };
    assert!(
        init.as_str().unwrap().starts_with("Write an AGENTS.md"),
        "{init}"
    );
    assert!(plan.as_str().unwrap().ends_with("The task: look"), "{plan}");
    assert!(terminal.quit(), "the session ends cleanly");
}

/// Types `text` a key at a time, as a person does, so the `/` menu sees
/// each one.
fn type_keys(terminal: &Terminal, text: &str) {
    for key in text.bytes() {
        terminal.send(&[key]);
        thread::sleep(Duration::from_millis(10));
    }
}

/// The project's rules file of the session in `dir`, empty before one is
/// written.
fn project_rules(dir: &Path) -> String {
    fs::read_dir(dir.join("data/projects"))
        .into_iter()
        .flatten()
        .filter_map(|project| fs::read_to_string(project.unwrap().path().join("rules.toml")).ok())
        .collect()
}

#[test]
fn permissions_add_and_remove_typed_key_by_key_say_what_they_did() {
    let dir = scratch("permissions-add");
    fs::write(
        dir.join("config/config.toml"),
        format!("{SCROLLBACK}model = \"echo/echo\"\n"),
    )
    .unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("? for help");
    // Straight through, the menu open until the space.
    type_keys(&terminal, "/permissions add git status\r");
    terminal.wait_for("Added allow rule: git status");
    assert_eq!(project_rules(&dir), "allow = [\"git status\"]\n");
    type_keys(&terminal, "/permissions add git status\r");
    terminal.wait_for("Not added: `git status` is already an allow rule of yours");
    assert_eq!(project_rules(&dir), "allow = [\"git status\"]\n");
    // Tab completes the name from the menu, then the words.
    type_keys(&terminal, "/perm\tremove git status\r");
    terminal.wait_for("Removed allow rule: git status");
    assert_eq!(project_rules(&dir), "allow = []\n");
    type_keys(&terminal, "/permissions add\r");
    terminal.wait_for("`/permissions add` isn't one of its forms.");
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn ctrl_z_leaves_the_screen_and_draws_it_again_once_continued() {
    let dir = scratch("suspend");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("? for help");
    let entered = |terminal: &Terminal| terminal.written().matches("\x1b[?1049h").count();
    let before = entered(&terminal);
    let left = |terminal: &Terminal| terminal.written().matches("\x1b[?1049l").count();
    let left_before = left(&terminal);
    terminal.send(b"\x1a");
    until(
        || left(&terminal) > left_before,
        "the screen to be left",
        || terminal.written(),
    );
    // This terminal's session leads its own process group, which Linux
    // treats as orphaned and doesn't stop; where it is stopped, this is
    // `fg`.
    let pid = terminal.child.process_id().unwrap().to_string();
    let continued = std::process::Command::new("kill")
        .args(["-CONT", &pid])
        .status()
        .unwrap();
    assert!(continued.success());
    until(
        || entered(&terminal) == before + 1,
        "the screen to be drawn again",
        || terminal.written(),
    );
    assert!(!terminal.cooked(), "raw mode again");
    assert!(
        !terminal.written().contains("OpenClank is suspended"),
        "a session leader isn't stopped: {}",
        terminal.written()
    );
    assert!(
        !terminal.shown().contains("openclank --continue"),
        "{}",
        terminal.shown()
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn a_burst_typed_over_the_plans_offer_is_sent_whole_and_accepts_nothing() {
    let dir = scratch("plan-burst");
    let (port, _server) = serve(vec![reply("1. Add x."), reply("Held."), reply("Done.")]);
    fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal.submit("/plan add x");
    // Drawn cell by cell, so its spaces aren't all written.
    until(
        || {
            terminal
                .shown()
                .replace(' ', "")
                .contains("No,keepplanning")
        },
        "the plan to be offered",
        || terminal.shown(),
    );
    // The Down between them moves nothing the Enter could pick.
    terminal.send(b"hold on\x1b[B\r");
    until(
        || sent(&dir).last().is_some_and(|text| text == "hold on"),
        "the whole burst to be sent",
        || terminal.shown(),
    );
    assert_eq!(modes(&dir).last().unwrap(), "read", "still planning");
    let offers = || {
        terminal
            .shown()
            .replace(' ', "")
            .matches("Accepttheplan?")
            .count()
    };
    until(
        || offers() == 2,
        "the plan to be offered again",
        || terminal.shown(),
    );
    // Deleting what was typed gives Enter back to the offer.
    terminal.send(b"no\x7f\x7f\r");
    until(
        || modes(&dir).last().is_some_and(|mode| mode != "read"),
        "the plan to be accepted",
        || terminal.shown(),
    );
    assert_eq!(sent(&dir).len(), 3, "\"no\" wasn't sent");
    assert!(terminal.quit(), "the session ends cleanly");
}
