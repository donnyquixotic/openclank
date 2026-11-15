//! Both offered forms preserve source bytes while the request shape enforces mutual exclusion.

use super::*;

#[test]
fn live_definition_accepts_exactly_one_form_with_existing_bounds() {
    let spec = ShellInput::spec();
    assert_eq!(spec.parameters["additionalProperties"], false);
    assert_eq!(
        spec.parameters["oneOf"],
        json!([{"required":["argv"]},{"required":["script"]}])
    );
    assert!(spec.parameters.get("required").is_none());
    assert_eq!(spec.parameters["properties"]["argv"]["maxItems"], 256);
    assert_eq!(spec.parameters["properties"]["script"]["maxLength"], 8192);
    for value in [
        json!({}),
        json!({"argv":["true"],"script":"true"}),
        json!({"script":""}),
        json!({"script":null}),
        json!({"script":1}),
        json!({"script":"a\0b"}),
        json!({"script":"x".repeat(8193)}),
        json!({"script":"true","cwd":"/"}),
        json!({"script":"true","timeout_s":0}),
        json!({"script":"true","timeout_s":1.0}),
    ] {
        assert!(ShellInput::validate(&serde_json::from_value(value).unwrap()).is_err());
    }
    let source = " /bin/printf '%s' 'a b';\n";
    let input =
        ShellInput::validate(&serde_json::from_value(json!({"script":source})).unwrap()).unwrap();
    assert_eq!(
        input,
        ShellInput::Script {
            source: source.into(),
            timeout_s: 300
        }
    );
    assert_eq!(input.timeout(), Duration::from_secs(300));
    assert!(matches!(
        ShellInput::validate(&serde_json::from_value(json!({"argv":["true"]})).unwrap()),
        Ok(ShellInput::Argv(_))
    ));
}
