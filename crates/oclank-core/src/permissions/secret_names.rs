//! The built-in secret names the file tools exclude and command screening
//! treats as secret. Matching native component bytes avoids a lossy
//! conversion that could hide an excluded spelling.

use std::path::{Component, Path};

const EXACT_NAMES: &[&[u8]] = &[b".env", b".netrc", b".pgpass", b".ssh", b".aws"];

const NAME_PREFIXES: &[&[u8]] = &[b"id_rsa", b"id_ecdsa", b"id_ed25519"];

const NAME_SUFFIXES: &[&[u8]] = &[b".pem", b".key"];

/// Endings that mark a `.env.*` file as a shareable example.
const EXAMPLE_SUFFIXES: &[&[u8]] = &[b".example", b".sample", b".template"];

/// Whether any component of `path` is a built-in secret name. A directory
/// name such as `.ssh` covers everything beneath it.
#[must_use]
pub fn matches_builtin_secret_name(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => matches_builtin_secret_component(name.as_encoded_bytes()),
        Component::Prefix(_) | Component::RootDir | Component::CurDir | Component::ParentDir => {
            false
        }
    })
}

/// Whether one complete component is a built-in secret name, folding ASCII
/// case only.
#[must_use]
pub fn matches_builtin_secret_component(name: &[u8]) -> bool {
    EXACT_NAMES
        .iter()
        .any(|exact| name.eq_ignore_ascii_case(exact))
        || (starts_with(name, b".env.")
            && !EXAMPLE_SUFFIXES
                .iter()
                .any(|suffix| ends_with(name, suffix)))
        || NAME_PREFIXES.iter().any(|prefix| starts_with(name, prefix))
        || NAME_SUFFIXES.iter().any(|suffix| ends_with(name, suffix))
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
