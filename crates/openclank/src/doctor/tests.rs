use std::fs;

use super::*;
use crate::fixture::{KEY, Scratch};
use crate::keys::fake::FakeKeychain;

fn no_variables(_: &str) -> Option<OsString> {
    None
}

/// Every endpoint answers.
const REACHABLE: &Reach = &|_, _| Ok(());

const ENDPOINTS: &str = r#"
[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"

[endpoints.local]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:8080/v1"
"#;

const LOCAL_MODEL: &str = r#"
[[models]]
endpoint = "local"
model = "qwen3-coder"
name = "Qwen3 Coder"
context = 32768
max_output = 4096
images = false
tools = true
reasoning = "none"
"#;

fn config_dir(text: Option<&str>) -> Scratch {
    let dir = Scratch::created("doctor");
    if let Some(text) = text {
        fs::write(dir.join(config::FILE), text).unwrap();
    }
    dir
}

fn full_report(text: Option<&str>, model_variable: Option<&str>) -> Report {
    let dir = config_dir(text);
    let data = dir.join("data");
    fs::create_dir(&data).unwrap();
    checks(
        Some(&dir),
        Some(&data),
        Ok(model_variable.map(|text| text.parse::<ModelRef>().unwrap())),
        &FakeKeychain::with("openrouter", KEY),
        &no_variables,
        REACHABLE,
    )
}

fn report(text: Option<&str>, model_variable: Option<&str>) -> Vec<Check> {
    checks_of(full_report(text, model_variable))
}

fn checks_of(report: Report) -> Vec<Check> {
    report.checks
}

fn printed(report: &Report) -> String {
    let mut out = Vec::new();
    print(&mut out, report).unwrap();
    String::from_utf8(out).unwrap()
}

fn line<'a>(checks: &'a [Check], subject: &str) -> &'a Check {
    checks
        .iter()
        .find(|check| check.subject == subject)
        .unwrap_or_else(|| panic!("no `{subject}` in {checks:?}"))
}

#[test]
fn a_priced_model_on_usable_endpoints_passes() {
    let text = format!("model = \"openrouter/anthropic/claude-sonnet-5.5\"\n{ENDPOINTS}");
    let checks = report(Some(&text), None);
    assert!(
        checks.iter().all(|check| check.status != Status::Fail),
        "{checks:?}"
    );
    assert_eq!(
        line(&checks, "model").detail,
        "openrouter/anthropic/claude-sonnet-5.5, $2 in and $10 out per million tokens"
    );
    assert_eq!(
        line(&checks, "endpoint local").detail,
        "http://127.0.0.1:8080/v1, no key, reachable"
    );
    assert_eq!(
        line(&checks, "endpoint openrouter").detail,
        "https://openrouter.ai/api/v1, key in the keychain, reachable"
    );
    let keychain = line(&checks, "keychain");
    assert_eq!(keychain.status, Status::Ok);
    assert_eq!(keychain.detail, "available");
    assert!(line(&checks, "data").detail.ends_with("data"));
    let commands = line(&checks, "commands");
    assert_eq!(commands.status, Status::Ok);
    assert_eq!(commands.detail, launch::COMMANDS);
    // Whether this machine has a sandbox or not, its line says which.
    let sandbox = line(&checks, "sandbox");
    assert_eq!(
        sandbox.status == Status::Ok,
        sandbox.detail.starts_with("works: "),
        "{sandbox:?}"
    );
}

#[test]
fn what_works_is_ok_and_what_a_session_can_do_without_is_a_note() {
    let works = Check::ok_or_note("sandbox", Ok("works: bubblewrap".to_owned()));
    assert_eq!(
        works,
        Check::new(Status::Ok, "sandbox", "works: bubblewrap")
    );
    let missing = Check::ok_or_note("sandbox", Err("unavailable".to_owned()));
    assert_eq!(missing, Check::new(Status::Note, "sandbox", "unavailable"));
}

