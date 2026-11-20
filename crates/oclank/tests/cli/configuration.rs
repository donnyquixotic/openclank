#[cfg(unix)]
use std::ffi::OsStr;

use super::*;

/// The fixture endpoint's key.
const KEY: &str = "fixture-key-0123456789";

/// Serves each chat completion of `streams` in turn on a loopback port and
/// hands back the requests it was sent, headers and body.
fn serve(streams: Vec<&'static str>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Read};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for stream in streams {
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
            requests.push(request);
        }
        requests
    });
    (port, server)
}

/// A `config.toml` whose model is the fixture endpoint's on `port`.
fn fixture_config(port: u16) -> String {
    format!(
        r#"model = "fixture/small"

[endpoints.fixture]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:{port}/v1"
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
    )
}

#[test]
fn exec_talks_to_the_configured_endpoint_with_its_key_in_one_header() {
    let (port, server) = serve(vec![concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi there.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    )]);
    let data = data_dir("exec-configured");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), fixture_config(port)).unwrap();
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
    let request = server.join().unwrap().remove(0);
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
    let text = concat!(
        "model = \"native/m\"\n\n[endpoints.native]\nprotocol = \"anthropic_messages\"\n",
        "base_url = \"ftp://api.example\"\nkey = { env = \"OCLANK_TEST_KEY\" }\n\n",
        "[[models]]\nendpoint = \"native\"\nmodel = \"m\"\nname = \"M\"\ncontext = 10\n",
        "max_output = 5\nimages = false\ntools = true\nreasoning = \"none\"\n",
    );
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
fn setup_tries_a_local_server_then_writes_the_configuration() {
    let (port, server) = serve(vec![concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    )]);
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
    let answers = format!("4\nhttp://127.0.0.1:{port}/v1\n\nsmall-coder\n");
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
    let request = server.join().unwrap().remove(0);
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
    assert!(!written.contains("prices"), "{written}");
}

/// The configuration of an unreachable `fixture/small`, whose key comes
/// from `OCLANK_TEST_KEY`.
const UNREACHABLE: &str = "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\nkey = { env = \"OCLANK_TEST_KEY\" }\n\n[[models]]\nendpoint = \"fixture\"\nmodel = \"small\"\nname = \"Small\"\ncontext = 8192\nmax_output = 1024\nprices = { input = \"1\", output = \"2\" }\nimages = false\ntools = true\nreasoning = \"none\"\n";

/// Runs `oclank exec` with `args` on the configuration in `data`, the key
/// variable set to `key` when there is one.
fn exec_keyed(data: &Path, args: &[&str], key: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oclank"));
    command
        .current_dir(worktree())
        .arg("exec")
        .args(args)
        .env("OCLANK_DATA_DIR", data)
        .env("OCLANK_CONFIG_DIR", data.join("config"))
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env_remove("OCLANK_MODEL")
        .env_remove("OCLANK_TEST_KEY")
        .stdin(Stdio::null());
    if let Some(key) = key {
        command.env("OCLANK_TEST_KEY", key);
    }
    command.output().unwrap()
}

#[test]
fn a_resumed_session_keeps_its_model_unless_that_model_is_no_longer_configured() {
    let data = data_dir("exec-continue-model");
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(data.join("config/config.toml"), UNREACHABLE).unwrap();
    // The request fails, but the session is recorded on its model.
    let first = exec_keyed(&data, &["First."], Some(KEY));
    assert_eq!(first.status.code(), Some(1), "{first:?}");
    let lines = session_lines(&data).len();
    // Still configured, but its key is missing: the resume fails, on no
    // other model.
    let keyless = exec_keyed(&data, &["--continue", "Second."], None);
    assert_eq!(keyless.status.code(), Some(1), "{keyless:?}");
    assert!(
        String::from_utf8(keyless.stderr)
            .unwrap()
            .contains("OCLANK_TEST_KEY")
    );
    assert_eq!(session_lines(&data).len(), lines);
    // No longer configured: the configured model takes over.
    std::fs::write(data.join("config/config.toml"), "model = \"echo/echo\"\n").unwrap();
    let moved = exec_keyed(&data, &["--continue", "Second."], None);
    assert!(moved.status.success(), "{moved:?}");
    let switched: Vec<Value> = session_lines(&data)
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|record| record["type"] == "model")
        .collect();
    assert_eq!(switched.len(), 1);
    assert_eq!(switched[0]["model"]["endpoint"], "echo");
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
        "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\nkey = { env = \"OCLANK_TEST_KEY\" }\n\n[[models]]\nendpoint = \"fixture\"\nmodel = \"small\"\nname = \"Small\"\ncontext = 8192\nmax_output = 1024\nprices = { input = \"1\", output = \"2\" }\nimages = false\ntools = true\nreasoning = \"none\"\n",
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
        "oclank: the working directory's path holds a configured key; nothing was started"
    );
    assert!(!data.join("sessions").exists());
}

