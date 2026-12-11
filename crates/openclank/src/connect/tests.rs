use std::ffi::OsString;
use std::fs;

use openclank_core::provider::{EndpointId, ModelId, Protocol};

use super::*;
use crate::config;
use crate::fixture::{KEY, Scratch};
use crate::keys::Keychain;
use crate::keys::fake::FakeKeychain;

const CONFIG: &str = r#"
[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"

[endpoints.local]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:8080/v1"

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

fn scratch() -> Scratch {
    let dir = Scratch::created("connect");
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
    let mut config = config::load(&dir, None).unwrap().unwrap();
    let catalog = Catalog::seed()
        .unwrap()
        .with_entries(std::mem::take(&mut config.models));
    let keys = KeyStore::new(keychain, &dir, &no_variables);
    connect(&model(endpoint, name), config, catalog, &keys, redactor)
}

fn failure(endpoint: &str, name: &str) -> ConnectError {
    match attempt(&FakeKeychain::with("openrouter", KEY), endpoint, name) {
        Ok(_) => panic!("{endpoint}/{name} connected"),
        Err(error) => error,
    }
}

#[test]
fn every_configured_key_is_redacted_and_nothing_else() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let other = "leaky-key-0123456789";
    keychain.write("leaky", other).unwrap();
    let mut redactor = Redactor::new();
    let connection = attempt_with(
        &keychain,
        "openrouter",
        "anthropic/claude-sonnet-5.5",
        &mut redactor,
    )
    .unwrap();
    let shaped = concat!("sk-", "abcdefghijklmnopqrstuvwxyz0123");
    let text = format!("{KEY} {other} {shaped}");
    let expected = format!("[REDACTED:credential] [REDACTED:credential] {shaped}");
    assert_eq!(connection.redactor.redact(&text), expected);
    assert_eq!(redactor.redact(&text), expected);
}

#[test]
fn a_catalog_model_connects_with_its_key_withheld() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    assert_eq!(connection.binding.endpoint, "openrouter");
    assert_eq!(connection.binding.model, "anthropic/claude-sonnet-5.5");
    let prices = connection.prices.unwrap();
    assert_eq!(prices.input, "2".parse().unwrap());
    assert_eq!(prices.output, "10".parse().unwrap());
    assert_eq!(
        connection.redactor.redact(&format!("key {KEY}")),
        "key [REDACTED:credential]"
    );
    assert_eq!(connection.provider.endpoint().as_str(), "openrouter");
}

#[test]
fn an_unpriced_model_connects_without_a_price_and_a_keyless_endpoint_needs_no_key() {
    let connection = attempt(&FakeKeychain::default(), "local", "unpriced").unwrap();
    assert_eq!(connection.prices, None);
    assert_eq!(connection.redactor.redact(KEY), KEY);
}

#[test]
fn a_model_the_catalog_lacks_runs_on_what_is_assumed() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "vendor/brand-new").unwrap();
    assert!(connection.assumed);
    assert_eq!(connection.prices, None);
    let capabilities = connection
        .provider
        .capabilities(&"vendor/brand-new".parse().unwrap());
    assert_eq!(capabilities.max_context, 32_768);
    assert_eq!(capabilities.max_output, 8_192);
    assert!(capabilities.tools && !capabilities.images);
    assert_eq!(capabilities.reasoning, Reasoning::None);
    let described = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    assert!(!described.assumed);
}

#[test]
fn what_cannot_be_used_is_refused() {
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
    let connection = echo(&model("echo", "echo"), &Redactor::new()).unwrap();
    assert_eq!(connection.binding.endpoint, "echo");
    assert_eq!(connection.prices, Some(Echo::prices()));
    assert!(matches!(
        echo(&model("echo", "other"), &Redactor::new()),
        Err(ConnectError::Echo)
    ));
    assert!(is_echo(&model("echo", "other")));
    assert!(!is_echo(&model("openrouter", "echo")));
}

