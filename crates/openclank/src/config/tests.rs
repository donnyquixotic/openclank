use std::fs;

use openclank_core::provider::ModelId;
use openclank_providers::openai::{ReasoningField, ReasoningParam};

use super::*;
use crate::fixture::Scratch;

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

/// A fresh directory under the system's temporary directory, holding `text`
/// as the configuration.
fn config_dir(text: Option<&str>) -> Scratch {
    let dir = Scratch::created("config");
    if let Some(text) = text {
        fs::write(dir.join(FILE), text).unwrap();
    }
    dir
}

fn load_text(text: &str, chosen: Option<&str>) -> Result<Option<Config>, ConfigError> {
    let chosen = chosen.map(|text| text.parse::<ModelRef>().unwrap());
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
        endpoint: endpoint.parse::<EndpointId>().unwrap(),
        model: model.parse::<ModelId>().unwrap(),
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
    let names: Vec<_> = config.endpoints.keys().map(EndpointId::as_str).collect();
    assert_eq!(names, ["ci", "local", "openrouter", "work"]);
    let openrouter = &config.endpoints[&"openrouter".parse::<EndpointId>().unwrap()];
    assert_eq!(openrouter.protocol, Protocol::OpenAiCompatible);
    assert_eq!(openrouter.key, Some(KeySource::Keychain));
    assert_eq!(
        openrouter.dialect.reasoning_param,
        ReasoningParam::ReasoningObject
    );
    assert_eq!(
        openrouter.dialect.reasoning_delta_field,
        ReasoningField::Reasoning
    );
    let key = |name: &str| &config.endpoints[&name.parse::<EndpointId>().unwrap()].key;
    assert_eq!(key("work"), &Some(KeySource::File));
    assert_eq!(key("ci"), &Some(KeySource::Env("CI_LLM_KEY".to_owned())));
    assert_eq!(key("local"), &None);
    assert_eq!(config.models.len(), 1);
    assert_eq!(config.models[0].model, model("local", "qwen3-coder"));
    assert_eq!(config.models[0].prices, None);
}

