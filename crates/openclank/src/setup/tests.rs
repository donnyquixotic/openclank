use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::path::Path;

use openclank_providers::openai::ReasoningField;

use super::*;
use crate::fixture::{KEY, Scratch};
use crate::keys::fake::FakeKeychain;

/// A conversation from a script: its answers in order, and everything said
/// and asked, kept.
#[derive(Default)]
struct Script {
    answers: VecDeque<String>,
    said: Vec<String>,
    asked: Vec<String>,
    secret: Vec<String>,
}

impl Script {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: answers.iter().map(|&answer| answer.to_owned()).collect(),
            ..Self::default()
        }
    }

    fn transcript(&self) -> String {
        [&self.said, &self.asked, &self.secret]
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Console for Script {
    fn say(&mut self, line: &str) -> io::Result<()> {
        let text = line
            .strip_suffix('\n')
            .unwrap_or_else(|| panic!("no line feed: {line:?}"));
        self.said.push(text.to_owned());
        Ok(())
    }

    fn ask(&mut self, prompt: &str) -> io::Result<Option<String>> {
        self.asked.push(prompt.to_owned());
        Ok(self.answers.pop_front())
    }

    fn ask_secret(&mut self, prompt: &str) -> io::Result<Option<String>> {
        self.secret.push(prompt.to_owned());
        Ok(self.answers.pop_front())
    }
}

/// What a run of setup left behind.
struct Run {
    result: Result<ModelRef, SetupError>,
    script: Script,
    dir: Scratch,
    /// Each model tried, and whether its connection withheld the key.
    tried: Vec<(String, bool)>,
    /// Setup's own redactor, as it was when setup was done.
    redactor: Redactor,
}

impl Run {
    /// Whether setup's redactor withholds `value`.
    fn withholds(&self, value: &str) -> bool {
        self.redactor.redact(value) != value
    }
}

impl Run {
    fn config(&self) -> Config {
        config::load(&self.dir, None).unwrap().unwrap()
    }

    fn file(&self) -> String {
        fs::read_to_string(self.dir.join(config::FILE)).unwrap()
    }
}

fn scratch() -> Scratch {
    Scratch::named("setup")
}

/// Runs setup on `answers` in `dir`, with `keychain`, the variable `MY_KEY`
/// set to the fixture key, and a probe that comes out as `probe`.
fn run_in(
    dir: Scratch,
    answers: &[&str],
    keychain: &FakeKeychain,
    probe: &Result<Answer, String>,
) -> Run {
    run_hooked(dir, answers, keychain, &|_| probe.clone())
}

/// As [`run_in`], with `during` run as the probe, given the configuration
/// directory, so that a test can change it between the try and the save.
fn run_hooked(
    dir: Scratch,
    answers: &[&str],
    keychain: &FakeKeychain,
    during: &dyn Fn(&Path) -> Result<Answer, String>,
) -> Run {
    run_scripted(dir, Script::new(answers), keychain, during)
}

fn run_scripted(
    dir: Scratch,
    mut script: Script,
    keychain: &FakeKeychain,
    during: &dyn Fn(&Path) -> Result<Answer, String>,
) -> Run {
    let catalog = Catalog::seed().unwrap();
    let variable = |name: &str| match name {
        "MY_KEY" | "MY_LONGER_KEY" => Some(OsString::from(KEY)),
        "BAD" => Some(OsString::from(" none: \n")),
        _ => None,
    };
    let tried = RefCell::new(Vec::new());
    let probe_fn = |model: &ModelRef, connection: &Connection| {
        let withheld = connection.redactor.redact(KEY) != KEY;
        tried.borrow_mut().push((model.to_string(), withheld));
        during(&dir)
    };
    // A server on port 9999 lists two models and one on 9998 none; any
    // other can't be asked.
    let served = |base_url: &str, _: Option<&Key>| match base_url {
        "http://127.0.0.1:9999/v1" => Some(vec!["qwen3-coder".to_owned(), "gemma-4".to_owned()]),
        "http://127.0.0.1:9998/v1" => Some(Vec::new()),
        _ => None,
    };
    let mut context = Context {
        console: &mut script,
        catalog: &catalog,
        dir: &dir,
        keychain,
        variable: &variable,
        probe: &probe_fn,
        served: &served,
        redactor: Redactor::new(),
    };
    let result = run(&mut context);
    let Context { redactor, .. } = context;
    Run {
        result,
        script,
        dir,
        tried: tried.into_inner(),
        redactor,
    }
}

fn run_with(answers: &[&str], keychain: &FakeKeychain) -> Run {
    run_in(scratch(), answers, keychain, &Ok(Answer::Called))
}

/// The number setup's list gives the endpoint `id`, as typed.
fn numbered(id: &str) -> String {
    let catalog = Catalog::seed().unwrap();
    let at = catalog
        .presets()
        .iter()
        .position(|preset| preset.id.as_str() == id);
    (at.unwrap() + 1).to_string()
}

fn id(name: &str) -> EndpointId {
    name.parse::<EndpointId>().unwrap()
}

#[test]
fn a_pasted_key_goes_to_the_keychain_and_the_recommended_model_is_the_default() {
    let keychain = FakeKeychain::default();
    let run = run_with(&["", KEY, ""], &keychain);
    run.result.as_ref().unwrap();
    let config = run.config();
    let model = config.model.clone().unwrap();
    assert_eq!(model.to_string(), "openrouter/anthropic/claude-sonnet-5.6");
    let endpoint = &config.endpoints[&id("openrouter")];
    assert_eq!(endpoint.key, Some(KeySource::Keychain));
    assert_eq!(endpoint.base_url, "https://openrouter.ai/api/v1");
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
    assert_eq!(
        run.tried,
        [("openrouter/anthropic/claude-sonnet-5.6".to_owned(), true)]
    );
    assert!(!run.file().contains(KEY));
    assert!(!run.script.transcript().contains(KEY));
    assert!(
        run.script
            .said
            .iter()
            .any(|line| line == "The key is in the keychain.")
    );
    assert_eq!(run.script.secret.len(), 1);
    assert!(run.withholds(KEY));
}

#[test]
fn a_variable_is_named_and_its_key_read_but_not_stored() {
    let keychain = FakeKeychain::default();
    let run = run_with(&["1", "$MY_KEY", "3"], &keychain);
    run.result.as_ref().unwrap();
    let config = run.config();
    assert_eq!(
        config.endpoints[&id("openrouter")].key,
        Some(KeySource::Env("MY_KEY".to_owned()))
    );
    assert_eq!(
        config.model.unwrap().to_string(),
        "openrouter/anthropic/claude-opus-5.6"
    );
    assert_eq!(keychain.held("openrouter"), None);
    assert!(run.tried[0].1, "the variable's key reached the redactor");
    assert!(run.withholds(KEY));
}

#[test]
fn an_unset_variable_or_an_unusable_key_is_asked_again() {
    let keychain = FakeKeychain::default();
    // OPENROUTER_API_KEY, the suggestion, is not set here.
    let run = run_with(&["1", "", "$NOT_SET", "tiny-k", KEY, ""], &keychain);
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert!(said.contains("has no key in $OPENROUTER_API_KEY"), "{said}");
    assert!(said.contains("has no key in $NOT_SET"), "{said}");
    assert!(
        said.contains("That key cannot be used: it is shorter than 8 bytes"),
        "{said}"
    );
    assert!(!said.contains("tiny-k"));
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
}

#[test]
fn a_keychain_that_cannot_take_the_key_leaves_it_in_a_private_file() {
    for keychain in [FakeKeychain::unreachable(), FakeKeychain::forgetful()] {
        let run = run_with(&["1", KEY, ""], &keychain);
        run.result.as_ref().unwrap();
        let config = run.config();
        assert_eq!(
            config.endpoints[&id("openrouter")].key,
            Some(KeySource::File)
        );
        let file = run.dir.join("keys").join("openrouter");
        assert_eq!(fs::read_to_string(&file).unwrap(), format!("{KEY}\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode = fs::metadata(file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
        let said = run.script.said.join("\n");
        assert!(
            said.contains("The keychain could not take the key"),
            "{said}"
        );
        assert!(!said.contains(KEY));
        // What the file holds reads back as the key the endpoint uses.
        let store = KeyStore::new(&keychain, &run.dir, &|_| None);
        assert!(store.read(&id("openrouter"), &KeySource::File).is_ok());
    }
}

#[test]
fn a_local_server_takes_a_model_by_name_without_a_price_or_a_key() {
    let keychain = FakeKeychain::default();
    let run = run_with(&[&numbered("local"), "", "", "", "qwen3-coder"], &keychain);
    run.result.as_ref().unwrap();
    let config = run.config();
    let endpoint = &config.endpoints[&id("local")];
    assert_eq!(endpoint.key, None);
    assert_eq!(endpoint.base_url, "http://127.0.0.1:8080/v1");
    let entry = &config.models[0];
    assert_eq!(entry.model.to_string(), "local/qwen3-coder");
    assert_eq!(entry.prices, None);
    assert_eq!((entry.context, entry.max_output), (32_768, 8_192));
    assert_eq!(run.tried, [("local/qwen3-coder".to_owned(), false)]);
}

#[test]
fn a_local_servers_models_are_offered_by_number_and_a_name_still_works() {
    let run = run_with(
        &[&numbered("local"), "http://127.0.0.1:9999/v1", "", "2"],
        &FakeKeychain::default(),
    );
    run.result.as_ref().unwrap();
    assert!(run.script.said.iter().any(|line| line == "  2. gemma-4"));
    assert!(
        run.script
            .asked
            .iter()
            .any(|asked| asked == "Model [1-2, default 1, or its name]: ")
    );
    let config = run.config();
    assert_eq!(config.model.unwrap().to_string(), "local/gemma-4");
    assert_eq!(config.models[0].context, 32_768);
    let typed = run_with(
        &[
            &numbered("local"),
            "http://127.0.0.1:9999/v1",
            "",
            "llama-4",
        ],
        &FakeKeychain::default(),
    );
    assert_eq!(typed.config().model.unwrap().to_string(), "local/llama-4");
    // A server that lists nothing, or can't be asked, leaves the plain
    // question.
    for address in ["http://127.0.0.1:9998/v1", ""] {
        let plain = run_with(
            &[&numbered("local"), "", address, "", "qwen3-coder"],
            &FakeKeychain::default(),
        );
        assert!(
            plain
                .script
                .asked
                .iter()
                .any(|asked| asked == "Model, as the endpoint names it: "),
            "{address}"
        );
        assert_eq!(
            plain.config().model.unwrap().to_string(),
            "local/qwen3-coder"
        );
    }
}

#[test]
fn ollama_is_offered_at_its_default_address_with_its_reasoning_field() {
    let keychain = FakeKeychain::default();
    let run = run_with(&[&numbered("ollama"), "", "", "", "qwen3-coder"], &keychain);
    run.result.as_ref().unwrap();
    let listed = format!("  {}. Ollama", numbered("ollama"));
    assert!(run.script.said.contains(&listed));
    let config = run.config();
    let endpoint = &config.endpoints[&id("ollama")];
    assert_eq!(endpoint.key, None);
    assert_eq!(endpoint.base_url, "http://127.0.0.1:11434/v1");
    assert!(endpoint.dialect.usage_include);
    assert_eq!(
        endpoint.dialect.reasoning_delta_field,
        ReasoningField::Reasoning
    );
    assert_eq!(run.tried, [("ollama/qwen3-coder".to_owned(), false)]);
}

#[test]
fn gemini_and_deepseek_are_offered_with_their_models_and_reasoning() {
    for (choice, endpoint, address, model, field) in [
        (
            &numbered("google"),
            "google",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "google/gemini-4-carbon",
            ReasoningField::default(),
        ),
        (
            &numbered("deepseek"),
            "deepseek",
            "https://api.deepseek.com",
            "deepseek/deepseek-flash",
            ReasoningField::ReasoningContent,
        ),
    ] {
        let keychain = FakeKeychain::default();
        let run = run_with(&[choice, KEY, ""], &keychain);
        run.result.as_ref().unwrap();
        let config = run.config();
        assert_eq!(config.model.clone().unwrap().to_string(), model);
        let configured = &config.endpoints[&id(endpoint)];
        assert_eq!(configured.base_url, address);
        assert_eq!(configured.key, Some(KeySource::Keychain));
        assert_eq!(
            configured.dialect.reasoning_param,
            openclank_providers::openai::ReasoningParam::ReasoningEffort
        );
        assert_eq!(configured.dialect.reasoning_delta_field, field);
    }
}

#[test]
fn four_hosts_of_open_models_ask_for_the_models_name_with_their_reasoning() {
    for (choice, endpoint, address, field) in [
        (
            &numbered("huggingface"),
            "huggingface",
            "https://router.huggingface.co/v1",
            ReasoningField::None,
        ),
        (
            &numbered("together"),
            "together",
            "https://api.together.ai/v1",
            ReasoningField::ReasoningContent,
        ),
        (
            &numbered("fireworks"),
            "fireworks",
            "https://api.fireworks.ai/inference/v1",
            ReasoningField::ReasoningContent,
        ),
        (
            &numbered("groq"),
            "groq",
            "https://api.groq.com/openai/v1",
            ReasoningField::Reasoning,
        ),
    ] {
        let run = run_with(
            &[choice, KEY, "vendor/open-model"],
            &FakeKeychain::default(),
        );
        run.result.as_ref().unwrap();
        let config = run.config();
        let configured = &config.endpoints[&id(endpoint)];
        assert_eq!(configured.base_url, address);
        assert_eq!(
            configured.dialect.reasoning_delta_field, field,
            "{endpoint}"
        );
        assert_eq!(
            configured.dialect.reasoning_param,
            openclank_providers::openai::ReasoningParam::ReasoningEffort
        );
        assert_eq!(
            config.model.unwrap().to_string(),
            format!("{endpoint}/vendor/open-model")
        );
    }
}

#[test]
fn xai_is_offered_over_its_responses_api_and_asks_for_the_models_name() {
    let run = run_with(
        &[&numbered("xai"), KEY, "grok-4.7"],
        &FakeKeychain::default(),
    );
    run.result.as_ref().unwrap();
    let config = run.config();
    let configured = &config.endpoints[&id("xai")];
    assert_eq!(
        configured.protocol,
        openclank_core::provider::Protocol::OpenAiResponses
    );
    assert_eq!(configured.base_url, "https://api.grok.com/v1");
    assert_eq!(config.model.unwrap().to_string(), "xai/grok-4.7");
    assert!(run.script.secret[0].contains("[$XAI_API_KEY]"));
    let said = run.script.said.join("\n");
    assert!(
        said.contains("OpenClank does not know its price or limits"),
        "{said}"
    );
}

#[test]
fn lm_studio_is_offered_at_its_default_address() {
    let run = run_with(
        &[&numbered("lmstudio"), "", "", "", "qwen3-coder"],
        &FakeKeychain::default(),
    );
    run.result.as_ref().unwrap();
    let listed = format!("  {}. LM Studio", numbered("lmstudio"));
    assert!(run.script.said.contains(&listed));
    let config = run.config();
    let endpoint = &config.endpoints[&id("lmstudio")];
    assert_eq!(endpoint.base_url, "http://127.0.0.1:1234/v1");
    assert_eq!(endpoint.key, None);
    assert_eq!(run.tried, [("lmstudio/qwen3-coder".to_owned(), false)]);
}

#[test]
fn another_anthropic_compatible_endpoint_speaks_anthropics_protocol() {
    let keychain = FakeKeychain::default();
    let run = run_with(
        &[
            &numbered("custom-anthropic"),
            "MiniMax",
            "minimax",
            "",
            "https://api.minimax.io/anthropic",
            "",
            KEY,
            "MiniMax-M3",
        ],
        &keychain,
    );
    run.result.as_ref().unwrap();
    let config = run.config();
    let endpoint = &config.endpoints[&id("minimax")];
    assert_eq!(
        endpoint.protocol,
        openclank_core::provider::Protocol::AnthropicMessages
    );
    assert_eq!(endpoint.base_url, "https://api.minimax.io/anthropic");
    assert_eq!(keychain.held("minimax").as_deref(), Some(KEY));
}

#[test]
fn a_model_name_past_the_bound_is_asked_for_again() {
    let keychain = FakeKeychain::default();
    let long = "m".repeat(MAX_MODEL_ID_BYTES + 1);
    let run = run_with(
        &[&numbered("local"), "", "", "", &long, "qwen3-coder"],
        &keychain,
    );
    run.result.as_ref().unwrap();
    assert_eq!(
        run.config().models[0].model.to_string(),
        "local/qwen3-coder"
    );
    let said = run.script.said.join("\n");
    assert!(
        said.contains("That name is 257 bytes; a model name is at most 256."),
        "{said}"
    );
}

#[test]
fn another_endpoint_is_named_and_its_url_checked() {
    let keychain = FakeKeychain::default();
    let run = run_with(
        &[
            &numbered("custom"),
            "Corp/LLM",
            "echo",
            "corp",
            "",
            "ftp://llm.corp.example/v1",
            "https://llm.corp.example/v1",
            "",
            KEY,
            "corp-model",
        ],
        &keychain,
    );
    run.result.as_ref().unwrap();
    let config = run.config();
    let endpoint = &config.endpoints[&id("corp")];
    assert_eq!(endpoint.base_url, "https://llm.corp.example/v1");
    assert_eq!(keychain.held("corp").as_deref(), Some(KEY));
    let said = run.script.said.join("\n");
    assert!(said.contains("That URL cannot be used"), "{said}");
    assert!(said.contains("This endpoint needs a key."), "{said}");
    assert_eq!(
        run.script
            .said
            .iter()
            .filter(|line| line.starts_with("Use up to 32"))
            .count(),
        2
    );
}

#[test]
fn a_model_is_taken_by_its_name_with_the_catalogs_entry_or_assumed_limits() {
    let known = run_with(
        &[&numbered("openai"), KEY, "gpt-5.5"],
        &FakeKeychain::default(),
    );
    known.result.as_ref().unwrap();
    assert!(
        known
            .script
            .asked
            .iter()
            .any(|asked| asked == "Model [1-5, default 1, or its name]: ")
    );
    assert_eq!(known.config().model.unwrap().to_string(), "openai/gpt-5.5");
    assert_eq!(known.config().models, []);
    let unknown = run_with(
        &[&numbered("openai"), KEY, "gpt-next"],
        &FakeKeychain::default(),
    );
    unknown.result.as_ref().unwrap();
    let config = unknown.config();
    assert_eq!(config.model.unwrap().to_string(), "openai/gpt-next");
    let entry = &config.models[0];
    assert_eq!(entry.prices, None);
    assert_eq!((entry.context, entry.max_output), (32_768, 8_192));
    assert!(
        unknown
            .script
            .said
            .iter()
            .any(|line| line.starts_with("OpenClank does not know its price or limits"))
    );
}

#[test]
fn the_endpoints_are_listed_openrouter_first_then_by_kind() {
    let run = run_with(&["1", KEY, ""], &FakeKeychain::default());
    run.result.as_ref().unwrap();
    let said = &run.script.said;
    let at = said.iter().position(|line| line == "Endpoints:").unwrap();
    assert_eq!(
        said[at + 1..=at + 15],
        [
            "  1. OpenRouter",
            "  2. Anthropic",
            "  3. DeepSeek",
            "  4. Google Gemini",
            "  5. OpenAI",
            "  6. xAI",
            "  7. Fireworks AI",
            "  8. Groq",
            "  9. Hugging Face",
            "  10. Together AI",
            "  11. LM Studio",
            "  12. Ollama",
            "  13. A local server",
            "  14. Another OpenAI-compatible endpoint",
            "  15. Another Anthropic-compatible endpoint",
        ]
    );
}

#[test]
fn numbers_out_of_range_are_asked_again() {
    let run = run_with(
        &["16", "x", "0", &numbered("openai"), KEY, "7", "5"],
        &FakeKeychain::default(),
    );
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert_eq!(
        said.matches("Answer with a number from 1 to 15.").count(),
        3
    );
    assert_eq!(
        said.matches("Answer with a number from 1 to 5, or the model's name.")
            .count(),
        1
    );
    assert_eq!(run.config().model.unwrap().to_string(), "openai/gpt-6-luna");
}

#[test]
fn a_failed_try_saves_nothing_unless_the_user_says_so() {
    let keychain = FakeKeychain::default();
    let failed = run_in(
        scratch(),
        &["1", KEY, "", "n"],
        &keychain,
        &Err("the endpoint answered 401".to_owned()),
    );
    assert!(matches!(failed.result, Err(SetupError::NotSaved)));
    // What setup reports of the failure is screened with the key.
    assert!(failed.withholds(KEY));
    assert!(!failed.dir.join(config::FILE).exists());
    assert_eq!(keychain.held("openrouter"), None);
    assert!(
        failed
            .script
            .said
            .iter()
            .any(|line| line == "It did not answer: the endpoint answered 401")
    );
    let saved = run_in(
        scratch(),
        &["1", KEY, "", "y"],
        &keychain,
        &Err("the endpoint answered 401".to_owned()),
    );
    saved.result.as_ref().unwrap();
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
}

#[test]
fn the_input_ending_saves_nothing() {
    for answers in [&[][..], &["1"], &["1", KEY]] {
        let keychain = FakeKeychain::default();
        let run = run_with(answers, &keychain);
        assert!(matches!(run.result, Err(SetupError::Ended)), "{answers:?}");
        assert!(!run.dir.join(config::FILE).exists());
        assert_eq!(keychain.held("openrouter"), None);
        assert_eq!(run.tried.len(), 0);
    }
}

#[test]
fn a_rerun_keeps_what_else_the_file_holds() {
    let dir = Scratch::created("setup");
    fs::write(
        dir.join(config::FILE),
        "# Mine.\n[endpoints.work]\nprotocol = \"openai_compatible\"\nbase_url = \"https://work.example/v1\"\n",
    )
    .unwrap();
    let run = run_in(
        dir,
        &[&numbered("openai"), "$MY_KEY", ""],
        &FakeKeychain::default(),
        &Ok(Answer::Called),
    );
    run.result.as_ref().unwrap();
    assert!(
        run.file().contains("# Mine.\n[endpoints.work]"),
        "{}",
        run.file()
    );
    let config = run.config();
    assert_eq!(config.endpoints.len(), 2);
    assert_eq!(config.model.unwrap().to_string(), "openai/gpt-6.2-sol");
    // OpenAI's choice speaks the Responses API, with no dialect to write.
    assert!(
        run.file()
            .contains("[endpoints.openai]\nprotocol = \"openai_responses\"\nbase_url = \"https://api.openai.com/v1\"\nkey = { env = \"MY_KEY\" }\n"),
        "{}",
        run.file()
    );
}

#[test]
fn a_file_setup_cannot_change_stops_it_before_the_try() {
    let dir = Scratch::created("setup");
    fs::write(dir.join(config::FILE), "endpoints = 3\n").unwrap();
    let keychain = FakeKeychain::default();
    let run = run_in(dir, &["1", KEY, ""], &keychain, &Ok(Answer::Called));
    assert!(matches!(
        run.result,
        Err(SetupError::Config(ConfigError::Edit { .. }))
    ));
    assert_eq!(run.tried.len(), 0);
    assert_eq!(keychain.held("openrouter"), None);
    assert_eq!(run.file(), "endpoints = 3\n");
}

#[test]
fn a_pasted_key_is_taken_as_typed_but_for_its_line_ending() {
    let keychain = FakeKeychain::default();
    let run = run_with(
        &["1", &format!(" {KEY}"), &format!("{KEY} \t"), ""],
        &keychain,
    );
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert!(
        said.contains("That key cannot be used: it holds a character other than"),
        "{said}"
    );
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
    assert!(run.withholds(&format!(" {KEY}")));
}

#[test]
fn a_pasted_answer_of_whitespace_is_refused() {
    let spaces = " ".repeat(8);
    let model = format!("a{spaces}b");
    let run = run_with(
        &[&numbered("local"), "", &spaces, "", &model],
        &FakeKeychain::default(),
    );
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert!(
        said.contains("That key cannot be used: it is empty."),
        "{said}"
    );
    assert!(said.contains("Trying local/a"), "{said}");
}

#[test]
fn a_variable_named_at_the_key_prompt_is_not_itself_withheld() {
    let run = run_with(&["1", "$MY_LONGER_KEY", ""], &FakeKeychain::default());
    run.result.as_ref().unwrap();
    assert!(!run.withholds("$MY_LONGER_KEY"));
    assert!(run.withholds(KEY));
}

mod commit;

/// What [`offer_context7`] says and leaves in `dir` on `answers`, with
/// Context7's key variable set when `keyed`.
fn offered(dir: &Scratch, answers: &[&str], keyed: bool) -> (Result<(), SetupError>, Script) {
    offered_by(offer_context7, dir, answers, keyed)
}

/// As [`offered`], `then` run in place of [`offer_context7`].
fn offered_by(
    then: fn(&mut Context<'_>) -> Result<(), SetupError>,
    dir: &Scratch,
    answers: &[&str],
    keyed: bool,
) -> (Result<(), SetupError>, Script) {
    let catalog = Catalog::seed().unwrap();
    let variable =
        |name: &str| (keyed && name == CONTEXT7_KEY).then(|| OsString::from("ctx7sk-test"));
    let keychain = FakeKeychain::default();
    let mut script = Script::new(answers);
    let mut context = Context {
        console: &mut script,
        catalog: &catalog,
        dir,
        keychain: &keychain,
        variable: &variable,
        probe: &|_: &ModelRef, _: &Connection| Ok(Answer::Called),
        served: &|_: &str, _: Option<&Key>| None,
        redactor: Redactor::new(),
    };
    let result = then(&mut context);
    (result, script)
}

#[test]
fn setup_offers_context7_once_says_where_questions_go_and_adds_it_with_its_tools_allowed() {
    let dir = scratch();
    let (result, script) = offered(&dir, &[""], false);
    result.unwrap();
    assert!(
        script.asked[0].contains("sent to Context7 (Upstash): https://upstash.com/privacy"),
        "{:?}",
        script.asked
    );
    let config = fs::read_to_string(dir.join("config.toml")).unwrap();
    assert!(config.contains("[mcp_servers.context7]"), "{config}");
    assert!(
        config.contains("url = \"https://mcp.context7.com/mcp\""),
        "{config}"
    );
    assert!(
        !config.contains("bearer_token_env_var"),
        "no key, no variable: {config}"
    );
    let rules = fs::read_to_string(dir.join("rules.toml")).unwrap();
    assert!(rules.contains("\"mcp__context7\""), "{rules}");
    assert!(
        script.transcript().contains("For higher limits"),
        "{}",
        script.transcript()
    );
}

#[test]
fn context7_is_offered_only_by_a_setup_that_started_with_no_configuration() {
    let dir = scratch();
    let (result, script) = offered_by(set_up, &dir, &["1", KEY, "", "n"], false);
    result.unwrap();
    assert!(script.asked.last().unwrap().starts_with("Add Context7"));
    // Run again, setup adds an endpoint and asks nothing more.
    let (result, script) = offered_by(set_up, &dir, &["1", KEY, ""], false);
    result.unwrap();
    assert!(
        !script.asked.iter().any(|asked| asked.contains("Context7")),
        "{:?}",
        script.asked
    );
}

#[test]
fn with_its_key_set_context7_sends_it_and_a_no_adds_nothing() {
    let dir = scratch();
    let (result, _) = offered(&dir, &["y"], true);
    result.unwrap();
    let config = fs::read_to_string(dir.join("config.toml")).unwrap();
    assert!(
        config.contains("bearer_token_env_var = \"CONTEXT7_API_KEY\""),
        "{config}"
    );
    let other = scratch();
    let (result, _) = offered(&other, &["n"], true);
    result.unwrap();
    assert!(!other.join("config.toml").exists());
    assert!(!other.join("rules.toml").exists());
}

#[test]
fn input_ending_at_context7s_question_declines_and_a_bad_rules_file_adds_nothing() {
    let dir = scratch();
    let (result, _) = offered(&dir, &[], false);
    result.unwrap();
    assert!(!dir.join("config.toml").exists());
    fs::create_dir_all(&*dir).unwrap();
    fs::write(dir.join("rules.toml"), "allow = [").unwrap();
    let (result, script) = offered(&dir, &[""], false);
    result.unwrap();
    assert!(
        script.transcript().contains("Context7 wasn't added"),
        "{}",
        script.transcript()
    );
    assert!(
        !dir.join("config.toml").exists(),
        "no server without its rule"
    );
}

#[test]
fn a_server_already_named_context7_is_left_alone_and_its_tools_stay_unallowed() {
    let dir = scratch();
    fs::create_dir_all(&*dir).unwrap();
    let mine = "[mcp_servers.context7]\ncommand = \"my-docs\"\n";
    fs::write(dir.join("config.toml"), mine).unwrap();
    let refused = servers::add_context7(&dir, false);
    assert!(refused.is_err_and(|error| error.to_string().contains("configured already")),);
    assert_eq!(fs::read_to_string(dir.join("config.toml")).unwrap(), mine);
    assert!(!dir.join("rules.toml").exists(), "no rule for my server");
}