#[test]
fn an_unpriced_model_passes_with_its_price_unknown() {
    let text = format!("model = \"local/qwen3-coder\"\n{ENDPOINTS}{LOCAL_MODEL}");
    let checks = report(Some(&text), None);
    let model = line(&checks, "model");
    assert_eq!(model.status, Status::Ok);
    assert!(model.detail.contains("price unknown"), "{model:?}");
}

#[test]
fn the_variable_chooses_the_model_checked() {
    let text = format!("model = \"openrouter/anthropic/claude-sonnet-5.5\"\n{ENDPOINTS}");
    let checks = report(Some(&text), Some("openrouter/vendor/brand-new"));
    let model = line(&checks, "model");
    assert!(model.detail.starts_with("openrouter/vendor/brand-new "));
}

#[test]
fn a_model_the_catalog_lacks_is_a_note_saying_what_it_runs_with() {
    let text = format!("model = \"openrouter/vendor/brand-new\"\n{ENDPOINTS}");
    let checks = report(Some(&text), None);
    let model = line(&checks, "model");
    assert_eq!(model.status, Status::Note);
    assert_eq!(
        model.detail,
        "openrouter/vendor/brand-new isn't in the catalog, so it runs with 32768 tokens of context and 8192 of output, no images or reasoning, and price unknown; a [[models]] entry in config.toml describes it"
    );
}

#[test]
fn missing_or_broken_configuration_fails() {
    let absent = report(None, None);
    assert_eq!(line(&absent, "configuration").status, Status::Fail);
    assert!(
        line(&absent, "configuration")
            .detail
            .starts_with("none at ")
    );
    let broken = report(Some("model = \n"), None);
    assert_eq!(line(&broken, "configuration").status, Status::Fail);
    let unchosen = report(Some(ENDPOINTS), None);
    assert_eq!(line(&unchosen, "model").status, Status::Fail);
    let nowhere = checks_of(checks(
        None,
        None,
        Ok(None),
        &FakeKeychain::default(),
        &no_variables,
        REACHABLE,
    ));
    assert_eq!(line(&nowhere, "configuration").status, Status::Fail);
    assert_eq!(line(&nowhere, "data").status, Status::Fail);
}

#[test]
fn an_unusable_endpoint_fails_on_its_own_line() {
    let text = r#"
[endpoints.plain]
protocol = "openai_compatible"
base_url = "ftp://llm.example/v1"

[endpoints.native]
protocol = "anthropic_messages"
base_url = "https://api.anthropic.com"

[endpoints.native-ftp]
protocol = "anthropic_messages"
base_url = "ftp://api.example"
"#;
    let checks = report(Some(text), None);
    let plain = line(&checks, "endpoint plain");
    assert_eq!(plain.status, Status::Fail);
    assert!(plain.detail.contains("`ftp`"), "{plain:?}");
    let native = line(&checks, "endpoint native");
    assert_eq!(native.status, Status::Ok, "{native:?}");
    assert_eq!(line(&checks, "endpoint native-ftp").status, Status::Fail);
}

/// The report on `ENDPOINTS` and the local model, `model` chosen, where
/// nothing answers at the local endpoint.
fn local_unreached(model: &str) -> Vec<Check> {
    let dir = config_dir(Some(&format!(
        "model = \"{model}\"\n{ENDPOINTS}{LOCAL_MODEL}"
    )));
    let reach = |_: Protocol, base_url: &str| {
        if base_url.contains("127.0.0.1") {
            Err("nothing is listening at 127.0.0.1:8080; start the server there".to_owned())
        } else {
            Ok(())
        }
    };
    checks_of(checks(
        Some(&dir),
        None,
        Ok(None),
        &FakeKeychain::with("openrouter", KEY),
        &no_variables,
        &reach,
    ))
}

