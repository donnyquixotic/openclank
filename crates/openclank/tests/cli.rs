//! Behavior of the `openclank` command line.

// The crate only compiles as a test, and the attribute lets the test
// exemptions for `unwrap`, `expect` and `panic` apply to the helpers too.
#![cfg(test)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use serde_json::Value;

fn openclank(args: &[&str]) -> Output {
    let work = worktree();
    binary()
        .current_dir(&work)
        .env("OPENCLANK_CONFIG_DIR", work.join("no-config"))
        .env("OPENCLANK_DATA_DIR", work.join("data"))
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env_remove("OPENCLANK_MODEL")
        .args(args)
        .output()
        .expect("the openclank binary runs")
}

#[test]
fn version_reports_the_crate_version() {
    let output = openclank(&["--version"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.trim_end(),
        concat!("openclank ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn short_version_flags_print_what_version_prints() {
    let long = openclank(&["--version"]).stdout;
    for flag in ["-v", "-V"] {
        let output = openclank(&[flag]);
        assert!(output.status.success(), "{flag}");
        assert_eq!(output.stdout, long, "{flag}");
    }
}

#[test]
fn short_version_flag_is_not_an_exec_option() {
    let output = openclank(&["exec", "-v"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unexpected argument '-v'"), "{stderr}");
}

#[test]
fn help_is_pinned() {
    let output = openclank(&["--help"]);
    assert!(output.status.success());
    insta::assert_snapshot!(String::from_utf8(output.stdout).unwrap());
}

#[test]
fn relay_help_shows_only_the_domain_form() {
    let output = openclank(&["relay", "--help"]);
    assert!(output.status.success());
    insta::assert_snapshot!(String::from_utf8(output.stdout).unwrap());
}

/// What a `--local` relay started by hand with the data directory `data`
/// says on standard error before it serves, and what it prints.
fn local_relay_by_hand(data: &Path) -> (Vec<String>, String) {
    use std::io::{BufRead as _, BufReader, Read as _};

    let mut relay = binary()
        .args(["relay", "--local", "--port", "0"])
        .env("OPENCLANK_DATA_DIR", data)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let said = BufReader::new(relay.stderr.take().unwrap())
        .lines()
        .map(Result::unwrap)
        .take_while(|line| !line.contains("serving"))
        .collect();
    relay.kill().unwrap();
    let mut printed = String::new();
    relay
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut printed)
        .unwrap();
    relay.wait().unwrap();
    (said, printed)
}

const STARTED_BY_A_SESSION: &str = "openclank relay: a session starts this relay itself: in the session, type /remote local https://<your tunnel's address>";

#[test]
fn a_local_relay_started_by_hand_points_to_the_session_and_prints_no_line() {
    let data = data_dir("relay-by-hand");
    let (said, printed) = local_relay_by_hand(&data);
    assert_eq!(said, [STARTED_BY_A_SESSION]);
    assert_eq!(printed, "");
}

#[test]
fn a_local_relay_started_by_hand_after_a_session_points_to_the_session_too() {
    let data = data_dir("relay-by-hand-after-a-session");
    std::fs::create_dir_all(data.join("relay")).unwrap();
    std::fs::write(data.join("relay").join("token-hash"), "7d".repeat(32)).unwrap();
    let (said, printed) = local_relay_by_hand(&data);
    assert_eq!(said, [STARTED_BY_A_SESSION]);
    assert_eq!(printed, "");
}

#[test]
fn completion_prints_a_script_for_each_shell_bash_by_default() {
    let scripts = [
        (&["completion"][..], "_openclank()"),
        (&["completion", "zsh"][..], "#compdef openclank"),
        (&["completion", "fish"][..], "complete -c openclank"),
        (
            &["completion", "powershell"][..],
            "Register-ArgumentCompleter",
        ),
    ];
    for (args, marker) in scripts {
        let output = openclank(args);
        assert!(output.status.success(), "{args:?}");
        let script = String::from_utf8(output.stdout).unwrap();
        assert!(script.contains(marker), "{args:?}: {script}");
        assert!(
            script.contains("doctor") && script.contains("continue"),
            "{args:?}"
        );
    }
}

#[test]
fn no_arguments_fails_with_a_message() {
    let output = openclank(&[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.trim_end(),
        "openclank: the interactive session needs a terminal; use `openclank exec`"
    );
}

#[path = "cli/fixture.rs"]
mod fixture;
use fixture::{binary, data_dir, home, worktree};
#[path = "cli/configuration.rs"]
mod configuration;
mod endpoint;
#[cfg(target_os = "linux")]
#[path = "cli/hooks.rs"]
mod hooks;
#[cfg(unix)]
#[path = "cli/stopping.rs"]
mod stopping;

/// Runs `openclank exec` with `args`, `stdin` piped in, sessions under `data`.
fn exec(data: &Path, args: &[&str], stdin: &str) -> Output {
    exec_bytes(data, args, stdin.as_bytes())
}

fn exec_bytes(data: &Path, args: &[&str], stdin: &[u8]) -> Output {
    let mut child = binary()
        .current_dir(worktree())
        .arg("exec")
        .args(args)
        .env("OPENCLANK_DATA_DIR", data)
        .env("OPENCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

/// The lines of the one session's file.
fn session_lines(data: &Path) -> Vec<String> {
    let sessions: Vec<PathBuf> = std::fs::read_dir(data.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [session] = &sessions[..] else {
        panic!("expected one session, found {}", sessions.len());
    };
    std::fs::read_to_string(session.join("session.jsonl"))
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
fn a_session_reads_skills_in_the_home_folder_it_runs_with_not_yours() {
    // Joined as the session joins it, so it reads the same on Windows.
    let skill = home().join(".agents/skills").join("unwritten");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "no frontmatter").unwrap();
    let data = data_dir("exec-home");
    let output = exec(&data, &["Hello, echo."], "");
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!("the skill in {} is left out", skill.display())),
        "{stderr}"
    );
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
    assert_eq!(printed, session_lines(&data));
    assert_eq!(
        kinds(&printed),
        [
            "header",
            "mode",
            "user_input",
            "turn_started",
            "request_started",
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
    let data = data_dir("exec-mode-allow");
    assert!(
        exec(&data, &["--mode", "allow", "Hello."], "")
            .status
            .success()
    );
    assert_eq!(mode_of(&data), "allow");
    let data = data_dir("exec-mode-auto");
    let ran = exec(&data, &["--mode", "auto", "--no-sandbox", "Hello."], "");
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(mode_of(&data), "auto");
}

#[test]
fn exec_sends_a_prompt_naming_the_switch_to_the_model_and_stays_in_its_mode() {
    let data = data_dir("exec-switch-text");
    let ran = exec(&data, &["/permissions auto --no-sandbox"], "");
    assert!(ran.status.success(), "{ran:?}");
    let modes: Vec<Value> = session_lines(&data)
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|record| record["type"] == "mode")
        .map(|record| record["mode"].clone())
        .collect();
    assert_eq!(modes, ["ask"]);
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

/// The text and source of each input the one session in `data` recorded.
fn inputs(data: &Path) -> Vec<(String, String)> {
    session_lines(data)
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|record| record["type"] == "user_input")
        .map(|record| {
            (
                record["text"].as_str().unwrap().to_owned(),
                record["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn exec_attaches_piped_input_to_the_prompt_or_takes_it_as_the_prompt() {
    let data = data_dir("exec-stdin-attached");
    let output = exec(&data, &["Summarize this."], "line one\nline two\n");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        inputs(&data),
        [(
            "Summarize this.\n\nline one\nline two\n".to_owned(),
            "exec_arg".to_owned()
        )]
    );
    let data = data_dir("exec-stdin-prompt");
    let output = exec(&data, &[], "Fix the build.\n");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        inputs(&data),
        [("Fix the build.\n".to_owned(), "stdin".to_owned())]
    );
}

#[test]
fn a_headless_start_neither_reads_nor_writes_the_trust_list() {
    let data = data_dir("exec-trust-list");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("trusted-folders.json"), "not json").unwrap();
    let output = exec(&data, &["Hello."], "");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::fs::read_to_string(data.join("trusted-folders.json")).unwrap(),
        "not json"
    );
}

#[test]
fn exec_continue_says_it_sets_queued_input_aside() {
    let data = data_dir("exec-continue-queued");
    assert!(exec(&data, &["First."], "").status.success());
    let lines = session_lines(&data);
    let last: Value = serde_json::from_str(lines.last().unwrap()).unwrap();
    let queued = serde_json::json!({
        "at": last["at"],
        "seq": last["seq"].as_u64().unwrap() + 1,
        "session": last["session"],
        "type": "user_input",
        "text": "Later.",
        "source": "tui",
        "state": "queued",
    });
    let session = std::fs::read_dir(data.join("sessions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(session.join("session.jsonl"))
        .unwrap();
    file.write_all(format!("{queued}\n").as_bytes()).unwrap();
    let output = exec(&data, &["--continue", "Second."], "");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Second.\n");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "openclank: input queued before the session ended was set aside and does not run\n"
    );
}

#[test]
fn exec_continue_goes_on_with_the_session_of_this_directory_used_last() {
    let data = data_dir("exec-continue");
    let none = exec(&data, &["--continue", "Anything?"], "");
    assert_eq!(none.status.code(), Some(1));
    assert!(
        String::from_utf8(none.stderr)
            .unwrap()
            .contains("no earlier session in"),
    );
    assert!(exec(&data, &["First."], "").status.success());
    let output = exec(&data, &["--continue", "Second."], "");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Second.\n");
    let texts: Vec<String> = inputs(&data).into_iter().map(|(text, _)| text).collect();
    assert_eq!(texts, ["First.", "Second."]);
    let kinds = kinds(&session_lines(&data));
    assert_eq!(kinds.iter().filter(|kind| *kind == "resumed").count(), 1);
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "turn_started").count(),
        2
    );
}

#[test]
fn exec_without_a_prompt_fails_with_a_message() {
    let data = data_dir("exec-empty");
    let output = exec(&data, &[], "");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.lines().last(),
        Some("openclank: no prompt: give one, or pipe it on standard input")
    );
}

#[test]
fn exec_refuses_a_proxy_that_is_not_a_complete_url_naming_its_variable() {
    let data = data_dir("exec-proxy");
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OPENCLANK_MODEL", "echo/echo")
        // The first name read, which on Windows, where names ignore case,
        // is the one any spelling of the variable is found under.
        .env_remove("HTTPS_PROXY")
        .env("https_proxy", "proxy.example.com:8080")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim_end(),
        "openclank: https_proxy is not a proxy URL: write it as a complete URL, such as http://proxy.example.com:8080"
    );
    assert!(!data.join("sessions").exists());
}

#[test]
fn exec_refuses_standard_input_it_cannot_read_before_starting_a_session() {
    let data = data_dir("exec-unreadable");
    let output = exec_bytes(&data, &["--json", "Go."], b"one\n\xff\ntwo\n");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("openclank: reading standard input: ")),
        "{stderr}"
    );
    assert_eq!(output.stdout, Vec::<u8>::new());
    assert!(!data.join("sessions").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn exec_reports_output_it_could_not_write_after_recording_the_session() {
    let data = data_dir("exec-full");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .stdin(Stdio::null())
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .lines()
            .any(|line| line.starts_with("openclank: writing the output: ")),
        "{stderr}"
    );
    let last: Value = serde_json::from_str(session_lines(&data).last().unwrap()).unwrap();
    assert_eq!(last["reason"], "exec_done");
}

/// Runs `openclank doctor` with its configuration in `config` and its data in
/// `data`, the model variable unset.
fn doctor(config: &Path, data: &Path) -> Output {
    binary()
        .current_dir(worktree())
        .arg("doctor")
        .env("OPENCLANK_CONFIG_DIR", config)
        .env("OPENCLANK_DATA_DIR", data)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_DOCTOR_KEY", "fixture-key-0123456789")
        .env_remove("OPENCLANK_MODEL")
        .output()
        .unwrap()
}

/// A server on loopback that answers one request 401, as an endpoint asked
/// without its key does, and sends back the request's head.
fn refusing_endpoint() -> (String, std::sync::mpsc::Receiver<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (sender, served) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        let mut buffer = [0; 4096];
        while !head.ends_with(b"\r\n\r\n") {
            let read = std::io::Read::read(&mut stream, &mut buffer).unwrap();
            assert_ne!(read, 0, "the request ended early");
            head.extend_from_slice(&buffer[..read]);
        }
        stream
            .write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n")
            .unwrap();
        sender.send(String::from_utf8(head).unwrap()).unwrap();
    });
    (address, served)
}

/// A configuration whose model's endpoint, with a key, is at `address`.
fn endpoint_at(address: &str) -> String {
    format!(
        "model = \"openrouter/anthropic/claude-sonnet-5.5\"\n\n[endpoints.openrouter]\nprotocol = \"openai_compatible\"\nbase_url = \"http://{address}/api/v1\"\nkey = {{ env = \"OPENCLANK_TEST_DOCTOR_KEY\" }}\n"
    )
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
    let (address, served) = refusing_endpoint();
    std::fs::write(config.join("config.toml"), endpoint_at(&address)).unwrap();
    let configured = doctor(&config, &data);
    let stdout = String::from_utf8(configured.stdout).unwrap();
    assert!(configured.status.success(), "{stdout}");
    assert!(
        stdout.contains("key in $OPENCLANK_TEST_DOCTOR_KEY, reachable"),
        "{stdout}"
    );
    // No credential header, and the key's value nowhere in the request.
    let head = served
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the endpoint was asked");
    assert!(head.starts_with("GET /api/v1/models "), "{head}");
    let lowercase = head.to_ascii_lowercase();
    for header in ["authorization", "x-api-key", "api-key", "cookie"] {
        assert!(!lowercase.contains(&format!("\n{header}:")), "{head}");
    }
    assert!(!head.contains("fixture-key-0123456789"), "{head}");
    assert!(stdout.contains("OPENCLANK_NO_KEYCHAIN is set"), "{stdout}");
    let subjects: Vec<_> = stdout
        .lines()
        .map(|line| {
            line.split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    // Whether this machine has a sandbox and a clipboard program.
    let status = |works: &str| if stdout.contains(works) { "ok" } else { "note" };
    assert_eq!(
        subjects,
        [
            "ok configuration",
            "ok model",
            "ok endpoint",
            "note keychain",
            "ok data",
            "ok commands",
            &format!("{} sandbox", status(" works: ")),
            "ok file",
            &format!("{} clipboard", status(" copies with ")),
            "Nothing failed.",
        ]
    );
}

#[test]
fn doctor_fails_an_endpoint_nothing_listens_at_and_its_model() {
    let config = data_dir("doctor-dead-config");
    let data = data_dir("doctor-dead-data");
    std::fs::create_dir_all(&config).unwrap();
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = closed.local_addr().unwrap().to_string();
    drop(closed);
    std::fs::write(config.join("config.toml"), endpoint_at(&address)).unwrap();
    let dead = doctor(&config, &data);
    assert_eq!(dead.status.code(), Some(1));
    let stdout = String::from_utf8(dead.stdout).unwrap();
    let lines: Vec<_> = stdout.lines().collect();
    assert!(
        lines.contains(&"fail  model                openrouter/anthropic/claude-sonnet-5.5: its endpoint can't be reached"),
        "{stdout}"
    );
    assert_eq!(
        lines.last(),
        Some(&"2 failed: model, endpoint openrouter"),
        "{stdout}"
    );
    // A refused connection on Windows takes about 2 s of the 3 s deadline.
    let refused = format!(
        "fail  endpoint openrouter  nothing is listening at {address}; start the server there"
    );
    let slow = format!("fail  endpoint openrouter  no answer from {address} in 3 s");
    assert!(
        lines.contains(&refused.as_str()) || lines.contains(&slow.as_str()),
        "{stdout}"
    );
}

#[test]
fn a_session_records_the_directory_it_started_in_as_its_workspace() {
    let data = data_dir("exec-nested-project");
    let worktree = data.join("work");
    let nested = worktree.join("src");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(worktree.join(".openclank")).unwrap();
    std::fs::write(worktree.join(".openclank").join("config.toml"), "").unwrap();
    let output = binary()
        .args(["exec", "Hello."])
        .current_dir(&nested)
        .env("OPENCLANK_DATA_DIR", data.join("data"))
        .env("OPENCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let header: Value = serde_json::from_str(&session_lines(&data.join("data"))[0]).unwrap();
    assert_eq!(
        header["workspace"],
        std::fs::canonicalize(nested).unwrap().to_str().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_repository_is_a_warning_and_the_session_still_starts() {
    let data = data_dir("exec-unreadable-git");
    let worktree = data.join("work");
    std::fs::create_dir_all(&worktree).unwrap();
    std::os::unix::fs::symlink(".git", worktree.join(".git")).unwrap();
    let output = binary()
        .args(["exec", "Hello."])
        .current_dir(&worktree)
        .env("OPENCLANK_DATA_DIR", data.join("data"))
        .env("OPENCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("the repository here cannot be read"),
        "{stderr}"
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hello.\n");
}

#[test]
fn a_bad_rules_file_is_shown_and_the_session_still_starts() {
    let data = data_dir("exec-bad-rules");
    std::fs::create_dir_all(data.join("no-config")).unwrap();
    std::fs::write(data.join("no-config/rules.toml"), "allow = [\"a && b\"]\n").unwrap();
    let output = exec(&data, &["Hello."], "");
    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("rules.toml"), "{stderr}");
    assert!(
        stderr.contains("every command asks until it is fixed"),
        "{stderr}"
    );
}

/// Writes a delegated agent's session, newer than every other, as the
/// `delegate` call 5 of the session `parent` would have started it, and
/// returns its id.
fn agent_session(data: &Path, parent: &str) -> String {
    let id = openclank_core::record::SessionId::generate().to_string();
    let header: Value = serde_json::from_str(&session_lines(data)[0]).unwrap();
    let mut header = header;
    header["session"] = id.clone().into();
    let link = serde_json::json!({
        "seq": 2,
        "session": id,
        "at": header["at"],
        "type": "child_of",
        "parent": parent,
        "op": 5,
    });
    let dir = data.join("sessions").join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("session.jsonl"), format!("{header}\n{link}\n")).unwrap();
    id
}

#[test]
fn exec_continue_passes_over_a_delegated_agents_newer_session() {
    let data = data_dir("exec-continue-agent");
    assert!(exec(&data, &["First."], "").status.success());
    let first: Value = serde_json::from_str(&session_lines(&data)[0]).unwrap();
    let parent = first["session"].as_str().unwrap().to_owned();
    let agent = agent_session(&data, &parent);
    let output = exec(&data, &["--continue", "Second."], "");
    assert!(output.status.success(), "{output:?}");
    let parent_file = data.join("sessions").join(&parent).join("session.jsonl");
    let text = std::fs::read_to_string(parent_file).unwrap();
    assert!(text.contains("\"text\":\"Second.\""), "{text}");
    let agent_file = data.join("sessions").join(&agent).join("session.jsonl");
    assert_eq!(
        std::fs::read_to_string(agent_file).unwrap().lines().count(),
        2
    );
}

/// A server on loopback whose every answer quotes the request's
/// `Authorization` header back, as a careless server's error might.
fn quoting_server() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = vec![0; 8192];
            let read = std::io::Read::read(&mut stream, &mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let quoted = request
                .lines()
                .find_map(|line| line.strip_prefix("authorization: "))
                .unwrap_or_default()
                .to_owned();
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":1,"error":{{"code":-32600,"message":"rejected {quoted}"}}}}"#
            );
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).ok();
        }
    });
    url
}

