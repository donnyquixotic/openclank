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
        .current_dir(worktree())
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
        "oclank: the interactive session needs a terminal; use `oclank exec`"
    );
}

/// A working directory under the target directory, outside the checkout
/// and the home, so no session probes their policy.
fn worktree() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-worktree");
    std::fs::create_dir_all(&dir).unwrap();
    dir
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
        .current_dir(worktree())
        .arg("exec")
        .args(args)
        .env("OCLANK_DATA_DIR", data)
        .env("OCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OCLANK_MODEL", "echo/echo")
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
fn exec_starts_in_the_mode_it_is_given() {
    let mode_of = |data: &Path| -> Value {
        let policy: Value = serde_json::from_str(&session_lines(data)[1]).unwrap();
        policy["mode"].clone()
    };
    let data = data_dir("exec-mode-default");
    assert!(exec(&data, &["Hello."], "").status.success());
    assert_eq!(mode_of(&data), "ask");
    let data = data_dir("exec-mode-auto-edit");
    assert!(
        exec(&data, &["--mode", "auto-edit", "Hello."], "")
            .status
            .success()
    );
    assert_eq!(mode_of(&data), "auto-edit");
    let data = data_dir("exec-mode-refused");
    let refused = exec(&data, &["--mode", "full-auto", "Hello."], "");
    assert!(!refused.status.success());
    assert!(!data.join("sessions").exists(), "no session starts");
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
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OCLANK_MODEL", "echo/echo")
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
        .current_dir(worktree())
        .arg("doctor")
        .env("OCLANK_CONFIG_DIR", config)
        .env("OCLANK_DATA_DIR", data)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_DOCTOR_KEY", "fixture-key-0123456789")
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
        "model = \"openrouter/anthropic/claude-sonnet-5.5\"\n\n[endpoints.openrouter]\nprotocol = \"openai_compatible\"\nbase_url = \"https://openrouter.ai/api/v1\"\nkey = { env = \"OCLANK_TEST_DOCTOR_KEY\" }\n",
    )
    .unwrap();
    let configured = doctor(&config, &data);
    let stdout = String::from_utf8(configured.stdout).unwrap();
    assert!(configured.status.success(), "{stdout}");
    assert!(
        stdout.contains("key in $OCLANK_TEST_DOCTOR_KEY"),
        "{stdout}"
    );
    assert!(stdout.contains("OCLANK_NO_KEYCHAIN is set"), "{stdout}");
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
            "note keychain",
            "ok data",
            "note sandbox"
        ]
    );
}

/// A key the redactor knows as a value; it matches no credential pattern.
const KEY: &str = "fixture-key-0123456789";

/// Serves one chat completion on a loopback port and hands back the request
/// it was sent, headers and body.
fn serve_once(stream: &'static str) -> (u16, std::thread::JoinHandle<String>) {
    use std::io::{BufRead, BufReader, Read};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (connection, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(connection);
        let mut request = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
            request.push_str(&line);
            if line == "\r\n" {
                break;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        request.push_str(&String::from_utf8(body).unwrap());
        let mut connection = reader.into_inner();
        write!(
            connection,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{stream}"
        )
        .unwrap();
        request
    });
    (port, server)
}

#[test]
fn exec_talks_to_the_configured_endpoint_with_its_key_in_one_header() {
    let (port, server) = serve_once(concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi there.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    ));
    let data = data_dir("exec-configured");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!(
            r#"model = "fixture/small"

[endpoints.fixture]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:{port}/v1"
allow_local = true
key = {{ env = "OCLANK_TEST_KEY" }}
dialect = {{ usage_include = true }}

[[models]]
endpoint = "fixture"
model = "small"
name = "Small"
context = 8192
max_output = 1024
prices = {{ input = "1", output = "2" }}
images = false
tools = true
reasoning = "none"
"#
        ),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", &format!("Say hi; the key is {KEY}.")])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_KEY", KEY)
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hi there.\n");
    let request = server.join().unwrap();
    assert!(
        request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
        "{request}"
    );
    let headers = request.to_ascii_lowercase();
    assert!(
        headers.contains(&format!(
            "\r\nauthorization: bearer {}\r\n",
            KEY.to_ascii_lowercase()
        )),
        "{request}"
    );
    assert_eq!(request.matches(KEY).count(), 1, "{request}");
    assert!(request.contains("\"model\":\"small\""), "{request}");
    let lines = session_lines(&data);
    assert!(lines.iter().all(|line| !line.contains(KEY)));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("[REDACTED:credential]"))
    );
}

