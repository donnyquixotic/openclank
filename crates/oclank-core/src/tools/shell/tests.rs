use super::*;

fn args(value: Value) -> JsonObject {
    let Value::Object(fields) = value else {
        panic!("fixture arguments must be an object");
    };
    fields
}

#[test]
fn validated_words_retain_literal_bytes_and_timeout_defaults() {
    let original = args(json!({"argv":["tool", "", "a b", "|", "$HOME", ";", "é"]}));
    let call = ShellCall::validate(&original).unwrap();
    assert_eq!(call.argv(), ["tool", "", "a b", "|", "$HOME", ";", "é"]);
    assert_eq!(call.timeout(), Duration::from_secs(300));
    assert_eq!(
        original,
        args(json!({"argv":["tool", "", "a b", "|", "$HOME", ";", "é"]}))
    );
    for seconds in [1, 3600] {
        let call =
            ShellCall::validate(&args(json!({"argv":["tool"],"timeout_s":seconds}))).unwrap();
        assert_eq!(call.timeout(), Duration::from_secs(seconds));
    }
}

#[test]
fn argv_limits_count_combined_utf8_bytes_and_allow_empty_tail_words() {
    let mut words = vec![String::new(); 256];
    words[0] = "tool".into();
    assert!(ShellCall::validate(&args(json!({"argv":words}))).is_ok());
    words.push(String::new());
    assert!(ShellCall::validate(&args(json!({"argv":words}))).is_err());
    assert!(ShellCall::validate(&args(json!({"argv":["é".repeat(4096)]}))).is_ok());
    assert!(ShellCall::validate(&args(json!({"argv":["é".repeat(4096), "x"]}))).is_err());
    assert!(ShellCall::validate(&args(json!({"argv":["t", "x".repeat(8191)]}))).is_ok());
    assert!(ShellCall::validate(&args(json!({"argv":["t", "x".repeat(8192)]}))).is_err());
}

#[test]
fn invalid_shapes_nul_fields_and_noninteger_or_unbounded_timeouts_are_refused() {
    for value in [
        json!({}),
        json!({"argv":[]}),
        json!({"argv":[""]}),
        json!({"argv":[1]}),
        json!({"argv":null}),
        json!({"argv":"tool"}),
        json!({"argv":["tool", null]}),
        json!({"argv":["to\u{0}ol"]}),
        json!({"argv":["tool", "\u{0}"]}),
        json!({"argv":["tool"],"script":"text"}),
        json!({"argv":["tool"],"cwd":"elsewhere"}),
        json!({"argv":["tool"],"env":{}}),
        json!({"argv":["tool"],"stdin":"input"}),
    ] {
        assert!(matches!(
            ShellCall::validate(&args(value)),
            Err(InvalidArguments)
        ));
    }
    for timeout in [
        json!(0),
        json!(3601),
        json!(-1),
        json!(1.0),
        json!(null),
        json!("300"),
        json!(u64::MAX),
    ] {
        assert!(ShellCall::validate(&args(json!({"argv":["tool"],"timeout_s":timeout}))).is_err());
    }
}

#[test]
fn private_definition_declares_the_validators_word_and_timeout_bounds() {
    let spec = ShellCall::spec();
    assert_eq!(spec.name, "shell");
    assert_eq!(spec.parameters["required"], json!(["argv"]));
    assert_eq!(spec.parameters["additionalProperties"], false);
    let properties = spec.parameters["properties"].as_object().unwrap();
    assert_eq!(properties.len(), 2);
    assert_eq!(properties["argv"]["minItems"], 1);
    assert_eq!(properties["argv"]["maxItems"], 256);
    assert_eq!(properties["timeout_s"]["minimum"], 1);
    assert_eq!(properties["timeout_s"]["maximum"], 3600);
}
