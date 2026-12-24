use super::*;
use openclank_core::provider::MAX_MODEL_ID_BYTES;

const PRESET: &str = r#"
[[presets]]
id = "gateway"
name = "A gateway"
protocol = "openai_compatible"
base_url = "https://gateway.example/v1"
key = "required"
"#;

fn entry(endpoint: &str, model: &str, extra: &str) -> String {
    format!(
        r#"
[[models]]
endpoint = "{endpoint}"
model = "{model}"
name = "{model}"
context = 1000
max_output = 100
prices = {{ input = "1", output = "2" }}
images = false
tools = true
reasoning = "none"
{extra}
"#
    )
}

fn model(endpoint: &str, model: &str) -> ModelRef {
    ModelRef {
        endpoint: endpoint.parse::<EndpointId>().unwrap(),
        model: model.parse::<ModelId>().unwrap(),
    }
}

#[test]
fn the_seed_is_consistent() {
    let catalog = Catalog::seed().unwrap();
    assert_ne!(catalog.presets(), []);
    for preset in catalog.presets() {
        let id = preset.id.as_str();
        let shortlist: Vec<_> = catalog.shortlist(&preset.id).collect();
        if !shortlist.is_empty() {
            let recommended = shortlist.iter().filter(|entry| entry.recommended).count();
            assert_eq!(recommended, 1, "`{id}` must mark one model");
        }
        for entry in shortlist {
            assert!(
                entry.prices.is_some(),
                "`{}` is unpriced",
                entry.model.model.as_str()
            );
            assert!(entry.max_output > 0 && entry.context > 0);
        }
    }
}

#[test]
fn local_presets_alone_confirm_their_url_and_need_no_key() {
    let catalog = Catalog::seed().unwrap();
    for preset in catalog.presets() {
        assert_eq!(preset.confirm_base_url, preset.key == KeyNeed::Optional);
        let https = preset
            .base_url
            .as_deref()
            .is_none_or(|url| url.starts_with("https://"));
        assert!(
            https || preset.confirm_base_url,
            "`{}` is plaintext",
            preset.id.as_str()
        );
    }
}

#[test]
fn entries_are_found_by_endpoint_and_model() {
    let text = format!(
        "{PRESET}{}{}",
        entry("gateway", "a", "recommended = true"),
        entry("gateway", "b", "")
    );
    let catalog = Catalog::parse(&text).unwrap();
    let preset = catalog
        .preset(&"gateway".parse::<EndpointId>().unwrap())
        .unwrap();
    assert_eq!(preset.key, KeyNeed::Required);
    assert_eq!(preset.dialect, Dialect::default());
    let names: Vec<_> = catalog
        .shortlist(&preset.id)
        .map(|entry| entry.model.model.as_str())
        .collect();
    assert_eq!(names, ["a", "b"]);
    assert!(catalog.entry(&model("gateway", "a")).unwrap().recommended);
    assert!(catalog.entry(&model("gateway", "c")).is_none());
    assert!(catalog.entry(&model("other", "a")).is_none());
    assert_eq!(
        catalog
            .shortlist(&"other".parse::<EndpointId>().unwrap())
            .count(),
        0
    );
}

#[test]
fn prices_are_exact_and_cache_prices_optional() {
    let text = format!(
        "{PRESET}{}",
        entry("gateway", "a", "").replace(
            r#"input = "1", output = "2""#,
            r#"input = "0.045", output = "2", cache_read = "0.012""#
        )
    );
    let catalog = Catalog::parse(&text).unwrap();
    let prices = catalog
        .entry(&model("gateway", "a"))
        .unwrap()
        .prices
        .clone()
        .unwrap();
    assert_eq!(prices.input, "0.045".parse().unwrap());
    assert_eq!(prices.cache_read, Some("0.012".parse().unwrap()));
    assert_eq!(prices.cache_write, None);
}

#[test]
fn an_entry_without_prices_is_unpriced() {
    let text = format!(
        "{PRESET}{}",
        entry("gateway", "a", "").replace("prices = { input = \"1\", output = \"2\" }\n", "")
    );
    let catalog = Catalog::parse(&text).unwrap();
    assert_eq!(catalog.entry(&model("gateway", "a")).unwrap().prices, None);
}

