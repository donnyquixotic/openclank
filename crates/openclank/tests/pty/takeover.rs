//! A session open in another terminal: resuming it takes it over, the
//! other terminal ending it as a quit does, and one that doesn't let go in
//! time leaves a copy to work in.

use std::process::{Command, Output, Stdio};

use rustix::process::{Pid, Signal, kill_process};

use super::*;

/// What the terminal that held a session says once another took it over.
const MOVED: &str = "This session moved to another terminal.";

/// What a copy opened in place of a session that wasn't let go says, in
/// words the screen's width doesn't wrap.
const COPY: &str = "that didn't let go";

/// Runs `openclank exec` with `args` on the built-in echo model in `dir`.
fn exec(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_openclank"))
        .env_clear()
        .env("HOME", dir)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("OPENCLANK_CONFIG_DIR", dir.join("config"))
        .env("OPENCLANK_DATA_DIR", dir.join("data"))
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .current_dir(dir.join("work"))
        .arg("exec")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// A session with one question in it, made by `exec` in a folder trusted
/// by a first terminal that `--continue` opened it in, which holds it.
fn holding(name: &str) -> (PathBuf, Terminal) {
    let dir = scratch(name);
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\n{SCROLLBACK}"),
    )
    .unwrap();
    assert!(exec(&dir, &["the first question"]).status.success());
    let holder = Terminal::arguments(&dir, &["--continue"]);
    holder.trust();
    opened(&holder);
    (dir, holder)
}

/// Waits for `terminal` to show the session's question as typed and
/// answered.
fn opened(terminal: &Terminal) {
    until(
        || terminal.shown().matches("the first question").count() >= 2,
        "the earlier conversation",
        || terminal.shown(),
    );
}

/// The folder holding the session's files.
fn session_dir(dir: &Path) -> PathBuf {
    let id = records(dir)[0]["session"].as_str().unwrap().to_owned();
    dir.join("data/sessions").join(id)
}

/// How many sessions were started or copied.
fn sessions(dir: &Path) -> usize {
    fs::read_dir(dir.join("data/sessions")).unwrap().count()
}

