//! Keys the terminal sends as escape sequences reach the interface: Shift+Tab
//! goes through the modes and auto without the sandbox, and Esc twice
//! clears a draft into the history, where Up and Ctrl+R find it, the `/` menu
//! completes and sends a command, `/permissions add` and `remove` typed
//! key by key say what they did, and Ctrl+Z leaves the screen and draws it
//! again once continued.

use super::*;
use crate::endpoint::{fixture_config, serve, shell_call};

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

/// Presses Shift+Tab once for each of `drawn`, waiting for the status line
/// to draw it. The line redraws only the cells that change: the `a` of auto
/// stays for ask, and that of ask for allow.
pub(super) fn shift_tab(terminal: &Terminal, drawn: &[&str]) {
    for drawn in drawn {
        let before = terminal.shown().len();
        terminal.send(b"\x1b[Z");
        until(
            || terminal.shown()[before..].contains(drawn),
            &format!("the status line to show {drawn}"),
            || terminal.shown(),
        );
    }
}

/// How often `terminal` was told the sandbox is off, in scrollback, which
/// draws each line once.
fn told_off(terminal: &Terminal) -> usize {
    terminal.shown().matches("The sandbox is off").count()
}

#[test]
fn shift_tab_goes_through_the_modes_and_auto_without_the_sandbox() {
    for (name, args, start) in [
        ("shift-tab", &[][..], &["llow", "read", "auto"][..]),
        (
            "shift-tab-off",
            &["--mode", "auto", "--no-sandbox"],
            &["sk", "llow", "read", "auto"],
        ),
    ] {
        let dir = scratch(name);
        let config = format!("model = \"echo/echo\"\n{SCROLLBACK}");
        fs::write(dir.join("config/config.toml"), &config).unwrap();
        let mut terminal = Terminal::arguments(&dir, args);
        terminal.trust();
        terminal.wait_for("· echo ·");
        let (recorded, told) = (modes(&dir).len(), told_off(&terminal));
        shift_tab(&terminal, start);
        assert_eq!(told_off(&terminal), told, "{}", terminal.shown());
        shift_tab(&terminal, &["(no sandbox)"]);
        assert_eq!(told_off(&terminal), told + 1, "{}", terminal.shown());
        shift_tab(&terminal, &["sk", "llow", "read", "auto"]);
        assert_eq!(told_off(&terminal), told + 1, "{}", terminal.shown());
        shift_tab(&terminal, &["(no sandbox)"]);
        assert_eq!(told_off(&terminal), told + 2, "{}", terminal.shown());
        let lap = ["ask", "allow", "read", "auto", "auto"].map(Value::from);
        assert_eq!(
            modes(&dir)[recorded..],
            [&lap[5 - start.len() - 1..], &lap].concat()
        );
        // Nothing of it is kept for the next session.
        assert_eq!(
            fs::read_to_string(dir.join("config/config.toml")).unwrap(),
            config
        );
        assert!(terminal.quit(), "the session ends cleanly");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn shift_tab_passes_over_auto_where_there_is_no_sandbox() {
    let dir = scratch("shift-tab-unavailable");
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\n{SCROLLBACK}"),
    )
    .unwrap();
    let mut terminal = Terminal::with_path(&dir, std::ffi::OsStr::new("/nonexistent"));
    terminal.trust();
    terminal.wait_for("· echo ·");
    let recorded = modes(&dir).len();
    shift_tab(&terminal, &["llow", "read"]);
    // The press that finds out says why and stays in read.
    shift_tab(&terminal, &["bubblewrap isn't installed"]);
    shift_tab(&terminal, &["(no sandbox)", "sk", "llow", "read"]);
    shift_tab(&terminal, &["(no sandbox)"]);
    let lap = ["allow", "read", "auto", "ask"].map(Value::from);
    assert_eq!(modes(&dir)[recorded..], [&lap[..], &lap[..3]].concat());
    assert_eq!(
        terminal
            .shown()
            .matches("error: sandbox unavailable")
            .count(),
        1,
        "{}",
        terminal.shown()
    );
    assert!(terminal.quit(), "the session ends cleanly");
}

/// A `PATH` for `dir` with what its commands need and no bubblewrap.
#[cfg(target_os = "linux")]
fn without_bubblewrap(dir: &Path) -> std::ffi::OsString {
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    for program in ["sh", "sleep"] {
        std::os::unix::fs::symlink(Path::new("/bin").join(program), bin.join(program)).unwrap();
    }
    bin.into_os_string()
}

#[cfg(target_os = "linux")]
#[test]
fn a_command_writes_outside_the_folder_only_where_the_status_line_says_no_sandbox() {
    for (name, sandbox) in [("cycle-write", true), ("cycle-write-bare", false)] {
        let dir = scratch(name);
        let outside = dir.join("outside");
        let write = shell_call(&format!("echo x > '{}'", outside.display()));
        let (port, _server) = serve(vec![write.clone(), reply("One."), write, reply("Two.")]);
        fs::write(dir.join("config/config.toml"), fixture_config(port)).unwrap();
        let path = if sandbox {
            std::env::var_os("PATH").unwrap()
        } else {
            without_bubblewrap(&dir)
        };
        let mut terminal = Terminal::with_path(&dir, &path);
        terminal.trust();
        terminal.wait_for("· Small ·");
        shift_tab(&terminal, &["llow", "read"]);
        if sandbox {
            shift_tab(&terminal, &["auto"]);
            terminal.submit("first");
            terminal.wait_for("One.");
            assert!(!outside.exists(), "{}", terminal.shown());
        } else {
            shift_tab(&terminal, &["bubblewrap isn't installed"]);
        }
        shift_tab(&terminal, &["(no sandbox)"]);
        terminal.submit("second");
        terminal.wait_for(if sandbox { "Two." } else { "One." });
        assert!(outside.exists(), "{}", terminal.shown());
        assert!(terminal.quit(), "the session ends cleanly");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_agent_in_auto_is_back_in_the_sandbox_after_a_press_or_the_status_says_it_is_off() {
    for (name, sandbox) in [("cycle-agent", true), ("cycle-agent-bare", false)] {
        let dir = scratch(name);
        let outside = dir.join("outside");
        let arguments = json!({ "agent": "explorer", "task": "Look." }).to_string();
        let delegate = json!({"choices": [{
            "index": 0,
            "delta": {"tool_calls": [{
                "index": 0,
                "id": "call-1",
                "type": "function",
                "function": {"name": "delegate", "arguments": arguments},
            }]},
            "finish_reason": "tool_calls",
        }]});
        let (port, _server) = serve(vec![
            format!("data: {delegate}\n\ndata: [DONE]\n\n"),
            reply("Waiting."),
            reply("Heard."),
        ]);
        // The agent's first command waits for the press.
        let (agents, _agents) = serve(vec![
            shell_call("until [ -e pressed ]; do sleep 0.05; done"),
            shell_call(&format!("echo x > '{}'", outside.display())),
            reply("Looked."),
        ]);
        let config = fixture_config(port);
        let (_, tables) = config.split_once("[endpoints").unwrap();
        let agents = fixture_config(agents).replace("fixture\"", "agents\"");
        let (_, agents) = agents.split_once("[endpoints.fixture]").unwrap();
        fs::write(
            dir.join("config/config.toml"),
            format!(
                "model = \"fixture/small\"\n[roles]\nagents = \"agents/small\"\n[endpoints{tables}\n[endpoints.agents]{agents}"
            ),
        )
        .unwrap();
        let mut command = CommandBuilder::new(env!("CARGO_BIN_EXE_openclank"));
        command.args(["--mode", "auto", "--no-sandbox"]);
        if !sandbox {
            command.env("PATH", without_bubblewrap(&dir));
        }
        let mut terminal = Terminal::spawned(&dir, command);
        terminal.trust();
        terminal.wait_for("· Small ·");
        terminal.submit("go");
        terminal.wait_for("Waiting.");
        until(
            || {
                records(&dir)
                    .iter()
                    .any(|record| record["type"] == "tool_intent" && record["tool"] == "shell")
            },
            "the agent's command to start",
            || terminal.shown(),
        );
        shift_tab(&terminal, &["sk"]);
        terminal.submit("/config");
        terminal.wait_for("fullscreen");
        terminal.send(b"\t");
        let status = if sandbox {
            "checkedwhenyouswitchtoauto"
        } else {
            "off:autorunscommandsasyou"
        };
        // Only cells that change are drawn, so spaces may not be.
        until(
            || terminal.shown().replace(' ', "").contains(status),
            "the Status tab's line on the sandbox",
            || terminal.shown(),
        );
        terminal.send(b"\x1b");
        fs::write(dir.join("work/pressed"), "").unwrap();
        terminal.wait_for("Heard.");
        assert_eq!(outside.exists(), !sandbox, "{}", terminal.shown());
        assert!(terminal.quit(), "the session ends cleanly");
    }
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
