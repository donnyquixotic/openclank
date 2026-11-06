//! Fixed name families shared by file tools. Matching native component
//! bytes avoids a lossy conversion that could hide an excluded spelling.

use std::path::{Component, Path};

const EXACT_NAMES: &[&[u8]] = &[
    b".env",
    b".netrc",
    b".npmrc",
    b".pypirc",
    b".git-credentials",
    b"credentials",
    b".ssh",
    b".aws",
    b".gnupg",
    b".terraform",
];

const NAME_PREFIXES: &[&[u8]] = &[
    b".env.",
    b"id_rsa",
    b"id_ecdsa",
    b"id_ed25519",
    b"credentials.",
    b"terraform.tfstate",
];

const NAME_SUFFIXES: &[&[u8]] = &[
    b".pem",
    b".key",
    b".p12",
    b".pfx",
    b".jks",
    b".kdbx",
    b".ppk",
    b".secret",
    b".secrets",
];

const DOCUMENT_SUFFIXES: &[&[u8]] = &[b".json", b".yaml", b".yml"];
const SECRET_WORD: &[u8] = b"secrets";

/// Checks fixed secret-name families at every depth, including ancestors.
///
/// Matching is ASCII case-insensitive and preserves non-Unicode component
/// bytes. The caller supplies a lexically normalized path and enforces
/// confinement, configured exclusions and contextual roots such as the data
/// directory and external `.oclank` trees.
#[must_use]
pub fn matches_builtin_secret_name(path: &Path) -> bool {
    let mut previous = None;
    for component in path.components() {
        let name = match component {
            Component::Normal(name) => name.as_encoded_bytes(),
            Component::Prefix(_)
            | Component::RootDir
            | Component::CurDir
            | Component::ParentDir => {
                previous = None;
                continue;
            }
        };
        if matches_builtin_secret_component(name)
            || previous.is_some_and(|parent| matches_builtin_secret_pair(parent, name))
        {
            return true;
        }
        previous = Some(name);
    }
    false
}

/// Checks fixed families on one complete normal native component, folding ASCII only.
#[must_use]
pub fn matches_builtin_secret_component(name: &[u8]) -> bool {
    EXACT_NAMES
        .iter()
        .any(|exact| name.eq_ignore_ascii_case(exact))
        || NAME_PREFIXES.iter().any(|prefix| starts_with(name, prefix))
        || NAME_SUFFIXES.iter().any(|suffix| ends_with(name, suffix))
        || (DOCUMENT_SUFFIXES
            .iter()
            .any(|suffix| ends_with(name, suffix))
            && name
                .windows(SECRET_WORD.len())
                .any(|part| part.eq_ignore_ascii_case(SECRET_WORD)))
}

/// Checks fixed families on two adjacent normal native components, folding ASCII only.
#[must_use]
pub fn matches_builtin_secret_pair(parent: &[u8], name: &[u8]) -> bool {
    (parent.eq_ignore_ascii_case(b".docker") && name.eq_ignore_ascii_case(b"config.json"))
        || (parent.eq_ignore_ascii_case(b".kube") && name.eq_ignore_ascii_case(b"config"))
        || (parent.eq_ignore_ascii_case(b".config") && name.eq_ignore_ascii_case(b"gh"))
        || (parent.eq_ignore_ascii_case(b".cargo") && starts_with(name, b"credentials"))
}

fn starts_with(name: &[u8], prefix: &[u8]) -> bool {
    name.get(..prefix.len())
        .is_some_and(|part| part.eq_ignore_ascii_case(prefix))
}

fn ends_with(name: &[u8], suffix: &[u8]) -> bool {
    name.get(name.len().saturating_sub(suffix.len())..)
        .is_some_and(|part| part.eq_ignore_ascii_case(suffix))
}

#[cfg(test)]
mod tests;
