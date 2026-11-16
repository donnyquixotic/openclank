//! Actual terminal actions drive file edits, native tests, cancellation and same-files recovery.

use super::*;
use crate::fixture::Scratch;
use crate::native_fatal::terminal::Terminal;
use portable_pty::CommandBuilder;
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::process::{Command, Stdio};
mod script;

/// Locates the production helper built beside the unit-test directory.
fn binary() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("oclank")
}

/// Retains explicitly requested local artifacts before the owned scratch directory is removed.
struct Evidence {
    root: PathBuf,
    destination: Option<PathBuf>,
}
impl Drop for Evidence {
    fn drop(&mut self) {
        if let Some(destination) = &self.destination
            && let Err(error) = copy_tree(&self.root, destination)
        {
            writeln!(io::stderr().lock(), "fixture evidence copy failed: {error}").unwrap();
        }
    }
}
/// Preserves the isolated fixture, records and payloads for local inspection.
fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}
/// Creates a sample Git repository without consulting user configuration.
fn configure(root: &Path) {
    for path in ["work", "config", "data"] {
        fs::create_dir(root.join(path)).unwrap();
    }
    let status = Command::new("/usr/bin/git")
        .env_clear()
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "init.defaultBranch=main", "init", "--quiet"])
        .arg(root.join("work"))
        .status()
        .unwrap();
    assert!(status.success());
    fs::write(
        root.join("work/calc.py"),
        "def add(a, b):\n    return a - b\n",
    )
    .unwrap();
    fs::write(root.join("work/test_calc.py"), "import unittest\nfrom calc import add\nclass Arithmetic(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n").unwrap();
    fs::write(root.join("work/tree.py"), "import json, os, pathlib, subprocess, time\nchild = subprocess.Popen(['/usr/bin/python3', '-c', 'import time; time.sleep(120)'])\ndef identity(pid):\n    return {'pid': pid, 'start': pathlib.Path('/proc/%d/stat' % pid).read_text().rsplit(')', 1)[1].split()[19]}\npathlib.Path('tree.json').write_text(json.dumps([identity(os.getpid()), identity(child.pid)]))\ntime.sleep(120)\n").unwrap();
}
/// Starts the real terminal loop with only the model and helper pathname supplied by the fixture.
fn launch(root: &Path, case: &str) -> Terminal {
    let mut command = CommandBuilder::new(std::env::current_exe().unwrap());
    command.env_clear();
    command.args([
        "--exact",
        "application_demo::child",
        "--nocapture",
        "--test-threads=1",
    ]);
    command.env(ROOT, root);
    command.env(CASE, case);
    command.env("OCLANK_FIXTURE_COMMAND_BINARY", binary());
    if case.starts_with("script-") {
        command.env("PATH", "/usr/bin");
    }
    Terminal::spawn(root, command)
}
/// Reads complete record lines while the live writer may still be appending its next line.
fn records(root: &Path) -> Vec<Value> {
    let Ok(id) = fs::read_to_string(root.join("id")) else {
        return vec![];
    };
    let path = root
        .join("data/sessions")
        .join(id)
        .join("records-000001.jsonl");
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}
/// The latest atomically published post-activation terminal frame.
fn frame(root: &Path) -> Option<Value> {
    fs::read(root.join("frame"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}
/// Whether ordinary input is active after a previously observed frame.
fn ready(root: &Path, previous: u64) -> bool {
    frame(root)
        .is_some_and(|frame| frame["frame"].as_u64().unwrap() > previous && frame["op"].is_null())
}
/// Answers only the operation whose actual displayed menu currently owns
/// the keys: "always" with the proposed rules where the prompt offers it,
/// and yes otherwise.
fn approve(root: &Path, terminal: &mut Terminal, answered: &mut BTreeSet<u64>) {
    let Some(frame) = frame(root) else { return };
    for record in records(root) {
        if record["type"] == "approval_requested"
            && let Some(op) = record["op"].as_u64()
            && frame["op"] == op
            && answered.insert(op)
        {
            // "a" opens the proposed rules for editing; Enter saves them.
            terminal.keys(if record.get("always").is_some() {
                "a\r"
            } else {
                "y"
            });
        }
    }
}
/// Drives one application workflow and retains its exact records and terminal output.
pub(super) fn exercise(case: &str) {
    if case.starts_with("script-") {
        script::exercise(case);
        return;
    }
    let scratch = Scratch::created("m1-application");
    let root = fs::canonicalize(&scratch).unwrap();
    let _evidence = Evidence {
        destination: std::env::var_os("OCLANK_DEMO_EVIDENCE").map(|path| {
            PathBuf::from(path).join(format!(
                "{case}-{}",
                root.file_name().unwrap().to_str().unwrap()
            ))
        }),
        root: root.clone(),
    };
    configure(&root);
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let _cleanup = crate::command::fixture_process::Cleanup;
    let mut terminal = launch(&root, case);
    terminal.until(|_| ready(&root, 0));
    terminal.keys("Fix the failing arithmetic test; run tests after each attempt.\r");
    let mut answered = BTreeSet::new();
    terminal.until(|terminal| {
        approve(&root, terminal, &mut answered);
        if case.starts_with("fix-") {
            root.join("finished").exists()
        } else {
            root.join("work/tree.json").exists()
        }
    });
    if case.starts_with("fix-") {
        terminal.keys("\x04");
        assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
        verify_fix(&root, case, answered.len());
    } else {
        let previous = frame(&root).unwrap()["frame"].as_u64().unwrap();
        terminal.until(|_| ready(&root, previous));
        if case == "cancel" {
            terminal.keys("\x1b");
            terminal.until(|_| root.join("finished").exists());
            terminal.keys("\x04");
            assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
            let records = records(&root);
            assert!(records.iter().any(|record| record["type"] == "tool_outcome"
                && record["status"] == "cancelled"
                && record["process"]["reaped"] == true));
        } else {
            terminal.keys("queued before crash\r");
            terminal.until(|_| {
                records(&root).iter().any(|record| {
                    record["type"] == "user_input" && record["text"] == "queued before crash"
                })
            });
            fs::write(root.join("crash-go"), b"go").unwrap();
            assert_eq!(terminal.wait(), 86, "{}", terminal.shown());
        }
        if case == "crash" {
            let identities: Vec<Value> =
                serde_json::from_slice(&fs::read(root.join("work/tree.json")).unwrap()).unwrap();
            let survivors = identities
                .iter()
                .filter(|identity| original_process_alive(identity))
                .collect::<Vec<_>>();
            fs::write(root.join("crash-survivors.json"), serde_json::to_vec_pretty(&json!({
                "product_claim":"uncertain ownership; the tree may outlive the engine",
                "fixture_cleanup":"owned subreaper children are terminated separately before verdict",
                "identities":identities,"observed_survivors":survivors
            })).unwrap()).unwrap();
            drop(crate::command::fixture_process::Cleanup);
            verify_tree_gone(&root);
            reopen(&root);
        } else {
            verify_tree_gone(&root);
        }
    }
    if case != "crash" {
        assert!(terminal.cooked());
    }
    fs::write(root.join("terminal.log"), terminal.shown()).unwrap();
    let all = records(&root);
    fs::write(root.join("summary.json"),serde_json::to_vec_pretty(&json!({"case":case,"prompts":answered.len(),"records":all.len(),"commands":all.iter().filter(|r|r["type"]=="tool_intent" && r["tool"]=="shell").map(|r|r["args"].clone()).collect::<Vec<_>>()})).unwrap()).unwrap();
}
/// Pins two native failures followed by successful verification, and the
/// prompts: once for the test command, which "always" then allows, and once
/// for each edit in ask mode.
fn verify_fix(root: &Path, case: &str, prompts: usize) {
    assert_eq!(
        fs::read_to_string(root.join("work/calc.py")).unwrap(),
        "def add(a, b):\n    return a + b\n"
    );
    let records = records(root);
    let processes = records
        .iter()
        .filter(|r| r["type"] == "tool_outcome" && !r["process"].is_null())
        .collect::<Vec<_>>();
    assert_eq!(processes.len(), 3);
    assert_eq!(
        processes
            .iter()
            .map(|r| r["exit"].clone())
            .collect::<Vec<_>>(),
        vec![json!({"code":1}), json!({"code":1}), json!({"code":0})]
    );
    assert!(processes.iter().all(|r| r["process"]["reaped"] == true));
    assert_eq!(prompts, if case == "fix-ask" { 3 } else { 1 });
}
/// Distinguishes an original fixture process from a later reuse of its numeric pid.
fn original_process_alive(identity: &Value) -> bool {
    fs::read_to_string(format!("/proc/{}/stat", identity["pid"])).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .unwrap()
            .1
            .split_ascii_whitespace()
            .nth(19)
            .unwrap()
            == identity["start"].as_str().unwrap()
    })
}
/// Observes original process disappearance without signalling or reaping a child.
fn verify_tree_gone(root: &Path) {
    let identities: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("work/tree.json")).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !identities.iter().any(original_process_alive) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "native command tree survived cancellation or fixture-owned cleanup"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
