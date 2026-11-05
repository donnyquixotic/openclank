use super::*;
use crate::permissions::{ProtectedLocation, SourceEnvelope};
use crate::redact::Redactor;
use std::error::Error;

const KINDS: [SourceKind; 4] = [
    SourceKind::Global,
    SourceKind::Repository,
    SourceKind::Baseline,
    SourceKind::Project,
];

fn source(kind: SourceKind, body: &str) -> ScreenedSource {
    SourceEnvelope::parse(kind, Some(format!("version=1\n{body}").as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&Redactor::new())
        .unwrap()
}

#[test]
fn source_protected_compilation_accepts_empty_defaults_for_every_source_family() {
    for kind in KINDS {
        for body in ["", "protected_paths=[]"] {
            assert!(
                source(kind, body)
                    .compile_protected_paths()
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[test]
fn source_protected_compilation_preserves_exact_order_duplicates_and_distinct_spellings() {
    for kind in KINDS {
        let source = source(
            kind,
            "protected_paths=['Private','Private/**',' src/*.lock ','Private']",
        );
        let compiled = source.compile_protected_paths().unwrap();
        assert_eq!(
            compiled
                .iter()
                .map(ProtectedPattern::as_str)
                .collect::<Vec<_>>(),
            ["Private", "Private/**", " src/*.lock ", "Private"]
        );
        assert_ne!(compiled[0].as_str(), compiled[1].as_str());
        assert_eq!(source.decoded().kind(), kind);
    }
}

#[test]
fn source_protected_compilation_refuses_each_invalid_entry_with_safe_original_index() {
    for kind in KINDS {
        for text in [
            "../private-canary",
            "/private-canary",
            "~private-canary",
            "a/**b",
            "a/[b]",
            "a\\b",
            "$HOME",
            "C:private-canary",
            "a//b",
        ] {
            let source = source(kind, &format!("protected_paths=['ok','{text}','ok']"));
            let error = source.compile_protected_paths().unwrap_err();
            assert!(
                matches!(error, SourceProtectionError::Pattern { kind: actual, index: 1, .. } if actual == kind)
            );
            assert!(!format!("{error:?} {error}").contains(text));
            assert!(!error.source().unwrap().to_string().contains(text));
        }
    }
}

#[test]
fn source_protected_compilation_retains_byte_matching_and_symbolic_reservation() {
    for kind in KINDS {
        let source = source(kind, "protected_paths=['Private','*.lock','src/*.lock']");
        let compiled = source.compile_protected_paths().unwrap();
        assert_eq!(
            compiled[0].classify(&[b"Private"]).unwrap(),
            ProtectedLocation::Protected
        );
        assert_eq!(
            compiled[0].classify(&[b"private"]).unwrap(),
            ProtectedLocation::Unprotected
        );
        assert_eq!(
            compiled[1].classify(&[b"\xff.lock"]).unwrap(),
            ProtectedLocation::Protected
        );
        assert_eq!(
            compiled[2].classify(&[]).unwrap(),
            ProtectedLocation::Reserved
        );
        assert_eq!(
            compiled[2].classify(&[b"src"]).unwrap(),
            ProtectedLocation::Reserved
        );
        assert_eq!(
            compiled[2].classify(&[b"src", b"build"]).unwrap(),
            ProtectedLocation::Unprotected
        );
    }
}
