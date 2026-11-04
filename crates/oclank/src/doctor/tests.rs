use std::env;
use std::fs;
use std::path::PathBuf;

use oclank_core::record::SessionId;

use super::*;
use crate::keys::fake::FakeKeychain;

/// A key the redactor knows as a value; it matches no credential pattern.
const KEY: &str = "fixture-key-0123456789";

fn no_variables(_: &str) -> Option<OsString> {
    None
}

const ENDPOINTS: &str = r#"
[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"

[endpoints.local]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:8080/v1"
allow_local = true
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

fn config_dir(text: Option<&str>) -> PathBuf {
    let dir = env::temp_dir().join(format!("oclank-doctor-{}", SessionId::generate()));
    fs::create_dir_all(&dir).unwrap();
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
    )
}

fn report(text: Option<&str>, model_variable: Option<&str>) -> Vec<Check> {
    checks_of(full_report(text, model_variable))
}

fn checks_of(report: Report) -> Vec<Check> {
    let Report::Checks { checks, .. } = report else {
        panic!("the report is unscreenable");
    };
    checks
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
        "http://127.0.0.1:8080/v1, no key"
    );
    assert_eq!(
        line(&checks, "endpoint openrouter").detail,
        "https://openrouter.ai/api/v1, key in the keychain"
    );
    assert_eq!(line(&checks, "keychain").detail, "available");
    assert!(line(&checks, "data").detail.ends_with("data"));
    assert_eq!(line(&checks, "sandbox").status, Status::Note);
}

#[test]
fn an_unpriced_model_passes_only_when_unmetered() {
    let text = format!("model = \"local/qwen3-coder\"\n{ENDPOINTS}{LOCAL_MODEL}");
    let refused = report(Some(&text), None);
    let model = line(&refused, "model");
    assert_eq!(model.status, Status::Fail);
    assert!(model.detail.contains("unmetered = true"), "{model:?}");
    let unmetered = format!("{text}unmetered = true\n");
    let checks = report(Some(&unmetered), None);
    assert_eq!(line(&checks, "model").status, Status::Ok);
    assert!(line(&checks, "model").detail.contains("unmetered"));
}

#[test]
fn the_variable_chooses_the_model_checked() {
    let text = format!("model = \"openrouter/anthropic/claude-sonnet-5.5\"\n{ENDPOINTS}");
    let checks = report(Some(&text), Some("openrouter/no/such-model"));
    let model = line(&checks, "model");
    assert_eq!(model.status, Status::Fail);
    assert!(model.detail.contains("not in the catalog"), "{model:?}");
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
    ));
    assert_eq!(line(&nowhere, "configuration").status, Status::Fail);
    assert_eq!(line(&nowhere, "data").status, Status::Fail);
}

#[test]
fn an_unusable_endpoint_fails_on_its_own_line() {
    let text = r#"
[endpoints.plain]
protocol = "openai_compatible"
base_url = "http://llm.example/v1"

[endpoints.native]
protocol = "anthropic_messages"
base_url = "https://api.anthropic.com"
"#;
    let checks = report(Some(text), None);
    let plain = line(&checks, "endpoint plain");
    assert_eq!(plain.status, Status::Fail);
    assert!(plain.detail.contains("`http`"), "{plain:?}");
    let native = line(&checks, "endpoint native");
    assert_eq!(native.status, Status::Fail);
    assert!(native.detail.contains("anthropic_messages"), "{native:?}");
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
    ));
    let configuration = line(&checks, "configuration");
    assert_eq!(configuration.status, Status::Fail);
    assert_eq!(configuration.detail, "OCLANK_MODEL is not text");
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
fn an_unscreenable_report_prints_only_the_withheld_message() {
    assert_eq!(
        printed(&Report::Unscreenable),
        format!("{WITHHELD_MESSAGE}\n")
    );
}