#[test]
fn a_run_that_completes_after_a_refusal_exits_0_and_says_what_was_refused() {
    let (port, server) = serve(vec![
        concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"type\":\"function\",\"function\":{\"name\":\"web_fetch\",\"arguments\":\"{\\\"url\\\":\\\"https://example.com/\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
        concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"It was refused.\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
    ]);
    let data = data_dir("exec-refused-call");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), fixture_config(port)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(worktree())
        .args(["exec", "What does example.com say?"])
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", &config)
        .env("OCLANK_NO_KEYCHAIN", "1")
        .env("OCLANK_TEST_KEY", KEY)
        .env_remove("OCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "It was refused.\n"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(
            "Fetch https://example.com/: Approval required; a headless session cannot ask"
        ),
        "{stderr}"
    );
    let requests = server.join().unwrap();
    assert!(
        requests[1].contains("a headless session cannot ask"),
        "{}",
        requests[1]
    );
}

#[test]
fn exec_starts_in_the_configured_mode_unless_the_flag_names_one() {
    let mode_record = |output: &Output| {
        String::from_utf8(output.stdout.clone())
            .unwrap()
            .lines()
            .find(|line| line.contains(r#""type":"mode""#))
            .map(str::to_owned)
            .unwrap()
    };
    let text = "model = \"echo/echo\"\nmode = \"read-only\"\n";
    let configured = exec_configured("exec-mode-configured", text, &["--json"], None);
    assert!(configured.status.success(), "{configured:?}");
    assert!(mode_record(&configured).contains(r#""mode":"read-only""#));
    let flagged = exec_configured("exec-mode-flag", text, &["--json", "--mode", "ask"], None);
    assert!(flagged.status.success(), "{flagged:?}");
    assert!(mode_record(&flagged).contains(r#""mode":"ask""#));
}

/// Runs `exec` in full-auto with `extra` arguments and `variables`, from
/// `dir`, on the echo model.
#[cfg(unix)]
fn full_auto(name: &str, dir: &Path, extra: &[&str], variables: &[(&str, &OsStr)]) -> Output {
    let data = data_dir(name);
    Command::new(env!("CARGO_BIN_EXE_oclank"))
        .current_dir(dir)
        .args(["exec", "--mode", "full-auto"])
        .args(extra)
        .arg("Hello.")
        .env("OCLANK_DATA_DIR", &data)
        .env("OCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OCLANK_MODEL", "echo/echo")
        .env("OCLANK_NO_KEYCHAIN", "1")
        .envs(variables.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn full_auto_without_a_sandbox_refuses_with_doctors_line() {
    let refused = full_auto(
        "exec-full-auto-refused",
        &worktree(),
        &[],
        &[("PATH", OsStr::new("/nonexistent"))],
    );
    assert_eq!(refused.status.code(), Some(1));
    let said = String::from_utf8(refused.stderr).unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(
        said.trim_end(),
        "oclank: sandbox unavailable: bubblewrap isn't installed (sudo apt install bubblewrap). Full-auto needs --no-sandbox"
    );
    assert!(said.ends_with("Full-auto needs --no-sandbox\n"), "{said}");
}

#[cfg(unix)]
#[test]
fn full_auto_with_no_sandbox_says_so_and_runs() {
    let ran = full_auto(
        "exec-full-auto-no-sandbox",
        &worktree(),
        &["--no-sandbox"],
        &[],
    );
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(
        String::from_utf8(ran.stderr).unwrap(),
        "The sandbox is off: commands run as you, without asking.\n"
    );
}

#[cfg(unix)]
#[test]
fn full_auto_refuses_to_start_in_your_home_directory() {
    let home = data_dir("exec-full-auto-home");
    std::fs::create_dir_all(&home).unwrap();
    let refused = full_auto(
        "exec-full-auto-home-data",
        &home,
        &["--no-sandbox"],
        &[("HOME", home.as_os_str())],
    );
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8(refused.stderr)
            .unwrap()
            .contains("Full-auto doesn't start in your home directory or /"),
    );
}

#[test]
fn a_continued_session_starts_in_the_configured_mode_too() {
    let data = data_dir("exec-mode-continue");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "model = \"echo/echo\"\nmode = \"read-only\"\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_oclank"))
            .current_dir(worktree())
            .arg("exec")
            .args(args)
            .env("OCLANK_DATA_DIR", &data)
            .env("OCLANK_CONFIG_DIR", &config)
            .env("OCLANK_NO_KEYCHAIN", "1")
            .env_remove("OCLANK_MODEL")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    assert!(run(&["Hello."]).status.success());
    let continued = run(&["--continue", "--json", "Again."]);
    assert!(continued.status.success(), "{continued:?}");
    let modes: Vec<String> = String::from_utf8(continued.stdout)
        .unwrap()
        .lines()
        .filter(|line| line.contains(r#""type":"mode""#))
        .map(str::to_owned)
        .collect();
    assert_ne!(modes, Vec::<String>::new());
    assert!(
        modes
            .iter()
            .all(|line| line.contains(r#""mode":"read-only""#)),
        "{modes:?}"
    );
}