#[test]
fn capabilities_come_from_the_entry() {
    let text = format!(
        "{PRESET}{}{}",
        entry("gateway", "plain", ""),
        entry("gateway", "cached", "")
            .replace(r#"output = "2""#, r#"output = "2", cache_read = "0.1""#)
            .replace("images = false", "images = true")
            .replace(r#"reasoning = "none""#, r#"reasoning = "effort""#)
    );
    let catalog = Catalog::parse(&text).unwrap();
    let plain = catalog.entry(&model("gateway", "plain")).unwrap();
    assert_eq!(
        plain.capabilities(),
        Capabilities {
            tools: true,
            images: false,
            reasoning: Reasoning::None,
            cache: Cache::None,
            max_context: 1000,
            max_output: 100,
        }
    );
    let cached = catalog
        .entry(&model("gateway", "cached"))
        .unwrap()
        .capabilities();
    assert_eq!(cached.cache, Cache::Automatic);
    assert!(cached.images);
    assert_eq!(cached.reasoning, Reasoning::Effort);
}

#[test]
fn inconsistent_catalogs_are_refused() {
    let twice = format!("{PRESET}{PRESET}");
    assert!(matches!(
        Catalog::parse(&twice),
        Err(CatalogError::DuplicatePreset(id)) if id.as_str() == "gateway"
    ));
    let duplicate = format!(
        "{PRESET}{}{}",
        entry("gateway", "a", ""),
        entry("gateway", "a", "")
    );
    assert!(matches!(
        Catalog::parse(&duplicate),
        Err(CatalogError::DuplicateModel(key)) if key == model("gateway", "a")
    ));
    let unknown = format!("{PRESET}{}", entry("elsewhere", "a", ""));
    assert!(matches!(
        Catalog::parse(&unknown),
        Err(CatalogError::UnknownEndpoint(key)) if key == model("elsewhere", "a")
    ));
    let recommended = format!(
        "{PRESET}{}{}",
        entry("gateway", "a", "recommended = true"),
        entry("gateway", "b", "recommended = true")
    );
    assert!(matches!(
        Catalog::parse(&recommended),
        Err(CatalogError::Recommended(id)) if id.as_str() == "gateway"
    ));
}

#[test]
fn a_negative_price_is_refused() {
    for prices in [
        r#"input = "-1", output = "2""#,
        r#"input = "1", output = "-2""#,
        r#"input = "1", output = "2", cache_read = "-0.1""#,
        r#"input = "1", output = "2", cache_write = "-0.1""#,
    ] {
        let text = format!(
            "{PRESET}{}",
            entry("gateway", "a", "").replace(r#"input = "1", output = "2""#, prices)
        );
        assert!(
            matches!(Catalog::parse(&text), Err(CatalogError::NegativePrice(_))),
            "{prices}"
        );
    }
}

#[test]
fn malformed_data_does_not_parse() {
    for bad in [
        format!("{PRESET}\nsurprise = 1\n"),
        format!("{PRESET}{}", entry("gateway", "a", "colour = \"red\"")),
        format!(
            "{PRESET}{}",
            entry("gateway", "a", "").replace(r#""1""#, r#""0.0000000001""#)
        ),
        format!(
            "{PRESET}{}",
            entry("gateway", "a", "").replace(r#""none""#, r#""loud""#)
        ),
        PRESET.replace("required", "maybe"),
        PRESET.replace("openai_compatible", "carrier_pigeon"),
        format!("{PRESET}dialect = {{ app_magic = true }}\n"),
    ] {
        assert!(
            matches!(Catalog::parse(&bad), Err(CatalogError::Parse { .. })),
            "{bad}"
        );
    }
}

#[test]
fn an_entry_needs_only_its_endpoint_and_model_and_assumes_the_rest() {
    let text = format!("{PRESET}[[models]]\nendpoint = \"gateway\"\nmodel = \"vendor/new\"\n");
    let catalog = Catalog::parse(&text).unwrap();
    let new = model("gateway", "vendor/new");
    assert_eq!(
        catalog.entry(&new),
        Some(&CatalogEntry::assumed(new.clone()))
    );
    let assumed = CatalogEntry::assumed(new);
    assert_eq!(assumed.name, "vendor/new");
    assert_eq!((assumed.context, assumed.max_output), (32_768, 8_192));
    assert_eq!(assumed.prices, None);
    assert!(assumed.tools && !assumed.images);
    assert_eq!(assumed.reasoning, Reasoning::None);
}

#[test]
fn the_documented_entry_for_a_local_model_parses() {
    let text = format!(
        "{}{}",
        PRESET.replace("gateway", "local"),
        r#"
[[models]]
endpoint = "local"
model = "qwen3-coder"
name = "Qwen3 Coder"
context = 131072
max_output = 32768
prices = { input = "0", output = "0" }
tools = true
"#
    );
    let catalog = Catalog::parse(&text).unwrap();
    let entry = catalog.entry(&model("local", "qwen3-coder")).unwrap();
    assert_eq!((entry.context, entry.max_output), (131_072, 32_768));
    assert!(!entry.images);
    assert_eq!(entry.reasoning, Reasoning::None);
}

#[test]
fn user_entries_replace_the_seed_and_extend_it() {
    let text = format!(
        "{PRESET}{}{}",
        entry("gateway", "a", "recommended = true"),
        entry("gateway", "b", "")
    );
    let catalog = Catalog::parse(&text).unwrap();
    let user = Catalog::parse(&format!(
        "{PRESET}{}{}",
        entry("gateway", "b", "").replace("context = 1000", "context = 5"),
        entry("gateway", "c", "")
    ))
    .unwrap();
    let merged = catalog.with_entries(user.models);
    let names: Vec<_> = merged
        .shortlist(&"gateway".parse::<EndpointId>().unwrap())
        .map(|entry| (entry.model.model.as_str(), entry.context))
        .collect();
    assert_eq!(names, [("a", 1000), ("b", 5), ("c", 1000)]);
}

#[test]
fn a_model_name_past_the_bound_does_not_parse() {
    let longest = "m".repeat(MAX_MODEL_ID_BYTES);
    let text = format!("{PRESET}{}", entry("gateway", &longest, ""));
    assert!(Catalog::parse(&text).is_ok());
    for name in [String::new(), "m".repeat(MAX_MODEL_ID_BYTES + 1)] {
        let text = format!("{PRESET}{}", entry("gateway", &name, ""));
        let Err(error) = Catalog::parse(&text) else {
            panic!("a name of {} bytes was accepted", name.len());
        };
        let said = format!("a model name is {} bytes", name.len());
        assert!(
            matches!(&error, CatalogError::Parse { .. }) && error.to_string().contains(&said),
            "{error}"
        );
        assert!(!error.to_string().contains(&"m".repeat(16)), "{error}");
    }
}

#[test]
fn the_seed_asks_openrouter_to_cache_claude_and_leaves_openai_to_cache_itself() {
    let catalog = Catalog::seed().unwrap();
    let cache = |endpoint: &str, name: &str| {
        catalog
            .entry(&model(endpoint, name))
            .unwrap()
            .capabilities()
            .cache
    };
    for claude in [
        "anthropic/claude-sonnet-5.6",
        "anthropic/claude-sonnet-5.5",
        "anthropic/claude-opus-5.6",
        "anthropic/claude-opus-5.5",
        "anthropic/claude-haiku-5.5",
        "anthropic/claude-sonnet-4.6",
    ] {
        assert_eq!(cache("openrouter", claude), Cache::Requested, "{claude}");
    }
    for gpt in [
        "openai/gpt-6.2-sol",
        "openai/gpt-6.1-sol",
        "openai/gpt-6.3-astra",
    ] {
        assert_eq!(cache("openrouter", gpt), Cache::Automatic, "{gpt}");
    }
}

#[test]
fn the_snapshot_fills_in_what_the_shortlist_leaves_out() {
    let catalog = Catalog::seed().unwrap();
    for preset in ["anthropic", "openai", "openrouter"] {
        let endpoint = preset.parse::<EndpointId>().unwrap();
        let known = catalog
            .models
            .iter()
            .filter(|entry| entry.model.endpoint == endpoint)
            .count();
        let listed = catalog.shortlist(&endpoint).count();
        assert!(
            known > listed && listed > 0,
            "{preset}: {known} known, {listed} listed"
        );
    }
    // A model only the snapshot has is known, unlisted and checked like
    // any other.
    let only_snapshot = model("anthropic", "claude-opus-5");
    assert!(catalog.entry(&only_snapshot).is_some());
    assert!(!catalog.listed.contains(&only_snapshot));
    for entry in &catalog.models {
        entry.check().unwrap();
        assert!(catalog.preset(&entry.model.endpoint).is_some());
    }
    // The shortlist wins: it recommends OpenRouter's Sonnet.
    let sonnet = catalog
        .entry(&model("openrouter", "anthropic/claude-sonnet-5.6"))
        .unwrap();
    assert!(sonnet.recommended && sonnet.cache_requested);
    let keys: BTreeSet<_> = catalog.models.iter().map(|entry| &entry.model).collect();
    assert_eq!(keys.len(), catalog.models.len(), "a model is held twice");
}

#[test]
fn the_seeds_models_take_their_prices_from_the_snapshot() {
    let catalog = Catalog::seed().unwrap();
    let snapshot: Vec<CatalogEntry> = SNAPSHOT
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for listed in &catalog.listed {
        let held = catalog.entry(listed).unwrap();
        let shipped = snapshot.iter().find(|entry| &entry.model == listed);
        assert_eq!(
            Some(&held.prices),
            shipped.map(|entry| &entry.prices),
            "{listed}"
        );
        assert!(held.prices.is_some(), "{listed} has a price");
    }
    let carbon = catalog.entry(&model("google", "gemini-4-carbon")).unwrap();
    assert_eq!(carbon.max_output, 65536, "the seed's limit");
}

#[test]
fn a_refresh_asks_openrouter_to_cache_the_claude_it_learns_and_nothing_else() {
    let listing = r#"{"data": [
        {"id": "anthropic/claude-brand-new", "name": "Claude", "context_length": 8192,
         "pricing": {"prompt": "0.000003", "completion": "0.000015",
                     "input_cache_read": "0.0000003"}},
        {"id": "openai/brand-new", "name": "GPT", "context_length": 8192,
         "pricing": {"prompt": "0.000003", "completion": "0.000015",
                     "input_cache_read": "0.0000003"}}
    ]}"#;
    let catalog = Catalog::seed().unwrap().with_openrouter(listing).unwrap();
    let cache = |name: &str| {
        catalog
            .entry(&model("openrouter", name))
            .unwrap()
            .capabilities()
            .cache
    };
    assert_eq!(cache("anthropic/claude-brand-new"), Cache::Requested);
    assert_eq!(cache("openai/brand-new"), Cache::Automatic);
}

#[test]
fn a_refresh_updates_what_the_listing_knows_and_keeps_what_only_the_seed_does() {
    let listing = r#"{"data": [
        {"id": "anthropic/claude-sonnet-5.6", "name": "Anthropic: Claude Sonnet 5.6",
         "context_length": 2000000,
         "pricing": {"prompt": "0.000003", "completion": "0.000015"},
         "supported_parameters": ["tools"]},
        {"id": "vendor/brand-new", "name": "Brand new", "context_length": 8192,
         "pricing": {"prompt": "0", "completion": "0"}}
    ]}"#;
    let catalog = Catalog::seed().unwrap().with_openrouter(listing).unwrap();
    let sonnet = catalog
        .entry(&model("openrouter", "anthropic/claude-sonnet-5.6"))
        .unwrap();
    assert_eq!(sonnet.context, 2_000_000);
    assert_eq!(sonnet.prices.as_ref().unwrap().input, "3".parse().unwrap());
    assert_eq!(sonnet.reasoning, Reasoning::None);
    assert_eq!(sonnet.name, "Claude Sonnet 5.6");
    assert!(sonnet.recommended && sonnet.cache_requested);
    let new = model("openrouter", "vendor/brand-new");
    assert_eq!(catalog.entry(&new).unwrap().context, 8192);
    let openrouter = "openrouter".parse::<EndpointId>().unwrap();
    assert!(
        catalog
            .shortlist(&openrouter)
            .all(|entry| entry.model != new)
    );
    // The user's word still wins, and lists the model.
    let user = Catalog::parse(&format!(
        "{}{}",
        PRESET.replace("gateway", "openrouter"),
        entry("openrouter", "vendor/brand-new", "")
    ))
    .unwrap();
    let catalog = catalog.with_entries(user.models);
    assert_eq!(catalog.entry(&new).unwrap().context, 1000);
    assert!(
        catalog
            .shortlist(&openrouter)
            .any(|entry| entry.model == new)
    );
    assert!(matches!(
        Catalog::seed().unwrap().with_openrouter("not json"),
        Err(CatalogError::Refresh(_))
    ));
}
