#[cfg(unix)]
use std::ffi::OsStr;

use super::*;
#[cfg(unix)]
use crate::endpoint::shell_call;
use crate::endpoint::{KEY, fixture_config, serve};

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
    let output = binary()
        .current_dir(worktree())
        .args(["exec", &format!("Say hi; the key is {KEY}.")])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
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
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    let expected = format!(
        "openclank: no configuration at {}",
        data.join("config").join("config.toml").display()
    );
    assert_eq!(stderr.trim_end(), expected);
    assert!(!data.join("sessions").exists());
}

#[test]
fn the_model_flag_wins_over_the_variable() {
    let data = data_dir("exec-flag");
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "--model", "echo/echo", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .env("OPENCLANK_MODEL", "nowhere/at-all")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Hello.\n");
    let malformed = binary()
        .current_dir(worktree())
        .args(["exec", "--model", "echo", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(malformed.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(malformed.stderr).unwrap().trim_end(),
        "openclank: --model: `echo` is not `endpoint/model`"
    );
    let variable = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .env("OPENCLANK_MODEL", "echo")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(variable.stderr).unwrap().trim_end(),
        "openclank: OPENCLANK_MODEL: `echo` is not `endpoint/model`"
    );
}

/// Runs `openclank exec` on `config`, whose `config.toml` holds `text`, with
/// `extra` arguments before the prompt and `variable` as the model variable.
fn exec_configured(name: &str, text: &str, extra: &[&str], variable: Option<&str>) -> Output {
    let data = data_dir(name);
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let mut command = binary();
    command
        .current_dir(worktree())
        .arg("exec")
        .args(extra)
        .arg("Hello.")
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .stdin(Stdio::null());
    match variable {
        Some(model) => command.env("OPENCLANK_MODEL", model),
        None => command.env_remove("OPENCLANK_MODEL"),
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
    // A port nothing listens on, so nothing reaches the network.
    let stale = "model = \"gone/m\"\n\n[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n";
    let unchosen = exec_configured("exec-stale", stale, &[], None);
    let stderr = String::from_utf8(unchosen.stderr).unwrap();
    assert!(
        stderr.contains("names endpoint `gone`, which is not configured"),
        "{stderr}"
    );
    // Chosen either way, the model gets past the stale one and starts.
    for output in [
        exec_configured("exec-stale-flag", stale, &["--model", "gw/m"], None),
        exec_configured("exec-stale-variable", stale, &[], Some("gw/m")),
    ] {
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.starts_with("openclank: `gw/m` isn't in the catalog"),
            "{stderr}"
        );
    }
}

#[test]
fn exec_withholds_a_key_it_read_from_a_later_error() {
    let text = format!(
        "model = \"leaky/m\"\n\n[endpoints.leaky]\nprotocol = \"openai_compatible\"\nbase_url = \"{KEY}://host\"\nkey = {{ env = \"OPENCLANK_TEST_KEY\" }}\n\n[[models]]\nendpoint = \"leaky\"\nmodel = \"m\"\nname = \"M\"\ncontext = 10\nmax_output = 5\nprices = {{ input = \"1\", output = \"1\" }}\nimages = false\ntools = true\nreasoning = \"none\"\n"
    );
    let data = data_dir("exec-leaky");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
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
        "base_url = \"ftp://api.example\"\nkey = { env = \"OPENCLANK_TEST_KEY\" }\n\n",
        "[[models]]\nendpoint = \"native\"\nmodel = \"m\"\nname = \"M\"\ncontext = 10\n",
        "max_output = 5\nimages = false\ntools = true\nreasoning = \"none\"\n",
    );
    let data = data_dir("exec-word-key");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), text).unwrap();
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", "endpoint")
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("endpoint"), "{stderr}");
    assert!(stderr.contains("[REDACTED:credential]"), "{stderr}");
}