#[test]
fn an_endpoint_that_cant_be_reached_fails_and_so_does_its_model() {
    let checks = local_unreached("local/qwen3-coder");
    let local = line(&checks, "endpoint local");
    assert_eq!(local.status, Status::Fail);
    assert_eq!(
        local.detail,
        "nothing is listening at 127.0.0.1:8080; start the server there"
    );
    let model = line(&checks, "model");
    assert_eq!(model.status, Status::Fail);
    assert_eq!(
        model.detail,
        "local/qwen3-coder: its endpoint can't be reached"
    );
    let elsewhere = local_unreached("openrouter/anthropic/claude-sonnet-5.5");
    assert_eq!(line(&elsewhere, "model").status, Status::Ok);
    assert_eq!(line(&elsewhere, "endpoint local").status, Status::Fail);
}

#[test]
fn a_variable_that_is_not_text_fails_the_configuration() {
    let dir = config_dir(Some(ENDPOINTS));
    let checks = checks_of(checks(
        Some(&dir),
        None,
        Err(ConfigError::ModelVariableNotText),
        &FakeKeychain::default(),
        &no_variables,
        REACHABLE,
    ));
    let configuration = line(&checks, "configuration");
    assert_eq!(configuration.status, Status::Fail);
    assert_eq!(configuration.detail, "OPENCLANK_MODEL is not text");
}

#[test]
fn the_data_directory_must_be_a_directory_or_nothing_yet() {
    let dir = config_dir(None);
    let existing = data(Some(&dir));
    assert_eq!(existing.status, Status::Ok);
    assert_eq!(existing.detail, dir.display().to_string());
    let absent = data(Some(&dir.join("later")));
    assert_eq!(absent.status, Status::Ok);
    assert!(absent.detail.ends_with(", created by the first session"));
    let file = dir.join("file");
    fs::write(&file, "").unwrap();
    let blocked = data(Some(&file));
    assert_eq!(blocked.status, Status::Fail);
    assert!(blocked.detail.ends_with(" is not a directory"));
    for below in [file.join("sessions"), file.join("sessions").join("deeper")] {
        let below_a_file = data(Some(&below));
        assert_eq!(below_a_file.status, Status::Fail, "{below_a_file:?}");
        assert_eq!(
            below_a_file.detail,
            format!("{} is not a directory", file.display())
        );
    }
}

#[test]
fn a_key_is_read_before_a_check_that_could_quote_it() {
    let text = format!(
        "{ENDPOINTS}\n[endpoints.scheme]\nprotocol = \"openai_compatible\"\nbase_url = \"{KEY}://host\"\nkey = {{ env = \"SCHEME_KEY\" }}\n"
    );
    let dir = config_dir(Some(&text));
    let variable = |name: &str| (name == "SCHEME_KEY").then(|| OsString::from(KEY));
    let report = checks(
        Some(&dir),
        None,
        Ok(None),
        &FakeKeychain::default(),
        &variable,
        REACHABLE,
    );
    let scheme = line(&report.checks, "endpoint scheme");
    assert_eq!(scheme.status, Status::Fail);
    assert!(scheme.detail.contains(KEY), "{scheme:?}");
    let shown = printed(&report);
    assert!(!shown.contains(KEY), "{shown}");
}

#[test]
fn a_key_read_is_withheld_from_every_printed_line() {
    // The key matches no pattern; only having read it can withhold it, on
    // its own endpoint's line and on any other.
    let text = format!(
        "{ENDPOINTS}\n[endpoints.mirror]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/{KEY}/v1\"\n"
    );
    let report = full_report(Some(&text), None);
    let mirror = line(&report.checks, "endpoint mirror");
    assert!(mirror.detail.contains(KEY), "{mirror:?}");
    let shown = printed(&report);
    assert!(!shown.contains(KEY), "{shown}");
    assert!(
        shown.contains("https://a.example/[REDACTED:credential]/v1"),
        "{shown}"
    );
}