#[test]
fn openai_on_either_protocol_reads_as_written_and_summaries_are_asked_unless_turned_off() {
    let text = r#"
[endpoints.openai]
protocol = "openai_compatible"
base_url = "https://api.openai.com/v1"

[endpoints.responses]
protocol = "openai_responses"
base_url = "https://api.openai.com/v1"

[endpoints.unverified]
protocol = "openai_responses"
base_url = "https://api.openai.com/v1"
reasoning_summaries = false
"#;
    let config = load_text(text, None).unwrap().unwrap();
    let endpoint = |name: &str| &config.endpoints[&name.parse::<EndpointId>().unwrap()];
    let adapter = |name: &str| {
        endpoint(name)
            .adapter(
                name.parse().unwrap(),
                None,
                CatalogEntry::assumed(model(name, "gpt-6.1-sol")).capabilities(),
                Arc::new(Redactor::new()),
                Proxy::default(),
            )
            .unwrap()
            .protocol()
    };
    // An existing configuration keeps Chat Completions until it is changed.
    assert_eq!(adapter("openai"), Protocol::OpenAiCompatible);
    assert_eq!(adapter("responses"), Protocol::OpenAiResponses);
    assert!(endpoint("responses").reasoning_summaries);
    assert!(!endpoint("unverified").reasoning_summaries);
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
        "openrouter/z-ai/glm-5.3".parse::<ModelRef>(),
        Ok(model("openrouter", "z-ai/glm-5.3"))
    );
    for shape in ["", "openrouter", "openrouter/", "/model"] {
        assert_eq!(
            shape.parse::<ModelRef>(),
            Err(ModelRefError::Shape(shape.to_owned())),
            "{shape}"
        );
    }
    assert_eq!(
        "Open/model".parse::<ModelRef>(),
        Err(ModelRefError::Id(IdError::Endpoint("Open".to_owned())))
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
        Problem::EndpointId(IdError::Endpoint(name)) if name == "../keys"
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
fn malformed_files_report_a_line() {
    let text = "model = \"gw/m\"\n\n[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example/v1\"\nkey = \"pasted\"\n";
    let error = load_text(text, None).unwrap_err();
    assert!(
        matches!(error, ConfigError::Parse { line: 6, .. }),
        "{error:?}"
    );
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

#[test]
fn the_mode_is_one_of_the_four_or_auto_without_the_sandbox() {
    for (name, mode) in [
        ("read", PermissionMode::Read.into()),
        ("ask", PermissionMode::Ask.into()),
        ("allow", PermissionMode::Allow.into()),
        ("auto", PermissionMode::Auto.into()),
        ("auto-no-sandbox", ModeChoice::AutoWithoutSandbox),
    ] {
        let config = load_text(&format!("mode = \"{name}\"\n"), None);
        assert_eq!(config.unwrap().unwrap().mode, Some(mode), "{name}");
    }
    assert_eq!(load_text("", None).unwrap().unwrap().mode, None);
    assert!(matches!(
        load_text("mode = \"yolo\"\n", None),
        Err(ConfigError::Parse { line: 1, .. })
    ));
}

#[test]
fn roles_name_models_as_model_does_and_nothing_else() {
    let text = format!(
        "[roles]\nplanner = \"gw/big\"\nreviewer = \"gw/strict\"\nagents = \"gw/cheap\"\n{}",
        endpoint("gw")
    );
    let roles = load_text(&text, None).unwrap().unwrap().roles;
    assert_eq!(roles.planner, Some(model("gw", "big")));
    assert_eq!(roles.reviewer, Some(model("gw", "strict")));
    assert_eq!(roles.agents, Some(model("gw", "cheap")));
    let malformed = problem("[roles]\nplanner = \"big\"\n");
    assert!(
        matches!(
            &malformed,
            Problem::Role("planner", ModelRefError::Shape(_))
        ),
        "{malformed:?}"
    );
    assert_eq!(
        malformed.to_string(),
        "`roles.planner`: `big` is not `endpoint/model`"
    );
    assert!(matches!(
        load_text("[roles]\nimplementer = \"gw/m\"\n", None),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn the_fallback_model_is_named_at_the_top_as_model_is() {
    assert_eq!(load_text("", None).unwrap().unwrap().roles.fallback, None);
    let text = format!("fallback_model = \"gw/spare\"\n{}", endpoint("gw"));
    let roles = load_text(&text, None).unwrap().unwrap().roles;
    assert_eq!(roles.fallback, Some(model("gw", "spare")));
    assert_eq!(
        problem("fallback_model = \"spare\"\n").to_string(),
        "`fallback_model`: `spare` is not `endpoint/model`"
    );
    assert!(matches!(
        load_text("[roles]\nfallback = \"gw/spare\"\n", None),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn effort_is_one_of_four_levels_or_left_to_the_model() {
    assert_eq!(load_text("", None).unwrap().unwrap().effort, None);
    let config = load_text("effort = \"max\"\n", None).unwrap().unwrap();
    assert_eq!(config.effort, Some(Effort::Max));
    assert!(matches!(
        load_text("effort = \"extreme\"\n", None),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn the_interface_draws_fullscreen_unless_the_file_says_scrollback() {
    assert_eq!(
        load_text("", None).unwrap().unwrap().tui,
        Screen::Fullscreen
    );
    let inline = load_text("tui = \"scrollback\"\n", None).unwrap().unwrap();
    assert_eq!(inline.tui, Screen::Scrollback);
    assert!(matches!(
        load_text("tui = \"full\"\n", None),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn the_status_line_shows_cost_unless_the_file_says_tokens_or_both() {
    use openclank_tui::settings::UsageShown;

    assert_eq!(
        load_text("", None).unwrap().unwrap().usage,
        UsageShown::Cost
    );
    for (text, usage) in [("tokens", UsageShown::Tokens), ("both", UsageShown::Both)] {
        let config = load_text(&format!("usage = \"{text}\"\n"), None)
            .unwrap()
            .unwrap();
        assert_eq!(config.usage, usage, "{text}");
    }
    assert!(matches!(
        load_text("usage = \"money\"\n", None),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn the_sandbox_has_the_network_only_when_the_file_turns_it_on() {
    assert!(!load_text("", None).unwrap().unwrap().network);
    let on = load_text("[sandbox]\nnetwork = true\n", None)
        .unwrap()
        .unwrap();
    assert!(on.network);
    assert!(matches!(
        load_text("[sandbox]\nnetworks = true\n", None),
        Err(ConfigError::Parse { .. })
    ));
}

#[test]
fn an_mcp_server_reads_as_written_and_lists_its_folders_absolute_or_under_home() {
    let absolute = if cfg!(windows) {
        "C:/srv/site"
    } else {
        "/srv/site"
    };
    let text = format!(
        r#"
[mcp_servers.github]
command = "github-mcp-server"
args = ["stdio"]
env = {{ GITHUB_TOKEN = "${{GITHUB_TOKEN}}" }}
enabled_tools = ["search"]
folders = ["~/dev/shop", "{absolute}"]
"#
    );
    let config = load_text(&text, None).unwrap().unwrap();
    let server = &config.mcp_servers["github"];
    let Transport::Stdio {
        command, args, env, ..
    } = &server.transport
    else {
        panic!("{server:?}");
    };
    assert_eq!(command, "github-mcp-server");
    assert_eq!(args, &["stdio"]);
    assert_eq!(env["GITHUB_TOKEN"], "${GITHUB_TOKEN}");
    assert_eq!(
        server.enabled_tools.as_deref(),
        Some(&["search".to_owned()][..])
    );
    assert_eq!(
        server.folders.as_deref(),
        Some(&["~/dev/shop".to_owned(), absolute.to_owned()][..])
    );
    let relative = "[mcp_servers.github]\ncommand = \"x\"\nfolders = [\"dev/shop\"]\n";
    assert_eq!(
        problem(relative).to_string(),
        "MCP server `github`: `dev/shop` in `folders` is neither an absolute path nor under `~/`"
    );
}

#[test]
fn an_mcp_server_at_an_address_takes_https_or_http_to_this_machine_with_its_headers() {
    let text = r#"
[mcp_servers.supabase]
url = "https://mcp.supabase.com/mcp?project_ref=abc"
bearer_token_env_var = "SUPABASE_ACCESS_TOKEN"
http_headers = { X-Gitlab-Enabled-Mcp-Server-Toolsets = "issues" }
env_http_headers = { Authorization = "ATLASSIAN_BASIC" }
"#;
    let config = load_text(text, None).unwrap().unwrap();
    let Transport::Http(server) = &config.mcp_servers["supabase"].transport else {
        panic!("{:?}", config.mcp_servers);
    };
    assert_eq!(
        server.url.as_str(),
        "https://mcp.supabase.com/mcp?project_ref=abc"
    );
    assert_eq!(
        server.bearer_token_env_var.as_deref(),
        Some("SUPABASE_ACCESS_TOKEN")
    );
    assert_eq!(
        server.http_headers["X-Gitlab-Enabled-Mcp-Server-Toolsets"],
        "issues"
    );
    assert_eq!(
        server.variables().collect::<Vec<_>>(),
        ["SUPABASE_ACCESS_TOKEN", "ATLASSIAN_BASIC"]
    );
    let at = |url: &str| format!("[mcp_servers.x]\nurl = \"{url}\"\n");
    for local in [
        "http://127.0.0.1:3845/mcp",
        "http://localhost:3000/mcp",
        "http://[::1]:8080/mcp",
    ] {
        assert!(load_text(&at(local), None).unwrap().is_some(), "{local}");
    }
    assert_eq!(
        problem(&at("http://mcp.example.com/mcp")).to_string(),
        "MCP server `x`: `url` must use https, or http to this machine: `http` to mcp.example.com"
    );
}

#[test]
fn an_mcp_server_is_a_program_or_an_address_with_only_that_ones_keys() {
    for mixed in [
        "command = \"x\"\nurl = \"https://mcp.example/mcp\"",
        "url = \"https://mcp.example/mcp\"\nargs = [\"stdio\"]",
        "command = \"x\"\nbearer_token_env_var = \"TOKEN\"",
        "enabled_tools = [\"search\"]",
    ] {
        assert_eq!(
            problem(&format!("[mcp_servers.x]\n{mixed}\n")).to_string(),
            "MCP server `x`: give either `command`, with `args`, `env` and `cwd`, or `url`, with its headers",
            "{mixed}"
        );
    }
}

#[test]
fn an_mcp_servers_name_is_letters_digits_hyphens_and_single_underscores_not_ending_in_one() {
    let server = |name: &str| format!("[mcp_servers.\"{name}\"]\ncommand = \"x\"\n");
    assert!(load_text(&server("my_git-hub2"), None).unwrap().is_some());
    // `github__search` would own `mcp__github__search`, the rule for
    // `github`'s tool `search`.
    for name in ["my.server", "github__search", "github_"] {
        assert_eq!(
            problem(&server(name)).to_string(),
            format!(
                "MCP server `{name}`: a name uses only letters, digits, `-` and `_`, has no `__` and doesn't end in `_`"
            ),
        );
    }
}

#[test]
fn the_theme_and_its_colours_are_read_and_a_colour_that_isnt_rrggbb_is_named() {
    let config = load_text(
        "theme = \"dark\"\n[colors]\nneeds_you = \"#ff8000\"\n",
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(config.theme, Theme::Dark);
    assert_eq!(
        config.colors,
        Overrides::from([(Role::NeedsYou, Rgb::parse("#ff8000").unwrap())])
    );
    assert_eq!(
        problem("[colors]\nfailed = \"red\"\n").to_string(),
        "`[colors]`: `red` isn't a colour written as #rrggbb"
    );
    assert!(load_text("[colors]\nbackground = \"#000000\"\n", None).is_err());
    assert!(load_text("theme = \"solarized\"\n", None).is_err());
}

#[test]
fn the_judge_is_a_role_beside_the_others() {
    let config = load_text("[roles]\njudge = \"openrouter/vendor/small\"\n", None)
        .unwrap()
        .unwrap();
    assert_eq!(
        config.roles.judge.unwrap().to_string(),
        "openrouter/vendor/small"
    );
}

#[test]
fn max_agents_is_six_unless_the_file_sets_one_to_twenty() {
    assert_eq!(load_text("", None).unwrap().unwrap().max_agents.get(), 6);
    let three = load_text("max_agents = 3\n", None).unwrap().unwrap();
    assert_eq!(three.max_agents.get(), 3);
    for refused in ["max_agents = 0\n", "max_agents = 21\n"] {
        assert!(
            matches!(
                load_text(refused, None),
                Err(ConfigError::Invalid {
                    problem: Problem::MaxAgents(_),
                    ..
                })
            ),
            "{refused}"
        );
    }
}

#[test]
fn hooks_are_read_in_codexs_shape_with_their_matcher_and_timeout() {
    let text = "[[hooks.PostToolUse]]\nmatcher = \"Edit|Write\"\n[[hooks.PostToolUse.hooks]]\ntype = \"command\"\ncommand = \"cargo fmt\"\ntimeout = 30\n\n[[hooks.PostToolUse.hooks]]\ntype = \"prompt\"\nprompt = \"Is this safe?\"\n";
    let config = load_text(text, None).unwrap().unwrap();
    let hooks = &config.hooks.post_tool_use;
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].command, "cargo fmt");
    assert_eq!(hooks[0].timeout, Duration::from_secs(30));
    assert!(hooks[0].matcher.as_ref().unwrap().is_match("Write"));
    assert_eq!(config.hooks_unsupported, ["PostToolUse: prompt"]);
    let bad = "[[hooks.PreToolUse]]\nmatcher = \"(\"\n";
    assert!(
        problem(bad)
            .to_string()
            .starts_with("hook matcher `(` isn't a regular expression")
    );
}