/// Takes a verdict through the production entry and reopens the same files a second time.
fn reopen(root: &Path) {
    let tree = fs::read(root.join("work/tree.json")).unwrap();
    let before = records(root);
    assert!(!before.iter().any(|r| r["type"] == "tool_outcome"));
    assert!(before.iter().any(|r| r["type"] == "process_started"));
    let queued = before
        .iter()
        .find(|record| record["type"] == "user_input" && record["text"] == "queued before crash")
        .unwrap()["seq"]
        .clone();
    let id = fs::read_to_string(root.join("id")).unwrap();
    for pass in 0..2 {
        let mut terminal = Terminal::resume(root, &id);
        if pass == 0 {
            terminal.wait_for("Did it take effect?");
            terminal.answer("f");
        }
        terminal.wait_for("Nothing needs you.");
        assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
        assert!(terminal.cooked());
        assert_eq!(
            fs::read(root.join("work/tree.json")).unwrap(),
            tree,
            "reopen reran the native command"
        );
        fs::write(root.join(format!("resume-{pass}.log")), terminal.shown()).unwrap();
        let records = records(root);
        let resumed = records
            .iter()
            .filter(|record| record["type"] == "resumed")
            .collect::<Vec<_>>();
        assert_eq!(resumed.len(), pass + 1);
        assert!(
            resumed.last().unwrap()["queued_inputs"]
                .as_array()
                .unwrap()
                .contains(&queued)
        );
        assert!(
            !records.iter().any(|record| record["type"] == "turn_started"
                && record["inputs"].as_array().unwrap().contains(&queued))
        );
        assert_eq!(
            records.iter().filter(|r| r["type"] == "reconciled").count(),
            1
        );
        let outcomes = records
            .iter()
            .filter(|r| r["type"] == "tool_outcome")
            .collect::<Vec<_>>();
        assert_eq!(outcomes.len(), 1);
        for field in ["process", "exit", "capture"] {
            assert!(outcomes[0][field].is_null());
        }
        assert_eq!(outcomes[0]["status"], "reconciled");
        assert_eq!(
            records
                .iter()
                .filter(|r| r["type"] == "process_started")
                .count(),
            1
        );
        assert!(records.iter().any(|r| r["type"] == "user_input"
            && r["text"] == "queued before crash"
            && r["state"] == "queued"));
    }
}

#[test]
fn application_fix_run_fix_in_ask_and_auto_edit() {
    for case in ["fix-ask", "fix-auto-edit"] {
        isolated(case);
    }
}
#[test]
fn application_cancellation_reaps_the_native_tree() {
    isolated("cancel");
}
#[test]
fn application_crash_reopens_the_same_files_once() {
    isolated("crash");
}

/// Keeps process-wide subreaping and cleanup out of the concurrently running test harness.
fn isolated(case: &str) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "application_demo::child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env(DRIVER_CASE, case)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    if let Some(evidence) = std::env::var_os("OCLANK_DEMO_EVIDENCE") {
        command.env("OCLANK_DEMO_EVIDENCE", evidence);
    }
    let mut child = crate::command::fixture_process::Guard(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "isolated application fixture deadline"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert!(
        status.success(),
        "application fixture {case} failed: {status}; see inherited stderr"
    );
}
