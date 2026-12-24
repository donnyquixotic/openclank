//! The lines a session starts with: the version and the folder alone, with
//! `--no-sandbox` told on the trust screen before them.

use super::*;
use crate::endpoint::{fixture_config, serve};

/// The start lines of a session in `dir` started with `args`, once the
/// status line is drawn.
fn started(name: &str, args: &[&str]) -> Terminal {
    let dir = scratch(name);
    let (port, _server) = serve(Vec::<String>::new());
    fs::write(
        dir.join("config/config.toml"),
        format!("{SCROLLBACK}{}", fixture_config(port)),
    )
    .unwrap();
    fs::write(dir.join("work/AGENTS.md"), "Run the tests.\n").unwrap();
    let terminal = Terminal::arguments(&dir, args);
    terminal.trust();
    terminal.wait_for("· Small ·");
    terminal
}

#[test]
fn a_start_shows_the_version_alone_and_the_trust_screen_tells_of_no_sandbox() {
    let mut terminal = started("start-ask", &[]);
    terminal.wait_for(&format!("openclank v{}", env!("CARGO_PKG_VERSION")));
    let shown = terminal.shown();
    for gone in [
        "● model",
        "● project",
        "checked when",
        "/init",
        "--no-sandbox",
    ] {
        assert!(!shown.contains(gone), "{gone}: {shown}");
    }
    assert!(terminal.quit(), "the session ends cleanly");
    let mut terminal = started("start-ask-flag", &["--no-sandbox"]);
    let shown = terminal.shown();
    assert!(shown.contains("ask"), "{shown}");
    assert!(!shown.contains("sandbox is off"), "{shown}");
    assert!(terminal.quit(), "the session ends cleanly");
    let mut terminal = started("start-auto", &["--mode", "auto", "--no-sandbox"]);
    let shown = terminal.shown();
    assert!(shown.contains("--no-sandbox"), "{shown}");
    assert!(shown.contains("auto (no sandbox)"), "{shown}");
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn a_saved_auto_without_the_sandbox_shows_at_each_start_and_puts_it_on_the_key() {
    let dir = scratch("start-saved");
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\nmode = \"auto-no-sandbox\"\n{SCROLLBACK}"),
    )
    .unwrap();
    let mut terminal = Terminal::bare(&dir);
    // The trust screen is drawn cell by cell, so its spaces aren't written.
    terminal.wait_for("Security");
    let asked = terminal.shown().replace(' ', "");
    assert!(
        asked.contains("Sandboxoff,asmodeinconfig.tomlasks"),
        "{asked}"
    );
    terminal.trust();
    terminal.wait_for("○ auto (no sandbox) · echo");
    terminal.wait_for("The sandbox is off: commands run as you, without asking.");
    assert!(terminal.quit(), "the session ends cleanly");
    let mut terminal = Terminal::arguments(&dir, &["--mode", "ask"]);
    terminal.wait_for("○ ask · echo");
    assert!(!terminal.shown().contains("sandbox is off"));
    let drawn = ["llow", "read", "auto (no sandbox)"];
    let (modes, _) = resume::pressed(&dir, &terminal, &drawn);
    assert_eq!(modes, ["allow", "read", "auto"]);
    terminal.wait_for("The sandbox is off: commands run as you, without asking.");
    assert!(terminal.quit(), "the session ends cleanly");
}

#[test]
fn auto_without_the_sandbox_saved_in_a_session_stays_off_the_key_until_the_next_start() {
    let dir = scratch("start-saved-later");
    let config = dir.join("config/config.toml");
    fs::write(&config, format!("model = \"echo/echo\"\n{SCROLLBACK}")).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo");
    terminal.submit("/config");
    // The mode's line, then the last of its choices, from ask.
    terminal.send(b"\x1b[B\r\x1b[B\x1b[B\x1b[B\r");
    let saved = || fs::read_to_string(&config).unwrap();
    until(
        || saved().contains("mode = \"auto-no-sandbox\""),
        "the mode to be saved",
        saved,
    );
    // Typing closes the panel.
    let starts = || terminal.shown().matches("openclank v").count();
    let before = starts();
    terminal.submit("/clear");
    until(
        || starts() > before,
        "the next session",
        || terminal.shown(),
    );
    let drawn = ["llow", "read", "auto", "sk"];
    let (modes, off) = resume::pressed(&dir, &terminal, &drawn);
    assert_eq!(modes, ["allow", "read", "auto", "ask"]);
    assert!(!off, "{}", terminal.shown());
    assert!(terminal.quit(), "the session ends cleanly");
}