#[test]
fn the_echo_takes_the_rest_of_your_configuration() {
    let dir = scratch();
    fs::write(
        dir.join(config::FILE),
        "mode = \"read-only\"\nview = \"verbose\"\ntui = \"fullscreen\"\nenv_exclude = [\"DEPLOY_TOKEN\"]\n[sandbox]\nnetwork = true\n",
    )
    .unwrap();
    let config = config::load(&dir, None).unwrap().unwrap();
    let connection = echo(&model("echo", "echo"), &Redactor::new())
        .unwrap()
        .configured(config);
    assert_eq!(connection.mode, Some(PermissionMode::ReadOnly));
    assert_eq!(connection.view, View::Verbose);
    assert_eq!(connection.tui, Screen::Fullscreen);
    assert!(connection.network);
    assert_eq!(connection.excluded_variables, ["DEPLOY_TOKEN"]);
}

#[test]
fn the_callers_redactor_holds_the_key_after_a_failure_that_quotes_it() {
    let keychain = FakeKeychain::with("leaky", KEY);
    for model in ["m", "fixture-key-0123456789"] {
        let mut redactor = Redactor::new();
        let Err(error) = attempt_with(&keychain, "leaky", model, &mut redactor) else {
            panic!("connected");
        };
        let shown = redactor.redact(&error.to_string()).into_owned();
        assert!(!shown.contains(KEY), "{shown}");
    }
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
    let unpriced = models.opened(&model("local", "unpriced")).unwrap();
    assert_eq!(unpriced.prices, None);
    assert_eq!(
        models.opened(&model("echo", "echo")).unwrap().prices,
        Some(Echo::prices())
    );
    // Its key would be read by a new session only.
    assert!(matches!(
        models.opened(&model("leaky", "m")),
        Err(ConnectError::KeyAtStart(name)) if name == "leaky"
    ));
    let native = models.opened(&model("native", "m")).unwrap();
    assert_eq!(native.provider.protocol(), Protocol::AnthropicMessages);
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
    assert_eq!(
        elsewhere,
        ["broken/m", "local/unpriced", "native/m"],
        "the echo is named only to switch to it"
    );
}

#[test]
fn models_lists_each_model_a_switch_can_name_with_its_price_and_context() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    let listing = connection.models.listing();
    let names = connection.models.names();
    assert_eq!(listing.len(), names.len());
    for (line, name) in listing.iter().zip(&names) {
        assert!(line.starts_with(&format!("{name}  ")), "{line}");
    }
    assert!(
        listing[0].contains(" in, $") && listing[0].contains("k context"),
        "{}",
        listing[0]
    );
    assert!(
        listing
            .iter()
            .any(|line| line.starts_with("local/unpriced  ") && line.contains("price unknown")),
        "{listing:?}"
    );
    assert_eq!(
        echo(&model("echo", "echo"), &Redactor::new())
            .unwrap()
            .models
            .listing(),
        Vec::<String>::new()
    );
}

#[test]
fn a_model_takes_an_effort_level_when_its_catalog_entry_reasons() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    let reasons = connection.models.reasoning();
    assert!(reasons(&model("openrouter", "anthropic/claude-sonnet-5.5")));
    assert!(!reasons(&model("local", "unpriced")));
    assert!(!reasons(&model("openrouter", "nobody/listed")));
    assert!(!echo(&model("echo", "echo"), &Redactor::new())
        .unwrap()
        .models
        .reasoning()(&model("echo", "echo")));
}

#[test]
fn a_models_short_name_is_the_catalogs_without_a_leading_claude() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    let names = connection.models.short_names();
    let name = |endpoint, id| names(&model(endpoint, id));
    assert_eq!(
        name("openrouter", "anthropic/claude-sonnet-5.5").as_deref(),
        Some("Sonnet 5.5")
    );
    assert_eq!(name("local", "unpriced").as_deref(), Some("Unpriced"));
    assert_eq!(name("openrouter", "nobody/listed"), None);
}