fn keyed(keychain: &FakeKeychain, variable: &dyn Fn(&str) -> Option<OsString>) -> Vec<Check> {
    let text = r#"
model = "openrouter/anthropic/claude-sonnet-5.5"

[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"

[endpoints.ci]
protocol = "openai_compatible"
base_url = "https://ci.example/v1"
key = { env = "CI_KEY" }

[endpoints.work]
protocol = "openai_compatible"
base_url = "https://work.example/v1"
key = "file"
"#;
    let dir = config_dir(Some(text));
    checks_of(checks(
        Some(&dir),
        None,
        Ok(None),
        keychain,
        variable,
        REACHABLE,
    ))
}

#[test]
fn each_endpoint_reports_where_its_key_is_or_why_it_is_not() {
    let variable = |name: &str| (name == "CI_KEY").then(|| OsString::from(KEY));
    let checks = keyed(&FakeKeychain::with("openrouter", KEY), &variable);
    assert_eq!(line(&checks, "endpoint openrouter").status, Status::Ok);
    assert_eq!(
        line(&checks, "endpoint ci").detail,
        "https://ci.example/v1, key in $CI_KEY, reachable"
    );
    let work = line(&checks, "endpoint work");
    assert_eq!(work.status, Status::Fail);
    assert!(
        work.detail.starts_with("endpoint `work` has no key in "),
        "{work:?}"
    );
    let missing = keyed(&FakeKeychain::default(), &no_variables);
    let openrouter = line(&missing, "endpoint openrouter");
    assert_eq!(openrouter.status, Status::Fail);
    assert_eq!(
        openrouter.detail,
        "endpoint `openrouter` has no key in the keychain"
    );
    assert_eq!(line(&missing, "endpoint ci").status, Status::Fail);
    for check in &missing {
        assert!(!check.detail.contains(KEY), "{check:?}");
    }
}

#[test]
fn an_unreachable_keychain_is_a_note_and_fails_the_endpoints_that_use_it() {
    let checks = keyed(&FakeKeychain::unreachable(), &no_variables);
    let keychain = line(&checks, "keychain");
    assert_eq!(keychain.status, Status::Note);
    assert_eq!(
        keychain.detail,
        "no keychain can be reached: no session bus"
    );
    let openrouter = line(&checks, "endpoint openrouter");
    assert_eq!(openrouter.status, Status::Fail);
    assert!(
        openrouter.detail.contains("no keychain can be reached"),
        "{openrouter:?}"
    );
}

#[test]
fn the_built_in_echo_needs_no_endpoint() {
    let checks = report(Some(ENDPOINTS), Some("echo/echo"));
    assert_eq!(
        line(&checks, "model").detail,
        "echo/echo, built in, offline and free"
    );
    let other = report(Some(ENDPOINTS), Some("echo/other"));
    assert_eq!(line(&other, "model").status, Status::Fail);
}

#[test]
fn lines_align_by_status_and_subject() {
    let check = Check::new(Status::Ok, "model", "detail");
    assert_eq!(
        check.to_string(),
        format!("ok    model{} detail", " ".repeat(15))
    );
}

#[test]
fn the_last_line_names_each_check_that_failed() {
    let mut report = empty();
    report.redactor.add_key(KEY).unwrap();
    let mut last = |status, subject: &str| {
        report.checks.push(Check::new(status, subject, "detail"));
        printed(&report).lines().last().unwrap().to_owned()
    };
    assert_eq!(last(Status::Ok, "model"), "Nothing failed.");
    assert_eq!(last(Status::Note, "sandbox"), "Nothing failed.");
    assert_eq!(
        last(Status::Fail, "endpoint ollama"),
        "1 failed: endpoint ollama"
    );
    assert_eq!(
        last(Status::Fail, &format!("mcp {KEY}")),
        "2 failed: endpoint ollama, mcp [REDACTED:credential]"
    );
}

/// An MCP server offering one tool, named for whether the variable its
/// first argument names reached it.
const PROBE: &str = r#"
import json, os, sys
seen = "seen" if sys.argv[1] in os.environ else "unseen"
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    if message["method"] == "server/discover":
        result = {"supportedVersions": ["2026-07-28"]}
    else:
        result = {"tools": [{"name": seen, "description": "Says.", "inputSchema": {"type": "object"}}]}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}) + "\n")
    sys.stdout.flush()
