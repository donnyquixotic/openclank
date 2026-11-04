//! Source screening is atomic and set operations use exact canonical entries.

use super::*;
use crate::permissions::SecretPatternError;
use crate::redact::Redactor;

fn source(entries: &[&str]) -> SecretExclusions {
    SecretExclusions::from_source(entries.iter().copied(), &Redactor::new()).unwrap()
}

fn spellings(set: &SecretExclusions) -> Vec<&str> {
    set.as_slice().iter().map(SecretPattern::as_str).collect()
}

#[test]
fn source_entries_normalize_and_deduplicate_only_after_every_entry_is_validated() {
    assert_eq!(
        spellings(&source(&["PRIVATE/**", "*.PEM", "private/**"])),
        ["*.pem", "private/**"]
    );
    assert_eq!(source(&[]), SecretExclusions::default());
    let long = "é".repeat(2048) + "x";
    for (bad, expected) in [
        ("a/***", SecretPatternError::AdjacentStars),
        ("../private", SecretPatternError::InvalidComponent),
        (long.as_str(), SecretPatternError::TooLong),
    ] {
        let error =
            SecretExclusions::from_source(["private/**", bad], &Redactor::new()).unwrap_err();
        assert_eq!(
            error,
            SecretExclusionSourceError::Invalid {
                index: 1,
                source: expected
            }
        );
        assert!(!error.to_string().contains(bad));
    }
}

#[test]
fn credentials_in_supplied_or_normalized_text_cannot_hide_in_duplicates() {
    let mut supplied = Redactor::new();
    supplied.add_known_value("SOURCE-CANARY-VALUE").unwrap();
    assert!(!supplied.finds_credential("source-canary-value"));
    let error =
        SecretExclusions::from_source(["source-canary-value", "SOURCE-CANARY-VALUE"], &supplied)
            .unwrap_err();
    assert_eq!(error, SecretExclusionSourceError::Credential { index: 1 });
    assert!(!format!("{error:?} {error}").contains("CANARY"));
    let mut normalized = Redactor::new();
    normalized.add_known_value("source-canary-value").unwrap();
    assert!(!normalized.finds_credential("SOURCE-CANARY-VALUE"));
    assert_eq!(
        SecretExclusions::from_source(["SOURCE-CANARY-VALUE"], &normalized),
        Err(SecretExclusionSourceError::Credential { index: 0 })
    );
    let token = format!("{}{}", "sk-", "a".repeat(32));
    assert_eq!(
        SecretExclusions::from_source([token.as_str()], &Redactor::new()),
        Err(SecretExclusionSourceError::Credential { index: 0 })
    );
}

#[test]
fn unions_retain_restrictions_and_differences_do_not_infer_glob_coverage() {
    let durable = source(&["private/**", "*.pem"]);
    let candidate = source(&["**", "z", "PRIVATE/**"]);
    let held = durable.union(&candidate);
    assert_eq!(spellings(&held), ["**", "*.pem", "private/**", "z"]);
    assert_eq!(spellings(&durable.difference(&candidate)), ["*.pem"]);
    assert_eq!(durable.difference(&source(&["**"])), durable);
    assert_eq!(durable.union(&durable), durable);
    assert_eq!(durable.union(&SecretExclusions::default()), durable);
    assert_eq!(durable.difference(&durable), SecretExclusions::default());
    assert_eq!(durable.difference(&SecretExclusions::default()), durable);
    assert_eq!(spellings(&durable), ["*.pem", "private/**"]);
    assert_eq!(
        serde_json::from_str::<SecretExclusions>(&serde_json::to_string(&held).unwrap()).unwrap(),
        held
    );
}

#[test]
fn sources_are_independently_validated_before_union_and_history_is_not_a_source() {
    let global = source(&["private/**", "*.pem"]);
    let repository = source(&["local/**", "PRIVATE/**"]);
    assert_eq!(
        spellings(&global.union(&repository)),
        ["*.pem", "local/**", "private/**"]
    );
    let mut redactor = Redactor::new();
    redactor.add_known_value("private-canary-value").unwrap();
    let history: SecretExclusions = serde_json::from_str("[\"private-canary-value\"]").unwrap();
    assert_eq!(spellings(&history), ["private-canary-value"]);
    assert!(
        SecretExclusions::from_source(
            history.as_slice().iter().map(SecretPattern::as_str),
            &redactor
        )
        .is_err()
    );
    assert_eq!(spellings(&global), ["*.pem", "private/**"]);
}