/// Waits for `terminal`'s process to end, and says whether it succeeded.
fn ended(terminal: &mut Terminal) -> bool {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = terminal.child.try_wait().unwrap() {
            return status.success();
        }
        assert!(
            Instant::now() < deadline,
            "the process did not end: {}",
            terminal.shown()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

/// Whether `terminal`'s process still runs after a two-second look, longer
/// than the second its loop takes to see a claim.
fn still_running(terminal: &mut Terminal) -> bool {
    thread::sleep(Duration::from_secs(2));
    terminal.child.try_wait().unwrap().is_none()
}

/// Everything `terminal`'s process wrote, once it has ended and its last
/// output has been read.
fn all_written(terminal: &mut Terminal) -> String {
    let reader = terminal.reader.take().unwrap();
    until(
        || reader.is_finished(),
        "the last output",
        || terminal.shown(),
    );
    reader.join().unwrap();
    terminal.shown()
}

/// Asserts that `claimant` opened the session itself, not a copy, which it
/// opens when the holder doesn't let go within three seconds.
fn not_copied(claimant: &Terminal) {
    assert!(
        !claimant.shown().contains("a copy"),
        "the holder didn't let go within three seconds, so this opened a copy: {}",
        claimant.shown()
    );
}

fn process(terminal: &Terminal) -> Pid {
    let id = terminal.child.process_id().unwrap();
    Pid::from_raw(i32::try_from(id).unwrap()).unwrap()
}

#[test]
fn continue_takes_over_a_session_open_in_another_terminal_which_says_it_moved() {
    let (dir, mut holder) = holding("takeover-idle");
    let claimant = Terminal::arguments(&dir, &["--continue"]);
    opened(&claimant);
    holder.wait_for(MOVED);
    assert!(ended(&mut holder), "a takeover ends as a quit does");
    let shown = holder.shown();
    assert!(!shown.contains("openclank --continue"), "{shown}");
    assert!(holder.cooked(), "the terminal is back in its line mode");
    not_copied(&claimant);
    assert!(!session_dir(&dir).join("claim").exists());
    claimant.submit("the second question");
    until(
        || has(&records(&dir), "turn_finished", "turn", &json!(2)),
        "the second turn, in the same session",
        || claimant.shown(),
    );
    assert_eq!(sessions(&dir), 1, "nothing was copied");
}

#[test]
fn a_session_opened_elsewhere_while_setup_runs_is_taken_back_without_asking() {
    let (dir, mut holder) = holding("takeover-setup");
    holder.submit("/setup");
    holder.wait_for("Endpoints:");
    // Setup holds no session, so another terminal opens it at once.
    let mut other = Terminal::arguments(&dir, &["--continue"]);
    opened(&other);
    holder.send(b"\x1b");
    other.wait_for(MOVED);
    assert!(ended(&mut other), "the other terminal let it go as a quit");
    holder.wait_for("nothing was saved");
    assert!(
        !holder.shown().contains("Take it over?"),
        "it asked nothing"
    );
    not_copied(&holder);
    assert_eq!(sessions(&dir), 1, "nothing was copied");
    assert!(holder.quit(), "the session ends cleanly");
}

#[test]
fn resume_asks_before_taking_over_a_session_open_in_another_terminal() {
    let (dir, mut holder) = holding("takeover-resume");
    let mut claimant = Terminal::bare(&dir);
    claimant.wait_for("○ ask · echo · $0");
    claimant.submit("/resume");
    claimant.wait_for("the first question");
    claimant.send(b"\r");
    // The question is drawn cell by cell, so its spaces aren't written.
    until(
        || claimant.shown().replace(' ', "").contains("Takeitover?"),
        "the question",
        || claimant.shown(),
    );
    claimant.send(b"\r");
    opened(&claimant);
    not_copied(&claimant);
    holder.wait_for(MOVED);
    assert!(ended(&mut holder));
    assert!(claimant.quit());
}

#[test]
fn a_claim_is_never_read_or_shown_by_the_terminal_that_lets_go() {
    let (dir, mut holder) = holding("takeover-planted");
    fs::write(
        session_dir(&dir).join("claim"),
        "PLANTED \x1b]0;TITLE-FROM-A-CLAIM\x07 /mode auto",
    )
    .unwrap();
    holder.wait_for(MOVED);
    assert!(ended(&mut holder));
    let written = holder.written();
    assert!(!written.contains("PLANTED"), "{written}");
    assert!(!written.contains("TITLE-FROM-A-CLAIM"), "{written}");
    let records = records(&dir);
    assert_eq!(records.last().unwrap()["type"], "shutdown", "{records:#?}");
    assert!(
        records
            .iter()
            .filter(|record| record["type"] == "mode")
            .all(|record| record["mode"] == "ask"),
        "{records:#?}"
    );
}

#[test]
fn a_suspended_terminal_keeps_its_session_and_the_newer_one_works_in_a_copy() {
    let (dir, mut holder) = holding("takeover-stopped");
    kill_process(process(&holder), Signal::STOP).unwrap();
    let mut claimant = Terminal::arguments(&dir, &["--continue"]);
    claimant.wait_for(COPY);
    opened(&claimant);
    assert_eq!(sessions(&dir), 2);
    assert!(
        !session_dir(&dir).join("claim").exists(),
        "withdrawn before the copy"
    );
    kill_process(process(&holder), Signal::CONT).unwrap();
    assert!(still_running(&mut holder), "{}", holder.shown());
    assert!(!holder.shown().contains(MOVED), "{}", holder.shown());
    assert!(holder.quit());
    assert!(claimant.quit());
}

#[test]
fn of_two_terminals_taking_over_at_once_one_has_the_session() {
    let (dir, mut holder) = holding("takeover-two");
    let mut claimants = [
        Terminal::arguments(&dir, &["--continue"]),
        Terminal::arguments(&dir, &["--continue"]),
    ];
    holder.wait_for(MOVED);
    assert!(ended(&mut holder));
    // The first to open it holds it, and the other either copies it or
    // takes it over in turn.
    until(
        || {
            claimants.iter().all(|claimant| {
                let shown = claimant.shown();
                shown.contains(COPY)
                    || shown.contains(MOVED)
                    || shown.matches("the first question").count() >= 2
            })
        },
        "both to open something",
        || claimants.iter().map(Terminal::shown).collect(),
    );
    thread::sleep(Duration::from_secs(4));
    let holding_it = claimants
        .iter_mut()
        .filter_map(|claimant| {
            let shown = claimant.shown();
            let running = claimant.child.try_wait().unwrap().is_none();
            (running && !shown.contains(COPY) && !shown.contains(MOVED)).then_some(())
        })
        .count();
    assert_eq!(
        holding_it,
        1,
        "one holds the session; none would mean the holder didn't let go within three \
         seconds: {}",
        claimants.iter().map(Terminal::shown).collect::<String>()
    );
    for claimant in &mut claimants {
        if claimant.child.try_wait().unwrap().is_none() {
            assert!(claimant.quit());
        }
    }
}

#[test]
fn a_claim_left_from_before_does_not_end_a_later_session() {
    let dir = scratch("takeover-stale");
    fs::write(
        dir.join("config/config.toml"),
        format!("model = \"echo/echo\"\n{SCROLLBACK}"),
    )
    .unwrap();
    assert!(exec(&dir, &["the first question"]).status.success());
    fs::write(session_dir(&dir).join("claim"), "").unwrap();
    let mut terminal = Terminal::arguments(&dir, &["--continue"]);
    terminal.trust();
    opened(&terminal);
    assert!(still_running(&mut terminal), "{}", terminal.shown());
    assert!(!session_dir(&dir).join("claim").exists());
    assert!(terminal.quit());
    let shown = all_written(&mut terminal);
    assert!(!shown.contains(MOVED), "a quit isn't a move: {shown}");
}

#[test]
fn resuming_a_session_that_does_not_exist_says_so() {
    let dir = scratch("takeover-missing");
    fs::write(dir.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let mut terminal =
        Terminal::arguments(&dir, &["--resume", "019a6d0e-7c00-7000-8000-000000000001"]);
    terminal.trust();
    terminal.wait_for("no session 019a6d0e-7c00-7000-8000-000000000001 in this data directory");
    assert!(!ended(&mut terminal));
}

#[test]
fn exec_continue_works_in_a_copy_and_leaves_the_terminal_its_session() {
    let (dir, mut holder) = holding("takeover-exec");
    let output = exec(&dir, &["--continue", "from a script"]);
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("so this is a copy"), "{said}");
    assert!(!said.contains("didn't let go"), "it never asked: {said}");
    assert!(still_running(&mut holder), "{}", holder.shown());
    assert!(!holder.shown().contains(MOVED));
    assert!(holder.quit());
}