#[test]
fn exec_without_a_configuration_says_where_it_looked() {
    let data = data_dir("exec-unconfigured");
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("config"))
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    let expected = format!(
        "oclank: no configuration at {}",
        data.join("config").join("config.toml").display()
    );
    assert_eq!(stderr.trim_end(), expected);
    assert!(!data.join("sessions").exists());
}

#[test]
fn the_model_flag_wins_over_the_variable() {
    let data = data_dir("exec-flag");
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "--model", "echo/echo", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("config"))
        .env("OCLANK_MODEL", "nowhere/at-all")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hello.\n");
    let malformed = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "--model", "echo", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("config"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(malformed.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(malformed.stderr).unwrap().trim_end(),
        "oclank: --model: `echo` is not `endpoint/model`"
    );
    let variable = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("config"))
        .env("OCLANK_MODEL", "echo")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(variable.stderr).unwrap().trim_end(),
        "oclank: OCLANK_MODEL: `echo` is not `endpoint/model`"
    );
}

/// Runs `oclank exec` on `config`, whose `config.toml` holds `text`, with
/// `extra` arguments before the prompt and `variable` as the model variable.
fn exec_configured(name: &str, text: &str, extra: &[&str], variable: Option<&str>) -> Output {
    let data = data_dir(name);
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_oclank"));
    command
        .current_dir(worktree())
        .arg("exec")
        .args(extra)
        .arg("Hello.")
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .stdin(Stdio::null());
    match variable {
        Some(model) => command.env("OCLANK_MODEL", model),
        None => command.env_remove("OCLANK_MODEL"),
    };
    command.output().unwrap()
}

#[test]
fn a_configured_echo_runs_without_an_endpoint() {
    let output = exec_configured("exec-configured-echo", "model = \"echo/echo\"\n", &[], None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hello.\n");
}

#[test]
fn a_chosen_model_passes_over_a_stale_configured_one() {
    let stale = "model = \"gone/m\"\n\n[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://gw.example/v1\"\n";
    let unchosen = exec_configured("exec-stale", stale, &[], None);
    let stderr = String::from_utf8(unchosen.stderr).unwrap();
    assert!(
        stderr.contains("names endpoint `gone`, which is not configured"),
        "{stderr}"
    );
    // Chosen either way, the model gets past the stale one to the catalog,
    // which does not know it; nothing reaches the network.
    for output in [
        exec_configured("exec-stale-flag", stale, &["--model", "gw/m"], None),
        exec_configured("exec-stale-variable", stale, &[], Some("gw/m")),
    ] {
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(output.stderr).unwrap().trim_end(),
            "oclank: `gw/m` is not in the catalog: add a [[models]] entry for it"
        );
    }
}

#[test]
fn exec_withholds_a_key_it_read_from_a_later_error() {
    let text = format!(
        "model = \"leaky/m\"\n\n[endpoints.leaky]\nprotocol = \"openai_compatible\"\nbase_url = \"{KEY}://host\"\nkey = {{ env = \"OCLANK_TEST_KEY\" }}\n\n[[models]]\nendpoint = \"leaky\"\nmodel = \"m\"\nname = \"M\"\ncontext = 10\nmax_output = 5\nprices = {{ input = \"1\", output = \"1\" }}\nimages = false\ntools = true\nreasoning = \"none\"\n"
    );
    let data = data_dir("exec-leaky");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_KEY", KEY)
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains(KEY), "{stderr}");
    assert!(stderr.contains("[REDACTED:credential]"), "{stderr}");
}

#[test]
fn exec_screens_its_whole_error_with_the_key_it_read() {
    // A key that is also a word of the message that follows.
    let text = "model = \"native/m\"\n\n[endpoints.native]\nprotocol = \"anthropic_messages\"\nbase_url = \"https://api.anthropic.com\"\nkey = { env = \"OCLANK_TEST_KEY\" }\n";
    let data = data_dir("exec-word-key");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_KEY", "endpoint")
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("endpoint"), "{stderr}");
    assert!(stderr.contains("[REDACTED:credential]"), "{stderr}");
}