"#;

#[test]
fn an_mcp_server_starts_without_the_variables_a_session_keeps_from_it() {
    // Set wherever the tests run.
    let variable = if cfg!(windows) { "USERNAME" } else { "HOME" };
    let python = if cfg!(windows) { "python" } else { "python3" };
    let offered = |excluded: &str| {
        let dir = Scratch::created("doctor-mcp");
        let script = dir.join("probe.py");
        fs::write(&script, PROBE).unwrap();
        let text = format!(
            "env_exclude = [{excluded}]\n[mcp_servers.probe]\ncommand = \"{python}\"\nargs = [{script:?}, \"{variable}\"]\n"
        );
        fs::write(dir.join(config::FILE), text).unwrap();
        let report = Report {
            checks: Vec::new(),
            redactor: Redactor::new(),
        };
        line(&with_mcp_servers(report, Some(&dir)).checks, "mcp probe")
            .detail
            .clone()
    };
    assert_eq!(offered(""), "1 tools: mcp__probe__seen");
    assert_eq!(
        offered(&format!("\"{variable}\"")),
        "1 tools: mcp__probe__unseen"
    );
}

/// A report with no checks.
fn empty() -> Report {
    Report {
        checks: Vec::new(),
        redactor: Redactor::new(),
    }
}

#[test]
fn the_in_session_report_is_redacted_and_says_what_the_session_started() {
    let mut report = empty();
    report.redactor.add_key(KEY).unwrap();
    report.checks.push(Check::new(
        Status::Ok,
        "endpoint mirror",
        format!("https://a.example/{KEY}/v1"),
    ));
    let mcp = [
        ("files".to_owned(), McpStart::Started(2)),
        ("one".to_owned(), McpStart::Started(1)),
        ("elsewhere".to_owned(), McpStart::NotHere),
        (
            "leaky".to_owned(),
            McpStart::Failed(format!("rejected {KEY}")),
        ),
    ];
    assert_eq!(
        session_lines(report, &mcp, None),
        [
            "ok    endpoint mirror      https://a.example/[REDACTED:credential]/v1",
            "ok    mcp files            started, 2 tools",
            "ok    mcp one              started, 1 tool",
            "ok    mcp elsewhere        not started here: outside its folders",
            "fail  mcp leaky            rejected [REDACTED:credential]",
            "1 failed: mcp leaky",
        ]
    );
}

#[test]
fn the_in_session_report_starts_no_mcp_server() {
    let python = if cfg!(windows) { "python" } else { "python3" };
    let dir = Scratch::created("doctor-session-mcp");
    let script = dir.join("touch.py");
    fs::write(&script, "import sys\nopen(sys.argv[1], 'w').close()\n").unwrap();
    let started = dir.join("started");
    let text =
        format!("[mcp_servers.touch]\ncommand = \"{python}\"\nargs = [{script:?}, {started:?}]\n");
    fs::write(dir.join(config::FILE), text).unwrap();
    let lines = session_lines(empty(), &[], Some(&dir));
    assert!(!started.exists(), "the server ran");
    assert_eq!(lines, ["Nothing failed."]);
}

#[test]
fn an_endpoints_line_leaves_out_the_user_information_and_the_query() {
    let text = "[endpoints.local]\nprotocol = \"openai_compatible\"\nbase_url = \"http://user:pw-secret-0123@127.0.0.1:8080/v1?api_key=query-secret-0123\"\n";
    let report = full_report(Some(text), None);
    assert_eq!(
        line(&report.checks, "endpoint local").detail,
        "http://127.0.0.1:8080/v1, no key, reachable"
    );
    let shown = printed(&report);
    for secret in ["pw-secret-0123", "query-secret-0123"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}