#[test]
fn printed_lines_are_screened() {
    let key = concat!("sk-", "0123456789abcdefghijklmnop");
    let text = format!(
        "{ENDPOINTS}\n[endpoints.leaky]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1?key={key}\"\n"
    );
    let malformed_variable = checks(
        Some(&config_dir(Some(&text))),
        None,
        Err(ConfigError::ModelVariable(
            key.parse::<ModelRef>().unwrap_err(),
        )),
        &FakeKeychain::default(),
        &no_variables,
    );
    for report in [full_report(Some(&text), None), malformed_variable] {
        let all: Vec<_> = report
            .checks()
            .iter()
            .map(|check| check.detail.as_str())
            .collect();
        assert!(all.iter().any(|detail| detail.contains(key)), "{all:?}");
        let shown = printed(&report);
        assert!(!shown.contains(key), "{shown}");
        assert!(shown.contains("[REDACTED:api-key]"), "{shown}");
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
    );
    let scheme = line(report.checks(), "endpoint scheme");
    assert_eq!(scheme.status, Status::Fail);
    assert!(scheme.detail.contains(KEY), "{scheme:?}");
    let shown = printed(&report);
    assert!(!shown.contains(KEY), "{shown}");
}

#[test]
fn a_value_refused_as_a_key_is_withheld_too() {
    let text = format!(
        "{ENDPOINTS}\n[endpoints.refused]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1\"\nkey = {{ env = \"REFUSED_KEY\" }}\n\n[endpoints.mirror]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/{KEY}/v1\"\n"
    );
    let dir = config_dir(Some(&text));
    let variable = |name: &str| (name == "REFUSED_KEY").then(|| OsString::from(format!("\t{KEY}")));
    let report = checks(
        Some(&dir),
        None,
        Ok(None),
        &FakeKeychain::default(),
        &variable,
    );
    assert_eq!(
        line(report.checks(), "endpoint refused").status,
        Status::Fail
    );
    let mirror = line(report.checks(), "endpoint mirror");
    assert!(mirror.detail.contains(KEY), "{mirror:?}");
    let shown = printed(&report);
    assert!(!shown.contains(KEY), "{shown}");
}

#[test]
fn a_line_redaction_cannot_clear_is_withheld_whole() {
    // A refused value shaped like the marker that would replace it.
    let marker = "[REDACTED:credential]";
    let text = format!(
        "model = \"gw/{marker}\"\n\n[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://gw.example/v1\"\nkey = {{ env = \"GW_KEY\" }}\n"
    );
    let dir = config_dir(Some(&text));
    let variable = |name: &str| (name == "GW_KEY").then(|| OsString::from(marker));
    let report = checks(
        Some(&dir),
        None,
        Ok(None),
        &FakeKeychain::default(),
        &variable,
    );
    let model = line(report.checks(), "model");
    assert!(model.detail.contains(marker), "{model:?}");
    let shown = printed(&report);
    assert!(
        shown.lines().any(|line| line == WITHHELD_MESSAGE),
        "{shown}"
    );
    assert!(!shown.contains(marker), "{shown}");
}

#[test]
fn a_refused_spelling_ending_in_a_line_feed_is_not_recreated_by_one() {
    let text = format!(
        "{ENDPOINTS}\n[endpoints.short]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1\"\nkey = {{ env = \"SHORT_KEY\" }}\n"
    );
    let dir = config_dir(Some(&text));
    let variable = |name: &str| (name == "SHORT_KEY").then(|| OsString::from("8 bytes\n"));
    let report = checks(
        Some(&dir),
        None,
        Ok(None),
        &FakeKeychain::default(),
        &variable,
    );
    let short = line(report.checks(), "endpoint short");
    assert!(short.detail.ends_with("shorter than 8 bytes"), "{short:?}");
    let shown = printed(&report);
    assert!(!shown.contains("8 bytes\n"), "{shown}");
}

#[test]
fn a_key_read_is_withheld_from_every_printed_line() {
    // The key matches no pattern; only having read it can withhold it, on
    // its own endpoint's line and on any other.
    let text = format!(
        "{ENDPOINTS}\n[endpoints.mirror]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/{KEY}/v1\"\n"
    );
    let report = full_report(Some(&text), None);
    let mirror = line(report.checks(), "endpoint mirror");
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
    checks_of(checks(Some(&dir), None, Ok(None), keychain, variable))
}

#[test]
fn each_endpoint_reports_where_its_key_is_or_why_it_is_not() {
    let variable = |name: &str| (name == "CI_KEY").then(|| OsString::from(KEY));
    let checks = keyed(&FakeKeychain::with("openrouter", KEY), &variable);
    assert_eq!(line(&checks, "endpoint openrouter").status, Status::Ok);
    assert_eq!(
        line(&checks, "endpoint ci").detail,
        "https://ci.example/v1, key in $CI_KEY"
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