#[test]
fn setup_offers_a_local_server_a_tool_says_whether_it_was_called_and_saves() {
    let called = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"check\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    // Text that only looks like a call is no call.
    let text = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"{\\\"name\\\":\\\"check\\\",\\\"arguments\\\":{}}\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let cut_off = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Let me think\"},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    for (case, reply, said) in [
        ("called", called, "It answered and called the tool.\n"),
        (
            "text",
            text,
            "It answered but didn't call the tool it was offered; OpenClank needs a model that supports tool calls.\n",
        ),
        ("cut-off", cut_off, "It answered.\n"),
    ] {
        // The server first lists its one model, which setup offers as 1.
        let listing = r#"{"object":"list","data":[{"id":"small-coder"}]}"#;
        let (port, server) = serve(vec![listing, reply]);
        let data = data_dir(&format!("setup-local-{case}"));
        let config = data.join("config");
        let mut child = binary()
            .current_dir(worktree())
            .arg("setup")
            .env("OPENCLANK_CONFIG_DIR", &config)
            .env("OPENCLANK_NO_KEYCHAIN", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // 13 is a local server; the last answer declines Context7.
        let answers = format!("13\nhttp://127.0.0.1:{port}/v1\n\n1\nn\n");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answers.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.contains(&format!("short request...\n{said}")),
            "{stdout}"
        );
        assert!(stdout.contains("  1. small-coder\n"), "{stdout}");
        let mut requests = server.join().unwrap();
        assert!(
            requests[0].starts_with("GET /v1/models "),
            "{}",
            requests[0]
        );
        let request = requests.remove(1);
        assert!(request.contains("\"model\":\"small-coder\""), "{request}");
        assert!(request.contains("\"name\":\"check\""), "{request}");
        assert!(request.contains("\"tool_choice\":\"auto\""), "{request}");
        assert!(request.contains("\"max_tokens\":128"), "{request}");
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
}

/// The configuration of an unreachable `fixture/small`, whose key comes
/// from `OPENCLANK_TEST_KEY`.
const UNREACHABLE: &str = "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\nkey = { env = \"OPENCLANK_TEST_KEY\" }\n\n[[models]]\nendpoint = \"fixture\"\nmodel = \"small\"\nname = \"Small\"\ncontext = 8192\nmax_output = 1024\nprices = { input = \"1\", output = \"2\" }\nimages = false\ntools = true\nreasoning = \"none\"\n";

