//! Behavior of the `oclank` command line.

// The crate only compiles as a test, and the attribute lets the test
// exemptions for `unwrap`, `expect` and `panic` apply to the helpers too.
#![cfg(test)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn oclank(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oclank"))
        .args(args)
        .output()
        .expect("the oclank binary runs")
}

#[test]
fn version_reports_the_crate_version() {
    let output = oclank(&["--version"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.trim_end(),
        concat!("oclank ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_is_pinned() {
    let output = oclank(&["--help"]);
    assert!(output.status.success());
    insta::assert_snapshot!(String::from_utf8(output.stdout).unwrap());
}

#[test]
fn no_arguments_fails_with_a_message() {
    let output = oclank(&[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.trim_end(),
        "oclank: this build has no interactive session; use `oclank exec`"
    );
}

/// A data directory of its own under the target directory, never the home.
fn data_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Runs `oclank exec` with `args`, `stdin` piped in, sessions under `data`.
fn exec(data: &Path, args: &[&str], stdin: &str) -> Output {
    exec_bytes(data, args, stdin.as_bytes())
}

fn exec_bytes(data: &Path, args: &[&str], stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .arg("exec")
        .args(args)
        .env("OCLANK_DATA_DIR", data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

/// The lines of the one session's first segment.
fn session_lines(data: &Path) -> Vec<String> {
    let sessions: Vec<PathBuf> = std::fs::read_dir(data.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [session] = &sessions[..] else {
        panic!("expected one session, found {}", sessions.len());
    };
    std::fs::read_to_string(session.join("records-000001.jsonl"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn kinds(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[test]
fn exec_answers_a_prompt_as_text() {
    let data = data_dir("exec-text");
    let output = exec(&data, &["Hello, echo."], "");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hello, echo.\n");
}

#[test]
fn exec_json_prints_every_record_exactly_as_the_file_holds_it() {
    let data = data_dir("exec-json");
    let output = exec(&data, &["--json", "Hello."], "");
    assert!(output.status.success(), "{output:?}");
    let printed: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let file = session_lines(&data);
    // The header is written before the session exists.
    assert_eq!(printed, file[1..]);
    assert_eq!(
        kinds(&printed),
        [
            "policy",
            "bindings",
            "user_input",
            "turn_started",
            "request_reserved",
            "model_output",
            "request_outcome",
            "turn_finished",
            "shutdown",
        ]
    );
    let shutdown: Value = serde_json::from_str(printed.last().unwrap()).unwrap();
    assert_eq!(shutdown["reason"], "exec_done");
}

#[test]
fn exec_stream_adds_the_transient_events() {
    let data = data_dir("exec-stream");
    let output = exec(&data, &["--json", "--stream", "Hello."], "");
    assert!(output.status.success(), "{output:?}");
    let printed: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let kinds = kinds(&printed);
    assert!(kinds.iter().any(|kind| kind == "text_delta"));
    assert!(kinds.iter().any(|kind| kind == "meter"));
}

#[test]
fn exec_takes_every_later_line_of_standard_input_as_queued_input() {
    let data = data_dir("exec-stdin");
    let output = exec(&data, &["--json"], "one\n\ntwo\nthree\n");
    assert!(output.status.success(), "{output:?}");
    let records: Vec<Value> = session_lines(&data)
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let inputs: Vec<(u64, &str, &str, &str)> = records
        .iter()
        .filter(|record| record["type"] == "user_input")
        .map(|record| {
            (
                record["seq"].as_u64().unwrap(),
                record["text"].as_str().unwrap(),
                record["source"].as_str().unwrap(),
                record["state"].as_str().unwrap(),
            )
        })
        .collect();
    let texts: Vec<&str> = inputs.iter().map(|input| input.1).collect();
    assert_eq!(texts, ["one", "two", "three"], "a blank line is no input");
    let states: Vec<&str> = inputs.iter().map(|input| input.3).collect();
    assert_eq!(states, ["immediate", "queued", "queued"]);
    assert!(inputs.iter().all(|input| input.2 == "stdin"));
    // Every input delivered once, in order, over however many turns.
    let delivered: Vec<u64> = records
        .iter()
        .filter(|record| record["type"] == "turn_started")
        .flat_map(|record| record["inputs"].as_array().unwrap().clone())
        .map(|seq| seq.as_u64().unwrap())
        .collect();
    let recorded: Vec<u64> = inputs.iter().map(|input| input.0).collect();
    assert_eq!(delivered, recorded);
}

#[test]
fn exec_without_a_prompt_fails_with_a_message() {
    let data = data_dir("exec-empty");
    let output = exec(&data, &[], "");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.trim_end(),
        "oclank: no prompt: give one, or pipe it on standard input"
    );
}

#[test]
fn exec_reports_a_line_of_standard_input_it_cannot_read() {
    let data = data_dir("exec-unreadable");
    let output = exec_bytes(&data, &["--json"], b"one\n\xff\ntwo\n");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("oclank: reading standard input: "),
        "{stderr}"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains(r#""text":"one""#));
    assert!(!stdout.contains(r#""text":"two""#));
}

#[cfg(target_os = "linux")]
#[test]
fn exec_reports_output_it_could_not_write_after_recording_the_session() {
    let data = data_dir("exec-full");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .stdin(Stdio::null())
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("oclank: writing the output: "),
        "{stderr}"
    );
    let last: Value = serde_json::from_str(session_lines(&data).last().unwrap()).unwrap();
    assert_eq!(last["reason"], "exec_done");
}

/// Runs `oclank doctor` with its configuration in `config` and its data in
/// `data`, the model variable unset.
fn doctor(config: &Path, data: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oclank"))
        .arg("doctor")
        .env("OCLANK_CONFIG_DIR", config)
        .env("OCLANK_DATA_DIR", data)
        .env_remove("OCLANK_MODEL")
        .output()
        .unwrap()
}

#[test]
fn doctor_reports_each_check_and_fails_on_any_failure() {
    let config = data_dir("doctor-config");
    let data = data_dir("doctor-data");
    let missing = doctor(&config, &data);
    assert!(!missing.status.success());
    let stdout = String::from_utf8(missing.stdout).unwrap();
    assert!(
        stdout.starts_with("fail  configuration        none at "),
        "{stdout}"
    );
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "model = \"openrouter/anthropic/claude-sonnet-5.5\"\n\n[endpoints.openrouter]\nprotocol = \"openai_compatible\"\nbase_url = \"https://openrouter.ai/api/v1\"\nkey = \"keychain\"\n",
    )
    .unwrap();
    let configured = doctor(&config, &data);
    let stdout = String::from_utf8(configured.stdout).unwrap();
    assert!(configured.status.success(), "{stdout}");
    let subjects: Vec<_> = stdout
        .lines()
        .map(|line| {
            line.split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    assert_eq!(
        subjects,
        [
            "ok configuration",
            "ok model",
            "ok endpoint",
            "ok data",
            "note sandbox"
        ]
    );
}