/// `openclank` with `args` where the shell command `place` puts it, from
/// `dir`'s `work` folder, with `mode` as the saved mode.
fn started_at(dir: &Path, place: &str, mode: &str, args: &[&str]) -> Terminal {
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\nmode = \"{mode}\"\n{SCROLLBACK}"),
    )
    .unwrap();
    let mut command = CommandBuilder::new("sh");
    command.args([
        "-c",
        &format!("{place} && exec \"$0\" \"$@\""),
        env!("CARGO_BIN_EXE_openclank"),
    ]);
    command.args(args);
    Terminal::spawned(dir, command)
}

/// Puts a start in your home folder.
const AT_HOME: &str = "export HOME=\"$PWD\"";

/// Puts a start at a root.
const AT_ROOT: &str = "cd /";

#[test]
fn a_start_in_auto_at_home_or_a_root_is_refused_before_it_asks_about_trust() {
    for place in [AT_HOME, AT_ROOT] {
        for (mode, args) in [("ask", &["--mode", "auto"][..]), ("auto", &[])] {
            let dir = scratch("start-wide");
            let mut terminal = started_at(&dir, place, mode, args);
            terminal.wait_for("openclank: Auto's sandbox can't protect your home folder or a root");
            assert!(!terminal.child.wait().unwrap().success());
            assert!(!terminal.shown().contains("Trust"), "{}", terminal.shown());
            assert!(!dir.join("data/trusted-folders.json").exists());
            assert_eq!(records(&dir), Vec::<Value>::new());
        }
    }
}

#[test]
fn a_start_in_auto_without_the_sandbox_at_home_or_a_root_says_what_edits_reach() {
    let flag = &["--mode", "auto", "--no-sandbox"][..];
    let (asked, saved) = (
        "Sandboxoff,as--no-sandboxasked.",
        "Sandboxoff,asmodeinconfig.tomlasks.",
    );
    for (place, mode, args, row, warning) in [
        (AT_HOME, "ask", flag, asked, "This is your home folder"),
        (
            AT_HOME,
            "auto-no-sandbox",
            &[],
            saved,
            "This is your home folder",
        ),
        (AT_ROOT, "ask", flag, asked, "This is a root folder"),
        (
            AT_ROOT,
            "auto-no-sandbox",
            &[],
            saved,
            "This is a root folder",
        ),
    ] {
        let dir = scratch("start-wide-off");
        let mut terminal = started_at(&dir, place, mode, args);
        terminal.wait_for("Security");
        // The trust screen is drawn cell by cell, so its spaces aren't
        // written.
        let row = format!("{row}{}.", warning.replace(' ', ""));
        let shown = terminal.shown().replace(' ', "");
        assert!(shown.contains(&row), "{shown}");
        terminal.trust();
        terminal.wait_for("○ auto (no sandbox) · echo");
        terminal.wait_for(&format!("without asking. {warning}, so"));
        let shown = terminal.shown();
        assert_eq!(shown.matches("The sandbox is off").count(), 1, "{shown}");
        assert!(terminal.quit(), "the session ends cleanly");
    }
}

#[test]
fn at_home_shift_tab_and_each_next_session_keep_auto_without_the_sandbox() {
    let dir = scratch("home-keys");
    let args = ["--mode", "auto", "--no-sandbox"];
    let mut terminal = started_at(&dir, AT_HOME, "ask", &args);
    terminal.trust();
    terminal.wait_for("○ auto (no sandbox) · echo");
    // The press to auto stays, saying why once, and later laps skip it.
    terminal.send(b"\x1b[Z");
    let refused = || {
        let records = records(&dir);
        records
            .iter()
            .filter(|record| record["type"] == "error")
            .count()
    };
    terminal.wait_for("Auto's sandbox can't protect your home folder");
    let lap = ["ask", "llow", "read", "auto (no sandbox)"];
    let (modes, off) = resume::pressed(&dir, &terminal, &[lap, lap].concat());
    let lap = ["ask", "allow", "read", "auto"];
    assert_eq!(modes, [lap, lap].concat());
    assert!(off, "{}", terminal.shown());
    assert_eq!(refused(), 1);
    // A typed switch is refused too, and changes nothing.
    terminal.submit("/permissions auto");
    until(|| refused() == 2, "the refusal", || terminal.shown());
    // One to the mode in force says nothing new.
    let warned = || terminal.shown().matches("The sandbox is off").count();
    let before = warned();
    terminal.submit("/permissions auto --no-sandbox");
    terminal.submit("before-the-switch");
    terminal.wait_for("● done");
    assert_eq!(warned(), before);
    resume::every_next_session_starts_in(&terminal, "auto (no sandbox)");
    assert!(terminal.quit(), "the session ends cleanly");
}