/// Runs `openclank exec` with `args` on the configuration in `data`, the key
/// variable set to `key` when there is one.
fn exec_keyed(data: &Path, args: &[&str], key: Option<&str>) -> Output {
    let mut command = binary();
    command
        .current_dir(worktree())
        .arg("exec")
        .args(args)
        .env("OPENCLANK_DATA_DIR", data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env_remove("OPENCLANK_MODEL")
        .env_remove("OPENCLANK_TEST_KEY")
        .stdin(Stdio::null());
    if let Some(key) = key {
        command.env("OPENCLANK_TEST_KEY", key);
    }
    command.output().unwrap()
}

#[test]
fn a_resumed_session_keeps_its_model_and_effort_unless_that_model_is_no_longer_configured() {
    let data = data_dir("exec-continue-model");
    std::fs::create_dir_all(data.join("config")).unwrap();
    let configure = |effort: &str, endpoint: &str| {
        let text = format!("effort = \"{effort}\"\n{UNREACHABLE}").replace("fixture", endpoint);
        std::fs::write(data.join("config/config.toml"), text).unwrap();
    };
    let switched = || -> Vec<Value> {
        session_lines(&data)
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["type"] == "model")
            .map(|record| record["model"].clone())
            .collect()
    };
    // Each request fails, but the session is recorded on its model.
    configure("high", "fixture");
    let first = exec_keyed(&data, &["First."], Some(KEY));
    assert_eq!(first.status.code(), Some(1), "{first:?}");
    // Resumed at the effort it ran at, not the one configured now.
    configure("low", "fixture");
    let resumed = exec_keyed(&data, &["--continue", "Second."], Some(KEY));
    assert_eq!(resumed.status.code(), Some(1), "{resumed:?}");
    assert_eq!(switched(), Vec::<Value>::new());
    // The launch line's model runs at the configured effort.
    let named = ["--continue", "--model", "fixture/small", "Third."];
    let named = exec_keyed(&data, &named, Some(KEY));
    assert_eq!(named.status.code(), Some(1), "{named:?}");
    let low = serde_json::json!({"endpoint": "fixture", "model": "small", "effort": "low"});
    assert_eq!(switched(), std::slice::from_ref(&low));
    let lines = session_lines(&data).len();
    // Still configured, but its key is missing: the resume fails, on no
    // other model.
    let keyless = exec_keyed(&data, &["--continue", "Second."], None);
    assert_eq!(keyless.status.code(), Some(1), "{keyless:?}");
    assert!(
        String::from_utf8(keyless.stderr)
            .unwrap()
            .contains("OPENCLANK_TEST_KEY")
    );
    assert_eq!(session_lines(&data).len(), lines);
    // No longer configured: the configured model takes over, at the
    // configured effort.
    configure("medium", "moved");
    let moved = exec_keyed(&data, &["--continue", "Fourth."], Some(KEY));
    assert_eq!(moved.status.code(), Some(1), "{moved:?}");
    let medium = serde_json::json!({"endpoint": "moved", "model": "small", "effort": "medium"});
    assert_eq!(switched(), [low, medium]);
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
        "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\nkey = { env = \"OPENCLANK_TEST_KEY\" }\n\n[[models]]\nendpoint = \"fixture\"\nmodel = \"small\"\nname = \"Small\"\ncontext = 8192\nmax_output = 1024\nprices = { input = \"1\", output = \"2\" }\nimages = false\ntools = true\nreasoning = \"none\"\n",
    )
    .unwrap();
    let output = binary()
        .args(["exec", "Hello."])
        .current_dir(&inside)
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr.trim_end(),
        "openclank: the working directory's path holds a configured key; nothing was started"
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
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "What does example.com say?"])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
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
fn reasoning_and_a_calls_signature_go_back_with_every_later_request() {
    let (port, server) = serve(vec![
        concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Read first.\"}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"notes.txt\\\"}\"},\"extra_content\":{\"google\":{\"thought_signature\":\"c2ln\"}}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
        concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Answer now.\"}}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Nothing there.\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
        concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Still nothing.\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ),
    ]);
    let data = data_dir("exec-provider-state");
    std::fs::create_dir_all(data.join("config")).unwrap();
    let config = fixture_config(port).replace(
        "dialect = { usage_include = true }",
        "dialect = { usage_include = true, reasoning_delta_field = \"reasoning_content\" }",
    );
    std::fs::write(data.join("config/config.toml"), config).unwrap();
    let first = exec_keyed(&data, &["What do the notes say?"], Some(KEY));
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let again = exec_keyed(&data, &["--continue", "And now?"], Some(KEY));
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    let requests = server.join().unwrap();
    let signed = r#""function":{"name":"read","arguments":"{\"path\":\"notes.txt\"}"},"extra_content":{"google":{"thought_signature":"c2ln"}}}],"reasoning_content":"Read first.""#;
    for request in &requests[1..] {
        assert!(request.contains(signed), "{request}");
    }
    assert!(
        requests[2].contains(r#""content":"Nothing there.","reasoning_content":"Answer now.""#),
        "{}",
        requests[2]
    );
}

