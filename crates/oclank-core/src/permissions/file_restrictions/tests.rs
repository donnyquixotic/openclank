use super::*;
use crate::permissions::{SecretExclusions, builtin_policy};
use crate::record::{PermissionMode, SandboxKind, SandboxState};

fn policy() -> Policy {
    builtin_policy(
        PermissionMode::AutoEdit,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}

fn spelling(path: &str) -> Spelling {
    as_role(path, SpellingRole::Created)
}

fn as_role(path: &str, role: SpellingRole) -> Spelling {
    let names = path
        .split('/')
        .map(|name| name.as_bytes().to_vec())
        .collect();
    Spelling::new(names, role).unwrap()
}

fn denial(policy: &Policy, path: &str) -> Option<PolicyDenial> {
    file_denial(policy, &Redactor::new(), &spelling(path))
}

#[test]
fn only_normal_components_make_a_spelling() {
    for bad in [&b""[..], b".", b"..", b"a/b", b"a\0b"] {
        assert_eq!(
            Spelling::new(vec![b"src".to_vec(), bad.to_vec()], SpellingRole::Traversed),
            None
        );
    }
    let names = vec![b"src".to_vec(), vec![0xff, b'x']];
    let spelling = Spelling::new(names.clone(), SpellingRole::Replaced).unwrap();
    assert_eq!(
        (spelling.components(), spelling.role()),
        (&names[..], SpellingRole::Replaced)
    );
}

#[test]
fn the_fixed_families_deny_at_any_depth_and_in_pairs() {
    let policy = policy();
    assert_eq!(denial(&policy, "src/lib.rs"), None);
    for path in [
        ".env",
        "config/.ENV",
        ".ssh/known",
        "keys/a.pem",
        ".kube/config",
    ] {
        assert_eq!(
            denial(&policy, path),
            Some(PolicyDenial::SecretExclusion),
            "{path}"
        );
    }
    assert_eq!(denial(&policy, "kube/config"), None);
}

#[test]
fn configured_exclusions_and_protected_paths_deny_from_the_policy() {
    let mut policy = policy();
    policy.secret_exclusions = Some(SecretExclusions::new(["private/**".parse().unwrap()]));
    policy.protected_paths = vec!["docs/locked".to_owned(), "gen/*.rs".to_owned()];
    assert_eq!(
        denial(&policy, "private/notes.txt"),
        Some(PolicyDenial::SecretExclusion)
    );
    assert_eq!(
        denial(&policy, "docs/locked/inside.md"),
        Some(PolicyDenial::ProtectedPath),
        "descendants of a protected entry are protected"
    );
    assert_eq!(
        denial(&policy, "gen/out.rs"),
        Some(PolicyDenial::ProtectedPath)
    );
    for role in [SpellingRole::Traversed, SpellingRole::Created] {
        assert_eq!(
            file_denial(&policy, &Redactor::new(), &as_role("gen", role)),
            None,
            "a reserved location may be passed through or created ({role:?})"
        );
    }
    assert_eq!(
        file_denial(
            &policy,
            &Redactor::new(),
            &as_role("gen", SpellingRole::Replaced)
        ),
        Some(PolicyDenial::ProtectedPath),
        "replacing a reserved entry could remove protected descendants"
    );
    assert_eq!(
        file_denial(
            &policy,
            &Redactor::new(),
            &as_role("src/x.rs", SpellingRole::Replaced)
        ),
        None,
        "replacing an unreserved file is a content write"
    );
    assert_eq!(denial(&policy, "docs/open.md"), None);
}

#[test]
fn a_protected_pattern_that_does_not_parse_protects_everything() {
    let mut policy = policy();
    policy.protected_paths = vec!["/absolute".to_owned()];
    assert_eq!(
        denial(&policy, "src/lib.rs"),
        Some(PolicyDenial::ProtectedPath)
    );
}

#[test]
fn a_credential_in_a_spelling_wins_over_every_other_restriction() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("canary-1234567890ab").unwrap();
    let excluded = spelling(".env/canary-1234567890ab");
    assert_eq!(
        file_denial(&policy(), &redactor, &excluded),
        Some(PolicyDenial::CredentialInArguments)
    );
    let mut protected = policy();
    protected.protected_paths = vec!["src".to_owned()];
    assert_eq!(
        file_denial(&protected, &redactor, &spelling("src/.env")),
        Some(PolicyDenial::SecretExclusion),
        "an exclusion is named before a protected path"
    );
}