#[test]
fn exec_starts_no_session_in_a_directory_whose_path_holds_the_key() {
    let data = data_dir("exec-key-path");
    let config = data.join("config");
    let inside = data.join(format!("work-{KEY}"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\nallow_local = true\nkey = { env = \"OCLANK_TEST_KEY\" }\n\n[[models]]\nendpoint = \"fixture\"\nmodel = \"small\"\nname = \"Small\"\ncontext = 8192\nmax_output = 1024\nprices = { input = \"1\", output = \"2\" }\nimages = false\ntools = true\nreasoning = \"none\"\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .args(["exec", "Hello."])
        .current_dir(&inside)
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_KEY", KEY)
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.trim_end(),
        "oclank: the working directory's path holds a key or a credential's shape, and a session records it as it is; run from another directory"
    );
    assert!(!data.join("sessions").exists());
}

#[test]
fn exec_starts_no_session_in_a_directory_shaped_like_a_credential() {
    let data = data_dir("exec-shaped-path");
    // A space before the prefix makes it a token, as the pattern requires.
    let inside = data.join(concat!("work sk-", "abcdefghijklmnopqrstuvwxyz0123"));
    std::fs::create_dir_all(&inside).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .args(["exec", "--model", "echo/echo", "Hello."])
        .current_dir(&inside)
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("config"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("holds a key or a credential's shape"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("abcdefghijklmnopqrstuvwxyz0123"),
        "{stderr}"
    );
    assert!(!data.join("sessions").exists());
}

#[test]
fn exec_does_not_recreate_a_refused_spelling_with_its_line_ending() {
    let text = "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"https://fixture.example/v1\"\nkey = { env = \"OCLANK_TEST_KEY\" }\n";
    let data = data_dir("exec-line-feed");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_KEY", "8 bytes\n")
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("cannot be used: it is shorter than"),
        "{stderr}"
    );
    assert!(!stderr.contains("8 bytes\n"), "{stderr:?}");
    assert!(stderr.ends_with('\n'), "{stderr:?}");
}

#[test]
fn setup_tries_a_local_server_then_writes_the_configuration() {
    let (port, server) = serve_once(concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    ));
    let data = data_dir("setup-local");
    let config = data.join("config");
    let mut child = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .arg("setup")
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let answers = format!("3\nhttp://127.0.0.1:{port}/v1\n\nsmall-coder\n");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(answers.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("It answered."), "{stdout}");
    let request = server.join().unwrap();
    assert!(request.contains("\"model\":\"small-coder\""), "{request}");
    assert!(
        !request.to_ascii_lowercase().contains("authorization:"),
        "{request}"
    );
    let written = std::fs::read_to_string(config.join("config.toml")).unwrap();
    assert!(
        written.contains("model = \"local/small-coder\""),
        "{written}"
    );
    assert!(written.contains("allow_local = true"), "{written}");
    assert!(written.contains("unmetered = true"), "{written}");
}

#[test]
fn exec_refuses_to_start_beside_user_rules_it_does_not_activate() {
    let data = data_dir("exec-unactivated-rules");
    std::fs::create_dir_all(data.join("rules")).unwrap();
    std::fs::write(data.join("rules").join("mine.toml"), "").unwrap();
    let output = exec(&data, &["Hello."], "");
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("does not activate yet"), "{stderr}");
    assert!(!data.join("sessions").exists(), "no session starts");
}

#[test]
fn exec_records_the_built_in_deny_floor() {
    let data = data_dir("exec-deny-floor");
    let output = exec(&data, &["Hello."], "");
    assert!(output.status.success(), "{output:?}");
    let policy: Value = session_lines(&data)
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|record| record["type"] == "policy")
        .unwrap();
    let ids: Vec<&str> = policy["deny_rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|rule| rule["builtin"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 12);
    assert_eq!(ids[0], "deny.git.push-force");
    assert_eq!(policy["rules"], serde_json::json!([]));
}

#[test]
fn exec_refuses_below_a_project_configuration_it_does_not_activate() {
    let data = data_dir("exec-nested-project");
    let worktree = data.join("work");
    let nested = worktree.join("src");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(worktree.join(".oclank")).unwrap();
    std::fs::write(worktree.join(".oclank").join("config.toml"), "").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .args(["exec", "Hello."])
        .current_dir(&nested)
        .env("OCLANK_DATA_DIR", data.join("data"))
        .env("OCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OCLANK_MODEL", "echo/echo")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        !data.join("data").join("sessions").exists(),
        "no session starts"
    );
}

#[test]
fn exec_refuses_a_data_directory_that_detours_through_a_missing_one() {
    let data = data_dir("exec-detoured-data");
    std::fs::create_dir_all(data.join("rules")).unwrap();
    std::fs::write(data.join("rules").join("mine.toml"), "").unwrap();
    let detour = data.join("missing").join("..");
    let output = exec(&detour, &["Hello."], "");
    assert!(!output.status.success(), "{output:?}");
    assert!(!data.join("missing").exists(), "nothing is created");
    assert!(!data.join("sessions").exists(), "no session starts");
}