#[test]
fn a_session_on_the_echo_can_switch_only_to_the_echo() {
    let connection = echo(&model("echo", "echo"), &Redactor::new()).unwrap();
    assert!(connection.models.opened(&model("echo", "echo")).is_ok());
    assert!(matches!(
        connection.models.opened(&model("openrouter", "anthropic/claude-haiku-5.5")),
        Err(ConnectError::NotConfigured(name)) if name == "openrouter"
    ));
    assert_eq!(connection.models.names(), Vec::<ModelRef>::new());
}

#[test]
fn a_switch_reaches_another_endpoint_whose_key_was_read_at_start() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    keychain.write("leaky", "another-key-0123456789").unwrap();
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    // Its key was read, so the switch gets as far as the endpoint's address,
    // which in this configuration cannot be used.
    assert!(matches!(
        connection.models.opened(&model("leaky", "m")),
        Err(ConnectError::Endpoint(_))
    ));
    assert!(connection.models.names().contains(&model("leaky", "m")));
}

#[test]
fn the_configured_effort_binds_the_session_model() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let dir = scratch();
    let mut config = config::load(&dir, None).unwrap().unwrap();
    config.effort = Some(openclank_core::record::Effort::High);
    let catalog = Catalog::seed()
        .unwrap()
        .with_entries(std::mem::take(&mut config.models));
    let keys = KeyStore::new(&keychain, &dir, &no_variables);
    let connection = connect(
        &model("openrouter", "anthropic/claude-sonnet-5.5"),
        config,
        catalog,
        &keys,
        &mut Redactor::new(),
    )
    .unwrap();
    assert_eq!(
        connection.binding.effort,
        Some(openclank_core::record::Effort::High)
    );
}

#[test]
fn an_endpoint_at_this_computers_loopback_address_is_local() {
    for local in [
        "http://localhost:11434/v1",
        "http://LOCALHOST:1234/v1",
        "http://127.0.0.1:1234/v1",
        "http://127.8.0.1:8080",
        "http://[::1]:8080/v1",
    ] {
        assert!(loopback(local), "{local}");
    }
    for remote in [
        "https://openrouter.ai/api/v1",
        "http://192.168.1.5:11434/v1",
        "http://localhost.example.com/v1",
        "not a url",
    ] {
        assert!(!loopback(remote), "{remote}");
    }
}

#[test]
fn an_endpoint_the_configuration_gains_during_a_session_is_named_as_added() {
    let keychain = FakeKeychain::with("openrouter", KEY);
    let connection = attempt(&keychain, "openrouter", "anthropic/claude-sonnet-5.5").unwrap();
    let dir = scratch();
    let added = connection.models.added(Some(dir.to_path_buf()));
    assert_eq!(added(), Vec::<EndpointId>::new());

    let gained = format!(
        "{CONFIG}\n[endpoints.gained]\nprotocol = \"openai_compatible\"\nbase_url = \"https://example.com/v1\"\n"
    );
    fs::write(dir.join(config::FILE), gained).unwrap();
    assert_eq!(added(), ["gained".parse::<EndpointId>().unwrap()]);

    // An echo session started without a configuration knows of none.
    let echo = echo(&model("echo", "echo"), &Redactor::new()).unwrap();
    assert_eq!(echo.models.added(Some(dir.to_path_buf()))().len(), 6);
    // One started with a configuration knows of what it named.
    let configured = echo_configured(&dir);
    assert_eq!(
        configured.models.added(Some(dir.to_path_buf()))(),
        Vec::<EndpointId>::new()
    );
    assert_eq!(connection.models.added(None)(), Vec::<EndpointId>::new());
}

fn echo_configured(dir: &Scratch) -> Connection {
    let config = config::load(dir, None).unwrap().unwrap();
    echo(&model("echo", "echo"), &Redactor::new())
        .unwrap()
        .configured(config)
}