#[test]
fn an_mcp_servers_token_quoted_back_is_redacted_in_doctor_and_an_echo_session() {
    let token = "leak-token-0123456789";
    let config = data_dir("mcp-token-config");
    let data = data_dir("mcp-token-data");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!(
            "[mcp_servers.leaky]\nurl = \"{}\"\nbearer_token_env_var = \"OPENCLANK_TEST_MCP_TOKEN\"\n",
            quoting_server()
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = binary()
            .current_dir(worktree())
            .args(args)
            .env("OPENCLANK_CONFIG_DIR", &config)
            .env("OPENCLANK_DATA_DIR", &data)
            .env("OPENCLANK_NO_KEYCHAIN", "1")
            .env("OPENCLANK_TEST_MCP_TOKEN", token)
            .env_remove("OPENCLANK_MODEL")
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
            + &String::from_utf8_lossy(&output.stderr)
    };
    for said in [
        run(&["doctor"]),
        run(&["exec", "--model", "echo/echo", "hello"]),
    ] {
        assert!(said.contains("rejected Bearer [REDACTED"), "{said}");
        assert!(!said.contains(token), "{said}");
    }
}

#[test]
fn exec_runs_a_goal_to_its_end_and_exits_one_when_it_isnt_met() {
    let data = data_dir("exec-goal");
    let output = exec(&data, &["/goal reply with done"], "");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("openclank: the goal wasn't met: the judge's answer was unclear"),
        "{stderr}"
    );
    let kinds = kinds(&session_lines(&data));
    assert!(kinds.contains(&"goal".to_owned()), "{kinds:?}");
}

