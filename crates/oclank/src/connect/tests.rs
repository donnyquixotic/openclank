use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use oclank_core::provider::{EndpointId, ModelId};
use oclank_core::record::SessionId;

use super::*;
use crate::config;
use crate::keys::fake::FakeKeychain;

/// A key the redactor knows as a value; it matches no credential pattern.
const KEY: &str = "fixture-key-0123456789";

const CONFIG: &str = r#"
[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"

[endpoints.local]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:8080/v1"
allow_local = true

[endpoints.native]
protocol = "anthropic_messages"
base_url = "https://api.anthropic.com"

[endpoints.leaky]
protocol = "openai_compatible"
base_url = "fixture-key-0123456789://host"
key = "keychain"

[endpoints.broken]
protocol = "openai_compatible"
base_url = "ftp://files.example"

[[models]]
endpoint = "local"
model = "free"
name = "Free"
context = 32768
max_output = 4096
images = false
tools = true
reasoning = "none"
unmetered = true

[[models]]
endpoint = "local"
model = "unpriced"
name = "Unpriced"
context = 32768
max_output = 4096
images = false
tools = true
reasoning = "none"

[[models]]
endpoint = "broken"
model = "m"
name = "M"
context = 10
max_output = 5
prices = { input = "1", output = "1" }
images = false
tools = true
reasoning = "none"

[[models]]
endpoint = "leaky"
model = "m"
name = "M"
context = 10
max_output = 5
prices = { input = "1", output = "1" }
images = false
tools = true
reasoning = "none"

[[models]]
endpoint = "native"
model = "m"
name = "M"
context = 10
max_output = 5
prices = { input = "1", output = "1" }
images = false
tools = true
reasoning = "none"
"#;

fn scratch() -> PathBuf {
    let dir = env::temp_dir().join(format!("oclank-connect-{}", SessionId::generate()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(config::FILE), CONFIG).unwrap();
    dir
}

fn no_variables(_: &str) -> Option<OsString> {
    None
}

fn model(endpoint: &str, model: &str) -> ModelRef {
    ModelRef {
        endpoint: endpoint.parse::<EndpointId>().unwrap(),
        model: model.parse::<ModelId>().unwrap(),
    }
}

fn attempt(
    keychain: &FakeKeychain,
    endpoint: &str,
    name: &str,
) -> Result<Connection, ConnectError> {
    attempt_with(keychain, endpoint, name, &mut Redactor::new())
}

fn attempt_with(
    keychain: &FakeKeychain,
    endpoint: &str,
    name: &str,
    redactor: &mut Redactor,
) -> Result<Connection, ConnectError> {
    let dir = scratch();
    let config = config::load(&dir, None).unwrap().unwrap();
    let keys = KeyStore::new(keychain, &dir, &no_variables);
    connect(&model(endpoint, name), config, &keys, redactor)
}

fn failure(endpoint: &str, name: &str) -> ConnectError {
    match attempt(&FakeKeychain::with("openrouter", KEY), endpoint, name) {
        Ok(_) => panic!("{endpoint}/{name} connected"),
        Err(error) => error,
    }
}

#[test]
fn a_catalog_model_connects_with_its_key_withheld() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    assert_eq!(connection.binding.endpoint, "openrouter");
    assert_eq!(connection.binding.model, "anthropic/claude-sonnet-5.5");
    assert_eq!(connection.prices.input, "2".parse().unwrap());
    assert_eq!(connection.prices.output, "10".parse().unwrap());
    assert_eq!(
        connection.redactor.redact(&format!("key {KEY}")),
        "key [REDACTED:credential]"
    );
    assert_eq!(connection.provider.endpoint().as_str(), "openrouter");
}

#[test]
fn an_unmetered_model_costs_nothing_and_a_keyless_endpoint_needs_no_key() {
    let connection = attempt(&FakeKeychain::default(), "local", "free").unwrap();
    assert_eq!(connection.prices.input, Money::ZERO);
    assert_eq!(connection.prices.output, Money::ZERO);
    assert_eq!(connection.redactor.redact(KEY), KEY);
}

#[test]
fn what_cannot_be_used_is_refused() {
    assert!(matches!(
        failure("local", "unpriced"),
        ConnectError::Unpriced(name) if name == "local/unpriced"
    ));
    assert!(matches!(
        failure("openrouter", "no/such-model"),
        ConnectError::NotInCatalog(name) if name == "openrouter/no/such-model"
    ));
    assert!(matches!(
        failure("native", "m"),
        ConnectError::Protocol(name) if name == "native"
    ));
    assert!(matches!(failure("broken", "m"), ConnectError::Endpoint(_)));
    assert!(matches!(
        failure("elsewhere", "m"),
        ConnectError::NotConfigured(name) if name == "elsewhere"
    ));
}

#[test]
fn a_missing_key_fails_the_connection() {
    let Err(error) = attempt(
        &FakeKeychain::default(),
        "openrouter",
        "anthropic/claude-sonnet-5.5",
    ) else {
        panic!("connected without a key");
    };
    assert!(
        matches!(error, ConnectError::Key(KeyError::Missing { .. })),
        "{error:?}"
    );
}

#[test]
fn the_echo_is_built_in() {
    let connection = echo(&model("echo", "echo")).unwrap();
    assert_eq!(connection.binding.endpoint, "echo");
    assert_eq!(connection.prices, Echo::prices());
    assert!(matches!(
        echo(&model("echo", "other")),
        Err(ConnectError::Echo)
    ));
    assert!(is_echo(&model("echo", "other")));
    assert!(!is_echo(&model("openrouter", "echo")));
}

#[test]
fn an_error_after_the_key_is_read_withholds_it() {
    let keychain = FakeKeychain::with("leaky", KEY);
    let errors = [
        attempt(&keychain, "leaky", "m"),
        attempt(&keychain, "leaky", "fixture-key-0123456789"),
    ];
    for result in errors {
        let Err(error) = result else {
            panic!("connected");
        };
        for shown in [error.to_string(), format!("{error:?}")] {
            assert!(!shown.contains(KEY), "{shown}");
            assert!(shown.contains("[REDACTED:credential]"), "{shown}");
        }
    }
}

#[test]
fn the_callers_redactor_holds_the_key_or_the_refused_value_after_a_failure() {
    let mut redactor = Redactor::new();
    let keychain = FakeKeychain::with("leaky", KEY);
    assert!(attempt_with(&keychain, "leaky", "m", &mut redactor).is_err());
    assert_eq!(redactor.redact(KEY), "[REDACTED:credential]");
    let refused = format!("\t{KEY}");
    let mut redactor = Redactor::new();
    let keychain = FakeKeychain::with("leaky", &refused);
    let Err(error) = attempt_with(&keychain, "leaky", "m", &mut redactor) else {
        panic!("connected with a refused key");
    };
    assert!(
        matches!(error, ConnectError::Key(KeyError::Unusable { .. })),
        "{error:?}"
    );
    assert_eq!(redactor.redact(KEY), "[REDACTED:credential]");
}

#[test]
fn a_session_switches_on_its_endpoint_with_its_key_and_to_endpoints_without_one() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    let models = &connection.models;
    let haiku = models
        .opened(&model("openrouter", "anthropic/claude-haiku-5.5"))
        .unwrap();
    assert_eq!(haiku.provider.endpoint().as_str(), "openrouter");
    assert_ne!(haiku.prices, connection.prices);
    let free = models.opened(&model("local", "free")).unwrap();
    assert_eq!(free.prices.output, Money::ZERO);
    assert_eq!(
        models.opened(&model("echo", "echo")).unwrap().prices,
        Echo::prices()
    );
    // Its key would be read by a new session only.
    assert!(matches!(
        models.opened(&model("leaky", "m")),
        Err(ConnectError::KeyAtStart(name)) if name == "leaky"
    ));
    assert!(matches!(
        models.opened(&model("local", "unpriced")),
        Err(ConnectError::Unpriced(name)) if name == "local/unpriced"
    ));
    assert!(matches!(
        models.opened(&model("native", "m")),
        Err(ConnectError::Protocol(name)) if name == "native"
    ));
    assert!(matches!(
        models.opened(&model("elsewhere", "m")),
        Err(ConnectError::NotConfigured(name)) if name == "elsewhere"
    ));
}

#[test]
fn the_models_a_switch_can_name_start_on_the_sessions_endpoint() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    let names: Vec<String> = connection
        .models
        .names()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(names[0], "openrouter/anthropic/claude-sonnet-5.5");
    assert!(names.contains(&"openrouter/anthropic/claude-haiku-5.5".to_owned()));
    // An endpoint's address is checked when a switch opens it, so one that
    // cannot be reached is listed and then refused.
    let elsewhere: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| !name.starts_with("openrouter/"))
        .collect();
    assert_eq!(elsewhere, ["broken/m", "local/free", "echo/echo"]);
}

#[test]
fn a_session_on_the_echo_can_switch_only_to_the_echo() {
    let connection = echo(&model("echo", "echo")).unwrap();
    assert!(connection.models.opened(&model("echo", "echo")).is_ok());
    assert!(matches!(
        connection.models.opened(&model("openrouter", "anthropic/claude-haiku-5.5")),
        Err(ConnectError::NotConfigured(name)) if name == "openrouter"
    ));
    assert_eq!(connection.models.names(), Vec::<ModelRef>::new());
}