/// The trust question for `dir`'s `work` folder, a repository, asked from
/// its `sub` folder with `path` as the `PATH`, of a start with `args`.
#[cfg(target_os = "linux")]
fn asked_from_a_subfolder(dir: &Path, path: &std::ffi::OsStr, args: &[&str]) -> Terminal {
    fs::create_dir_all(dir.join("work/.git")).unwrap();
    fs::write(dir.join("work/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::create_dir_all(dir.join("work/sub")).unwrap();
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut command = CommandBuilder::new("sh");
    command.args([
        "-c",
        "cd sub && path=$1 && shift && PATH=\"$path\" exec \"$0\" \"$@\"",
        env!("CARGO_BIN_EXE_openclank"),
    ]);
    command.arg(path);
    command.args(args);
    let terminal = Terminal::spawned(dir, command);
    terminal.wait_for("Trust");
    terminal
}

#[cfg(target_os = "linux")]
#[test]
fn the_trust_question_never_runs_a_bubblewrap_inside_the_folder_it_asks_about() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = scratch("trust-planted");
    let planted = dir.join("work/bin");
    fs::create_dir_all(&planted).unwrap();
    let ran = dir.join("ran");
    fs::write(
        planted.join("bwrap"),
        format!("#!/bin/sh\n: > {}\n", ran.display()),
    )
    .unwrap();
    fs::set_permissions(planted.join("bwrap"), fs::Permissions::from_mode(0o755)).unwrap();
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(planted).chain(std::env::split_paths(&inherited)))
            .unwrap();
    let terminal = asked_from_a_subfolder(&dir, &path, &[]);
    terminal.wait_for("Security");
    assert!(!ran.exists(), "the folder's bwrap ran");
    // The sandbox outside the folder works, so nothing is said of it.
    let shown = terminal.shown();
    assert!(
        !shown.contains("unavailable") && !shown.contains("works:"),
        "{shown}"
    );
    terminal.send(b"\x1b");
    terminal.wait_for("is not trusted; nothing was started");
}

#[cfg(target_os = "linux")]
#[test]
fn the_trust_question_says_when_the_sandbox_is_unavailable_but_not_of_a_start_without_it() {
    let missing = std::ffi::OsStr::new("/nonexistent");
    // The flag says nothing of a start in ask.
    let unavailable: [&[&str]; 2] = [&[], &["--no-sandbox"]];
    for args in unavailable {
        let dir = scratch("trust-unavailable");
        let terminal = asked_from_a_subfolder(&dir, missing, args);
        terminal.wait_for("unavailable:");
        terminal.wait_for("--no-sandbox,");
        assert!(!terminal.shown().contains("Sandbox off"));
        terminal.send(b"\x1b");
        terminal.wait_for("is not trusted; nothing was started");
    }
    let dir = scratch("trust-off");
    let off = asked_from_a_subfolder(&dir, missing, &["--mode", "auto", "--no-sandbox"]);
    off.wait_for("Security");
    assert!(!off.shown().contains("unavailable:"), "{}", off.shown());
}

/// Breaks the project configuration in `dir`'s `work` folder, and returns
/// what is said of it then.
pub(super) fn broken_rules(dir: &Path) -> String {
    let config = dir.join("work/.openclank/config.toml");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, "exclude = []\n<<<<<<< HEAD\n").unwrap();
    let file = fs::canonicalize(config).unwrap();
    format!("openclank: {}, line 2: ", file.display())
}

const NOT_STARTED: &str = "; nothing was started. Fix the file and run again.";

#[test]
fn a_broken_rules_file_starts_no_session_new_or_continued() {
    let dir = scratch("rules-broken");
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\n{SCROLLBACK}"),
    )
    .unwrap();
    let mut first = Terminal::bare(&dir);
    first.trust();
    first.wait_for("○ ask · echo · $0");
    first.submit("Hello.");
    first.wait_for("● done");
    assert!(first.quit());
    let before = records(&dir);
    let said = broken_rules(&dir);
    for args in [&[][..], &["--continue"]] {
        let mut terminal = Terminal::arguments(&dir, args);
        terminal.wait_for(NOT_STARTED);
        assert_eq!(terminal.child.wait().unwrap().exit_code(), 1, "{args:?}");
        assert!(terminal.shown().starts_with(&said), "{}", terminal.shown());
        assert!(terminal.cooked());
    }
    assert_eq!(records(&dir), before);
}

#[test]
fn clear_after_a_rules_file_broke_ends_with_what_is_wrong_on_the_terminal() {
    let dir = scratch("rules-broken-clear");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.trust();
    terminal.wait_for("○ ask · echo · $0");
    let said = broken_rules(&dir);
    terminal.submit("/clear");
    terminal.wait_for(NOT_STARTED);
    assert_eq!(terminal.child.wait().unwrap().exit_code(), 1);
    let written = terminal.written();
    let left = written.rfind("\x1b[?1049l").unwrap();
    assert!(written[left..].contains(&said), "{written}");
    assert!(terminal.cooked());
}