#[test]
fn a_stop_hook_from_your_configuration_sends_the_model_back_once_and_doctor_lists_it() {
    let config = data_dir("hooks-config");
    let data = data_dir("hooks-data");
    std::fs::create_dir_all(&config).unwrap();
    let marker = config.join("asked-once");
    let command = if cfg!(windows) {
        format!(
            "if (Test-Path '{0}') {{ exit 0 }}; New-Item '{0}' | Out-Null; [Console]::Error.Write('run the tests'); exit 2",
            marker.display()
        )
    } else {
        format!(
            "if [ -e '{0}' ]; then exit 0; fi; touch '{0}'; printf 'run the tests' >&2; exit 2",
            marker.display()
        )
    };
    let text = format!(
        "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = {}\n\n[[hooks.Notification]]\n[[hooks.Notification.hooks]]\ntype = \"command\"\ncommand = \"true\"\n",
        toml_edit::Value::from(command).to_string().trim()
    );
    std::fs::write(config.join("config.toml"), text).unwrap();
    let run = |args: &[&str]| {
        binary()
            .current_dir(worktree())
            .args(args)
            .env("OPENCLANK_CONFIG_DIR", &config)
            .env("OPENCLANK_DATA_DIR", &data)
            .env("OPENCLANK_NO_KEYCHAIN", "1")
            .env("OPENCLANK_MODEL", "echo/echo")
            .output()
            .unwrap()
    };
    let doctor = String::from_utf8(run(&["doctor"]).stdout).unwrap();
    assert!(doctor.contains("hook Stop"), "{doctor}");
    assert!(
        doctor.contains("Notification isn't run by this build"),
        "{doctor}"
    );
    let exec = run(&["exec", "hello"]);
    assert!(
        exec.status.success(),
        "{}",
        String::from_utf8_lossy(&exec.stderr)
    );
    let stderr = String::from_utf8(exec.stderr).unwrap();
    assert!(stderr.contains("Stop hook"), "{stderr}");
    let stdout = String::from_utf8(exec.stdout).unwrap();
    assert!(
        stdout.contains("run the tests"),
        "the echo answers the reason: {stdout}"
    );
    let kinds = kinds(&session_lines(&data));
    assert_eq!(
        kinds.iter().filter(|kind| *kind == "turn_started").count(),
        2,
        "{kinds:?}"
    );
    assert!(kinds.contains(&"hook_ran".to_owned()), "{kinds:?}");
}

#[cfg(unix)]
#[test]
fn the_echo_masks_a_relays_kept_secret_as_any_model_does() {
    use std::os::unix::fs::PermissionsExt as _;

    let config = data_dir("echo-relay-config");
    let data = data_dir("echo-relay-data");
    let secret = "7d".repeat(32);
    let keys = config.join("keys");
    std::fs::create_dir_all(&keys).unwrap();
    std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(keys.join("remote.local"), format!("{secret}\n")).unwrap();
    std::fs::set_permissions(
        keys.join("remote.local"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    std::fs::write(
        config.join("config.toml"),
        "model = \"echo/echo\"\n[remote]\naddress = \"https://tunnel.example.net\"\nrelay = \"local\"\nsecrets = \"file\"\n",
    )
    .unwrap();
    let output = binary()
        .current_dir(worktree())
        .args(["exec", &format!("The relay's secret is {secret}.")])
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env_remove("OPENCLANK_MODEL")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains(&secret), "{stdout}");
    assert!(stdout.contains("[REDACTED:credential]"), "{stdout}");
    let records = session_lines(&data).concat();
    assert!(!records.contains(&secret), "{records}");
}