#[test]
fn openais_reasoning_and_phase_go_back_unchanged_and_in_place_after_a_resume_too() {
    // Written with its keys in the order the records keep them.
    let reasoning = r#"{"encrypted_content":"gAAA","id":"rs_1","summary":[],"type":"reasoning"}"#;
    let first = format!(
        "{}{}{}{}{}{}",
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n",
        format_args!(
            "data: {{\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{reasoning}}}\n\n"
        ),
        "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":{\"type\":\"message\",\"phase\":\"commentary\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"output_index\":1,\"delta\":\"Reading.\"}\n\n",
        "data: {\"type\":\"response.output_item.added\",\"output_index\":2,\"item\":{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"\"}}\n\ndata: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":2,\"delta\":\"{\\\"path\\\":\\\"notes.txt\\\"}\"}\n\ndata: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"notes.txt\\\"}\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}}\n\n",
    );
    let answer = |text: &str| {
        format!(
            "data: {{\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"{text}\"}}\n\ndata: {{\"type\":\"response.completed\",\"response\":{{\"usage\":{{\"input_tokens\":10,\"output_tokens\":5}}}}}}\n\n"
        )
    };
    let (port, server) = serve(vec![
        first,
        answer("Nothing there."),
        answer("Still nothing."),
    ]);
    let data = data_dir("exec-responses-state");
    std::fs::create_dir_all(data.join("config")).unwrap();
    let config = fixture_config(port).replace(
        "protocol = \"openai_compatible\"",
        "protocol = \"openai_responses\"",
    );
    std::fs::write(data.join("config/config.toml"), config).unwrap();
    let first = exec_keyed(&data, &["What do the notes say?"], Some(KEY));
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let again = exec_keyed(&data, &["--continue", "And now?"], Some(KEY));
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    let requests = server.join().unwrap();
    assert!(
        requests[0].starts_with("POST /v1/responses "),
        "{}",
        requests[0]
    );
    let replayed = format!(
        r#"{reasoning},{{"type":"message","role":"assistant","content":"Reading.","phase":"commentary"}},{{"type":"function_call","call_id":"c1","name":"read","arguments":"{{\"path\":\"notes.txt\"}}"}},{{"type":"function_call_output","call_id":"c1","output":"notes.txt does not exist."}}"#
    );
    for request in &requests[1..] {
        assert!(request.contains(&replayed), "{request}");
        assert!(request.contains(r#""store":false"#), "{request}");
    }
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
    let text = "model = \"echo/echo\"\nmode = \"read\"\n";
    let configured = exec_configured("exec-mode-configured", text, &["--json"], None);
    assert!(configured.status.success(), "{configured:?}");
    assert!(mode_record(&configured).contains(r#""mode":"read""#));
    let flagged = exec_configured("exec-mode-flag", text, &["--json", "--mode", "ask"], None);
    assert!(flagged.status.success(), "{flagged:?}");
    assert!(mode_record(&flagged).contains(r#""mode":"ask""#));
}

/// Runs `exec` in auto mode with `extra` arguments and `variables`, from
/// `dir`, on the echo model.
#[cfg(unix)]
fn auto(name: &str, dir: &Path, extra: &[&str], variables: &[(&str, &OsStr)]) -> Output {
    let data = data_dir(name);
    binary()
        .current_dir(dir)
        .args(["exec", "--mode", "auto"])
        .args(extra)
        .arg("Hello.")
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("no-config"))
        .env("OPENCLANK_MODEL", "echo/echo")
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .envs(variables.iter().copied())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn auto_without_a_sandbox_refuses_with_doctors_line() {
    let refused = auto(
        "exec-auto-refused",
        &worktree(),
        &[],
        &[("PATH", OsStr::new("/nonexistent"))],
    );
    assert_eq!(refused.status.code(), Some(1));
    let said = String::from_utf8(refused.stderr).unwrap();
    assert_eq!(
        said.trim_end(),
        "openclank: sandbox unavailable: bubblewrap isn't installed. Install your distribution's bubblewrap package (with apt: sudo apt install bubblewrap), then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
    );
}

#[cfg(unix)]
#[test]
fn auto_with_no_sandbox_says_so_and_runs() {
    let ran = auto("exec-auto-no-sandbox", &worktree(), &["--no-sandbox"], &[]);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(
        String::from_utf8(ran.stderr).unwrap(),
        "The sandbox is off: commands run as you, without asking.\n"
    );
}

#[cfg(unix)]
#[test]
fn json_says_where_auto_runs_commands_on_a_line_of_its_own() {
    let printed = |ran: Output| -> Vec<Value> {
        assert!(ran.status.success(), "{ran:?}");
        String::from_utf8(ran.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    for (name, extra, runs) in [
        ("exec-json-sandboxed", &["--json"][..], "sandboxed"),
        (
            "exec-json-unsandboxed",
            &["--json", "--no-sandbox"],
            "unsandboxed",
        ),
    ] {
        let lines = printed(auto(name, &worktree(), extra, &[]));
        let said: Vec<_> = lines
            .iter()
            .filter(|line| line["type"] == "auto_runs")
            .collect();
        let session = &lines[0]["session"];
        assert_eq!(
            said,
            [&serde_json::json!({"type": "auto_runs", "session": session, "runs": runs})]
        );
    }
    let text = "model = \"echo/echo\"\n";
    let asking = exec_configured("exec-json-ask", text, &["--json", "--no-sandbox"], None);
    assert!(
        printed(asking)
            .iter()
            .all(|line| line["type"] != "auto_runs")
    );
}

#[test]
fn no_sandbox_says_nothing_in_another_mode() {
    let text = "model = \"echo/echo\"\nmode = \"ask\"\n";
    let ran = exec_configured("exec-ask-no-sandbox", text, &["--no-sandbox"], None);
    assert!(ran.status.success(), "{ran:?}");
    assert_eq!(String::from_utf8(ran.stderr).unwrap(), "");
}

/// Runs `exec` with `extra` arguments and auto without the sandbox as the
/// configured mode, on a model that writes a file outside the folder;
/// returns the output and whether the file was written. The folder is your
/// home folder when `home` says so.
#[cfg(unix)]
fn saved_without_a_sandbox(name: &str, extra: &[&str], home: bool) -> (Output, bool) {
    let data = data_dir(name);
    let (config, work) = (data.join("config"), data.join("work"));
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let written = data.join("written");
    let (port, _server) = serve(vec![
        shell_call(&format!("echo > '{}'", written.display())),
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_owned(),
    ]);
    let text = format!("mode = \"auto-no-sandbox\"\n{}", fixture_config(port));
    std::fs::write(config.join("config.toml"), text).unwrap();
    let mut command = binary();
    if home {
        command.env("HOME", &work);
    }
    let output = command
        .current_dir(&work)
        .arg("exec")
        .args(extra)
        .arg("Write it.")
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env("OPENCLANK_TEST_KEY", KEY)
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (output, written.exists())
}

#[cfg(unix)]
#[test]
fn exec_in_a_saved_auto_without_the_sandbox_says_so_unless_the_flag_names_a_mode() {
    let off = "The sandbox is off: commands run as you, without asking.\n";
    let (ran, written) = saved_without_a_sandbox("exec-saved-no-sandbox", &[], false);
    assert!(ran.status.success(), "{ran:?}");
    assert!(String::from_utf8(ran.stderr).unwrap().starts_with(off));
    assert!(written);
    let (ran, written) = saved_without_a_sandbox("exec-saved-ask", &["--mode", "ask"], false);
    assert!(!String::from_utf8(ran.stderr).unwrap().contains(off));
    assert!(!written);
    let (ran, written) = saved_without_a_sandbox("exec-saved-home", &[], true);
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(said.contains("asking. This is your home folder"), "{said}");
    assert!(written);
}

#[cfg(unix)]
#[test]
fn your_home_folder_and_a_root_refuse_auto_and_run_it_without_the_sandbox_with_a_warning() {
    let home = data_dir("exec-auto-home");
    std::fs::create_dir_all(&home).unwrap();
    for (folder, warning) in [
        (
            &*home,
            "The sandbox is off: commands run as you, without asking. This is your home folder, so file edits reach all of it too.\n",
        ),
        (
            Path::new("/"),
            "The sandbox is off: commands run as you, without asking. This is a root folder, so file edits reach every file you can write too.\n",
        ),
    ] {
        let ran = |extra: &[&str]| {
            let variables = [("HOME", home.as_os_str())];
            auto("exec-auto-home-data", folder, extra, &variables)
        };
        let refused = ran(&[]);
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(refused.stderr).unwrap(),
            "openclank: Auto's sandbox can't protect your home folder or a root, such as / or C:\\: a command could change your shell's start files and the programs you run. Use auto in a project folder; here, use ask, allow or auto (no sandbox).\n"
        );
        for extra in [&["--no-sandbox"][..], &["--no-sandbox", "--json"]] {
            let off = ran(extra);
            assert!(off.status.success(), "{off:?}");
            assert_eq!(String::from_utf8(off.stderr).unwrap(), warning);
        }
    }
}

#[test]
fn a_continued_session_starts_in_the_configured_mode_too() {
    let data = data_dir("exec-mode-continue");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "model = \"echo/echo\"\nmode = \"read\"\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        binary()
            .current_dir(worktree())
            .arg("exec")
            .args(args)
            .env("OPENCLANK_DATA_DIR", &data)
            .env("OPENCLANK_CONFIG_DIR", &config)
            .env("OPENCLANK_NO_KEYCHAIN", "1")
            .env_remove("OPENCLANK_MODEL")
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
        modes.iter().all(|line| line.contains(r#""mode":"read""#)),
        "{modes:?}"
    );
}

#[test]
fn remote_forget_forgets_a_phone_by_name_or_every_one_and_says_so() {
    let data = data_dir("remote-forget");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    let key = "A".repeat(43);
    let phones = format!(
        "[[phones]]\nname = \"Pixel 9\"\nkey = \"{key}\"\npaired = \"2026-11-27T00:00:00Z\"\n\n\
         [[phones]]\nname = \"iPad\"\nkey = \"{key}\"\npaired = \"2026-11-27T00:00:00Z\"\n"
    );
    std::fs::write(config.join("phones.toml"), phones).unwrap();
    let forget = |arguments: &[&str]| {
        binary()
            .args(["remote", "forget"])
            .args(arguments)
            .env("OPENCLANK_CONFIG_DIR", &config)
            .output()
            .unwrap()
    };
    let output = forget(&["Pixel 9"]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Forgot Pixel 9"));
    let output = forget(&["Pixel 9"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no paired phone is named `Pixel 9`"));
    let output = forget(&["--all"]);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Forgot iPad"),
        "{output:?}"
    );
    assert!(
        !std::fs::read_to_string(config.join("phones.toml"))
            .unwrap()
            .contains("name")
    );
    assert!(!forget(&[]).status.success(), "a name or --all is needed");
}

/// `exec` on the echo with its standard input piped, `task` written to it
/// after `wait`; standard error and standard output.
fn exec_reading(label: &str, wait: std::time::Duration, task: &str) -> (String, String) {
    let data = data_dir(label);
    let mut child = binary()
        .current_dir(worktree())
        .args(["exec", "--model", "echo/echo"])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    std::thread::sleep(wait);
    input.write_all(task.as_bytes()).unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    (
        String::from_utf8(output.stderr).unwrap(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[test]
fn exec_says_it_reads_the_task_from_standard_input_once_it_has_waited_a_while() {
    let line = "openclank: reading the task from standard input until it ends";

    let (quiet, answered) = exec_reading(
        "exec-stdin-late",
        std::time::Duration::from_secs(4),
        "Hello.",
    );
    let (prompt, _) = exec_reading("exec-stdin-now", std::time::Duration::ZERO, "Hello.");

    assert!(quiet.contains(line), "{quiet}");
    assert_eq!(answered, "Hello.\n");
    assert!(!prompt.contains(line), "{prompt}");
}

#[test]
fn exec_says_once_that_a_model_the_catalog_lacks_runs_on_what_is_assumed() {
    let data = data_dir("exec-assumed-limits");
    let config = data.join("config");
    std::fs::create_dir_all(&config).unwrap();
    // A port nothing listens on: the request fails, after the line.
    std::fs::write(
        config.join("config.toml"),
        "model = \"local/vendor/brand-new\"\n\n[endpoints.local]\nprotocol = \"openai_compatible\"\nbase_url = \"http://127.0.0.1:9/v1\"\n",
    )
    .unwrap();
    let output = binary()
        .current_dir(worktree())
        .args(["exec", "Hello."])
        .env("OPENCLANK_DATA_DIR", &data)
        .env("OPENCLANK_CONFIG_DIR", &config)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let line = "openclank: `local/vendor/brand-new` isn't in the catalog, so it runs with 32768 tokens of context and 8192 of output, no images or reasoning, and price unknown; a [[models]] entry in config.toml describes it\n";
    assert_eq!(stderr.matches(line).count(), 1, "{stderr}");
}

#[test]
fn a_limited_run_says_once_that_a_remote_model_without_a_price_isnt_counted() {
    // A mapped IPv4 address is no loopback address to OpenClank, so the
    // endpoint counts as remote, while the request goes nowhere but here.
    let endpoint = |base_url: &str| {
        format!(
            "model = \"fixture/small\"\n\n[endpoints.fixture]\nprotocol = \"openai_compatible\"\nbase_url = \"{base_url}\"\n"
        )
    };
    let line = "openclank: fixture/small has no price, so the $1 limit can't count it; add one under [[models]]";
    for (base_url, json, said) in [
        ("https://[::ffff:127.0.0.1]:9/v1", false, 1),
        ("https://[::ffff:127.0.0.1]:9/v1", true, 1),
        ("http://127.0.0.1:9/v1", false, 0),
    ] {
        let data = data_dir("exec-unpriced");
        std::fs::create_dir_all(data.join("config")).unwrap();
        std::fs::write(data.join("config/config.toml"), endpoint(base_url)).unwrap();
        let mut args = vec!["--max-budget-usd", "1"];
        if json {
            args.push("--json");
        }
        args.push("Go.");
        let output = exec_keyed(&data, &args, None);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(stderr.matches(line).count(), said, "{base_url}: {stderr}");
    }
}

#[test]
fn a_goal_stopped_at_the_limit_says_how_to_go_on_in_one_line() {
    let (port, server) = serve(vec![concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Started.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    )]);
    let data = data_dir("exec-goal-limit");
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(data.join("config/config.toml"), fixture_config(port)).unwrap();
    let output = exec_keyed(
        &data,
        &["--max-budget-usd", "0.000001", "/goal ship it"],
        Some(KEY),
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(server.join().unwrap().len(), 1, "no judge past the limit");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr,
        "openclank: stopped at the $0.000001 limit; to go on: openclank exec --continue --max-budget-usd 0.000001 \"<what to do next>\"\n"
    );
}

#[test]
fn a_limited_run_says_once_that_an_agents_model_without_a_price_isnt_counted() {
    let delegate = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"d1\",\"type\":\"function\",\"function\":{\"name\":\"delegate\",\"arguments\":\"{\\\"agent\\\":\\\"explorer\\\",\\\"task\\\":\\\"Look around.\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let text = |said: &str| {
        format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"{said}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
        )
    };
    // The agent's requests fail, here, after its line; the session's model
    // is priced. The server isn't joined: its last answer may go unasked.
    let (port, _server) = serve(vec![delegate.to_owned(), text("Waiting."), text("Done.")]);
    let data = data_dir("exec-unpriced-agent");
    std::fs::create_dir_all(data.join("config")).unwrap();
    let config = format!(
        "{}\n[endpoints.remote]\nprotocol = \"openai_compatible\"\nbase_url = \"https://[::ffff:127.0.0.1]:9/v1\"\n\n[roles]\nagents = \"remote/small\"\n",
        fixture_config(port)
    );
    std::fs::write(data.join("config/config.toml"), config).unwrap();
    let output = exec_keyed(&data, &["--max-budget-usd", "1", "Look around."], Some(KEY));
    let stderr = String::from_utf8(output.stderr).unwrap();
    let line = "openclank: remote/small has no price, so the $1 limit can't count it; add one under [[models]]";
    assert_eq!(stderr.matches(line).count(), 1, "{stderr}");
    assert!(!stderr.contains("fixture/small has no price"), "{stderr}");
}
