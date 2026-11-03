use std::env;
use std::fs;
use std::path::PathBuf;

use oclank_core::record::SessionId;

use super::*;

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

fn report(text: Option<&str>, model_variable: Option<&str>) -> Vec<Check> {
    let dir = config_dir(text);
    let data = dir.join("data");
    fs::create_dir(&data).unwrap();
    checks(
        Some(&dir),
        Some(&data),
        Ok(model_variable.map(str::to_owned)),
    )
}

fn printed(checks: &[Check]) -> String {
    let mut out = Vec::new();
    print(&mut out, checks).unwrap();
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
        "http://127.0.0.1:8080/v1"
    );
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
    let nowhere = checks(None, None, Ok(None));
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
    let checks = checks(Some(&dir), None, Err(ConfigError::ModelVariableNotText));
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
fn printed_lines_are_screened() {
    let key = concat!("sk-", "0123456789abcdefghijklmnop");
    let text = format!(
        "{ENDPOINTS}\n[endpoints.leaky]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1?key={key}\"\n"
    );
    for checks in [report(Some(&text), None), report(Some(&text), Some(key))] {
        let all: Vec<_> = checks.iter().map(|check| check.detail.as_str()).collect();
        assert!(all.iter().any(|detail| detail.contains(key)), "{all:?}");
        let shown = printed(&checks);
        assert!(!shown.contains(key), "{shown}");
        assert!(shown.contains("[REDACTED:api-key]"), "{shown}");
    }
}

#[test]
fn lines_align_by_status_and_subject() {
    let check = Check::new(Status::Ok, "model", "detail");
    assert_eq!(
        check.to_string(),
        format!("ok    model{} detail", " ".repeat(15))
    );
}
