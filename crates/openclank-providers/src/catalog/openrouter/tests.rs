use serde_json::json;

use super::*;

#[test]
fn a_price_per_token_moves_six_places_without_losing_a_digit() {
    for (per_token, expected) in [
        ("0.000002", "2"),
        ("0.0000001", "0.1"),
        ("0.0000025", "2.5"),
        ("0.00000000012", "0.00012"),
        ("0", "0"),
        ("3", "3000000"),
        ("0.000001234567891", "1.234567891"),
    ] {
        assert_eq!(
            per_million(per_token),
            Some(expected.parse().unwrap()),
            "{per_token}"
        );
    }
    for invalid in ["-1", "", "1e-6", "0.0000000000000001", ".5", "x"] {
        assert_eq!(per_million(invalid), None, "{invalid}");
    }
}

#[test]
fn a_listed_model_becomes_an_entry_on_openrouter() {
    let listing = json!({"data": [
        {
            "id": "anthropic/claude-sonnet-5.5",
            "name": "Anthropic: Claude Sonnet 5.5",
            "context_length": 1_000_000,
            "architecture": {"input_modalities": ["text", "image"]},
            "pricing": {"prompt": "0.000002", "completion": "0.00001",
                        "input_cache_read": "0.0000001", "input_cache_write": "0.0000025"},
            "top_provider": {"max_completion_tokens": 128_000},
            "supported_parameters": ["tools", "reasoning"],
            "hugging_face_id": null
        },
        {
            "id": "vendor/open-model",
            "name": "Open model",
            "context_length": 32_768,
            "pricing": {"prompt": "-1", "completion": "-1"},
            "top_provider": {"max_completion_tokens": null},
            "hugging_face_id": "vendor/open-model"
        },
        {"id": "vendor/no-window", "name": "No window"},
        {"id": "", "name": "No id", "context_length": 10}
    ]});
    let entries = entries(&listing.to_string()).unwrap();
    let [claude, open] = &entries[..] else {
        panic!("expected two entries, got {entries:?}");
    };
    assert_eq!(
        claude.model.to_string(),
        "openrouter/anthropic/claude-sonnet-5.5"
    );
    assert_eq!(claude.name, "Anthropic: Claude Sonnet 5.5");
    assert_eq!((claude.context, claude.max_output), (1_000_000, 128_000));
    assert_eq!(
        claude.prices,
        Some(Prices {
            input: "2".parse().unwrap(),
            output: "10".parse().unwrap(),
            cache_read: Some("0.1".parse().unwrap()),
            cache_write: Some("2.5".parse().unwrap()),
            tiers: Vec::new(),
        })
    );
    assert!(claude.images && claude.tools && !claude.open_weight);
    assert_eq!(claude.reasoning, Reasoning::Effort);
    // A price that depends on routing is no price, and the window is the cap.
    assert_eq!(open.prices, None);
    assert_eq!(open.max_output, 32_768);
    assert!(open.open_weight && !open.tools && !open.images);
    assert_eq!(open.reasoning, Reasoning::None);
}

#[test]
fn a_listing_that_is_not_the_apis_json_is_refused() {
    for listing in ["", "[]", "{\"data\": 3}", "<html>"] {
        assert!(
            matches!(entries(listing), Err(CatalogError::Refresh(_))),
            "{listing}"
        );
    }
}

#[test]
fn a_price_override_for_a_larger_prompt_is_a_tier_and_one_by_time_is_passed_over() {
    let listing = json!({"data": [{
        "id": "openai/gpt-6.1-sol",
        "name": "OpenAI: GPT-6.1 Sol",
        "context_length": 1_050_000,
        "pricing": {"prompt": "0.000002", "completion": "0.00001", "overrides": [
            {"min_prompt_tokens": 272_000, "prompt": "0.000004", "completion": "0.000015",
             "input_cache_read": "0.0000002"},
            {"utc_start": "00:00", "utc_end": "08:00", "prompt": "0.000001", "completion": "0.000005"}
        ]}
    }]});
    let entries = entries(&listing.to_string()).unwrap();
    let prices = entries[0].prices.as_ref().unwrap();
    assert_eq!(
        prices.tiers,
        [Tier {
            above: 271_999,
            prices: Prices {
                input: "4".parse().unwrap(),
                output: "15".parse().unwrap(),
                cache_read: Some("0.2".parse().unwrap()),
                cache_write: None,
                tiers: Vec::new(),
            },
        }]
    );
}
