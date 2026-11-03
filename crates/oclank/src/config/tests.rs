use std::env;
use std::fs;

use oclank_core::record::SessionId;
use oclank_providers::openai::{ReasoningField, ReasoningParam};

use super::*;

const FULL: &str = r#"
model = "openrouter/anthropic/claude-sonnet-5.5"

[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"
dialect = { reasoning_param = "reasoning_object", usage_include = true, reasoning_delta_field = "reasoning" }

[endpoints.work]
protocol = "openai_compatible"
base_url = "https://llm.work.example/v1"
key = "file"

[endpoints.ci]
protocol = "openai_compatible"
base_url = "https://ci.example/v1"
key = { env = "CI_LLM_KEY" }

[endpoints.local]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:8080/v1"
allow_local = true

[[models]]
endpoint = "local"
model = "qwen3-coder"
name = "Qwen3 Coder"
context = 32768
max_output = 4096
images = false
tools = true
reasoning = "none"
unmetered = true
"#;

/// A fresh directory under the system's temporary directory, holding `text`
/// as the configuration.
fn config_dir(text: Option<&str>) -> PathBuf {
    let dir = env::temp_dir().join(format!("oclank-config-{}", SessionId::generate()));
    fs::create_dir_all(&dir).unwrap();
    if let Some(text) = text {
        fs::write(dir.join(FILE), text).unwrap();
    }
    dir
}

fn load_text(text: &str, chosen: Option<&str>) -> Result<Option<Config>, ConfigError> {
    let chosen = chosen.map(|text| parse_model_ref(text).unwrap());
    load(&config_dir(Some(text)), chosen)
}

fn problem(text: &str) -> Problem {
    match load_text(text, None) {
        Err(ConfigError::Invalid { problem, .. }) => problem,
        other => panic!("expected a problem, got {other:?}"),
    }
}

fn model(endpoint: &str, model: &str) -> ModelRef {
    ModelRef {
        endpoint: EndpointId(endpoint.to_owned()),
        model: ModelId(model.to_owned()),
    }
}

#[test]
fn no_file_is_no_configuration() {
    assert!(load(&config_dir(None), None).unwrap().is_none());
    let missing = config_dir(None).join("not-yet");
    assert!(load(&missing, None).unwrap().is_none());
}

#[test]
fn a_full_configuration_reads_as_written() {
    let config = load_text(FULL, None).unwrap().unwrap();
    assert_eq!(
        config.model,
        Some(model("openrouter", "anthropic/claude-sonnet-5.5"))
    );
    let names: Vec<_> = config.endpoints.keys().map(|id| id.0.as_str()).collect();
    assert_eq!(names, ["ci", "local", "openrouter", "work"]);
    let openrouter = &config.endpoints[&EndpointId("openrouter".to_owned())];
    assert_eq!(openrouter.protocol, Protocol::OpenAiCompatible);
    assert_eq!(openrouter.key, Some(KeySource::Keychain));
    assert!(!openrouter.allow_local);
    assert_eq!(
        openrouter.dialect.reasoning_param,
        ReasoningParam::ReasoningObject
    );
    assert_eq!(
        openrouter.dialect.reasoning_delta_field,
        ReasoningField::Reasoning
    );
    let key = |name: &str| &config.endpoints[&EndpointId(name.to_owned())].key;
    assert_eq!(key("work"), &Some(KeySource::File));
    assert_eq!(key("ci"), &Some(KeySource::Env("CI_LLM_KEY".to_owned())));
    assert_eq!(key("local"), &None);
    assert!(config.endpoints[&EndpointId("local".to_owned())].allow_local);
    assert_eq!(config.models.len(), 1);
    assert_eq!(config.models[0].model, model("local", "qwen3-coder"));
    assert!(config.models[0].unmetered);
    assert_eq!(config.models[0].prices, None);
}

#[test]
fn an_empty_file_has_no_model_yet() {
    let config = load_text("", None).unwrap().unwrap();
    assert_eq!(config.model, None);
    assert!(config.endpoints.is_empty());
}

#[test]
fn a_chosen_model_overrides_the_configured_one() {
    let config = load_text(FULL, Some("local/qwen3-coder")).unwrap().unwrap();
    assert_eq!(config.model, Some(model("local", "qwen3-coder")));
    assert!(matches!(
        load_text(FULL, Some("elsewhere/qwen3-coder")),
        Err(ConfigError::Invalid { problem: Problem::ModelEndpoint(name), .. }) if name == "elsewhere"
    ));
}

#[test]
fn model_names_split_at_the_first_slash() {
    assert_eq!(
        parse_model_ref("openrouter/z-ai/glm-5.3"),
        Ok(model("openrouter", "z-ai/glm-5.3"))
    );
    for shape in ["", "openrouter", "openrouter/", "/model"] {
        let error = parse_model_ref(shape).unwrap_err();
        let expected = if shape == "/model" {
            ModelRefError::EndpointId(String::new())
        } else {
            ModelRefError::Shape(shape.to_owned())
        };
        assert_eq!(error, expected, "{shape}");
    }
    assert_eq!(
        parse_model_ref("Open/model"),
        Err(ModelRefError::EndpointId("Open".to_owned()))
    );
}

fn endpoint(name: &str) -> String {
    format!(
        "[endpoints.{name}]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1\"\n"
    )
}

fn entry(endpoint: &str, prices: &str) -> String {
    format!(
        "[[models]]\nendpoint = \"{endpoint}\"\nmodel = \"m\"\nname = \"M\"\ncontext = 10\nmax_output = 5\nimages = false\ntools = true\nreasoning = \"none\"\n{prices}"
    )
}

#[test]
fn inconsistent_endpoints_are_refused() {
    assert!(matches!(
        problem(&endpoint("\"../keys\"")),
        Problem::EndpointId(name) if name == "../keys"
    ));
    assert!(matches!(
        problem(&format!("model = \"other/m\"\n{}", endpoint("gw"))),
        Problem::ModelEndpoint(name) if name == "other"
    ));
    assert!(matches!(
        problem(&format!("model = \"gw\"\n{}", endpoint("gw"))),
        Problem::Model(ModelRefError::Shape(_))
    ));
    for variable in ["", "A=B", "A\\u0000B"] {
        let text = format!("{}key = {{ env = \"{variable}\" }}\n", endpoint("gw"));
        assert!(
            matches!(problem(&text), Problem::KeyVariable(name) if name == "gw"),
            "{variable}"
        );
    }
}

#[test]
fn inconsistent_model_entries_are_refused() {
    assert!(matches!(
        problem(&format!("{}{}", endpoint("gw"), entry("other", ""))),
        Problem::EntryEndpoint(name) if name == "other"
    ));
    assert!(matches!(
        problem(&format!("{}{}{}", endpoint("gw"), entry("gw", ""), entry("gw", ""))),
        Problem::DuplicateEntry(key) if key == model("gw", "m")
    ));
    assert!(matches!(
        problem(&format!(
            "{}{}",
            endpoint("gw"),
            entry("gw", "prices = { input = \"-1\", output = \"1\" }\n")
        )),
        Problem::Entry(CatalogError::NegativePrice(_))
    ));
}

#[test]
fn malformed_files_report_a_line_and_screen_a_pasted_key() {
    let key = concat!("sk-", "or-v1-0123456789abcdef0123456789abcdef");
    let text = format!(
        "model = \"gw/m\"\n\n[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1\"\nkey = \"{key}\"\n"
    );
    let error = load_text(&text, None).unwrap_err();
    assert!(
        matches!(error, ConfigError::Parse { line: 6, .. }),
        "{error:?}"
    );
    for shown in [error.to_string(), format!("{error:?}")] {
        assert!(!shown.contains(key), "{shown}");
        assert!(!shown.contains("0123456789abcdef"), "{shown}");
    }
    for bad in [
        "surprise = 1\n",
        "model = 3\n",
        "[endpoints.gw]\nprotocol = \"carrier_pigeon\"\nbase_url = \"https://a.example\"\n",
        "[endpoints.gw]\nprotocol = \"openai_compatible\"\n",
        "[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example\"\nkey = { vault = \"x\" }\n",
        "[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example\"\ncolour = \"red\"\n",
        "model = \"unterminated\n",
    ] {
        assert!(
            matches!(load_text(bad, None), Err(ConfigError::Parse { .. })),
            "{bad}"
        );
    }
}

#[test]
fn an_oversized_or_unreadable_file_is_refused() {
    let padding = format!("# {}\n", "x".repeat(usize::try_from(MAX_BYTES).unwrap()));
    assert!(matches!(
        load_text(&padding, None),
        Err(ConfigError::TooLarge { .. })
    ));
    let exact = "#".repeat(usize::try_from(MAX_BYTES).unwrap());
    assert!(load_text(&exact, None).unwrap().is_some());
    let dir = config_dir(None);
    fs::write(dir.join(FILE), [0xff, 0xfe]).unwrap();
    assert!(matches!(load(&dir, None), Err(ConfigError::Read { .. })));
    let dir = config_dir(None);
    fs::create_dir(dir.join(FILE)).unwrap();
    assert!(matches!(load(&dir, None), Err(ConfigError::Read { .. })));
}

#[test]
fn a_chosen_model_passes_over_a_stale_configured_one() {
    let stale = "model = \"gone/m\"\n[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1\"\n";
    assert!(matches!(
        load_text(stale, None),
        Err(ConfigError::Invalid { problem: Problem::ModelEndpoint(name), .. }) if name == "gone"
    ));
    let config = load_text(stale, Some("gw/m")).unwrap().unwrap();
    assert_eq!(config.model, Some(model("gw", "m")));
    let echo = load_text(stale, Some("echo/echo")).unwrap().unwrap();
    assert_eq!(echo.model, Some(model("echo", "echo")));
}
