//! The environment a command gets: yours, unchanged, except OpenClank's
//! own provider keys, its `OCLANK_*` variables and the names `env_exclude`
//! lists in `config.toml`.

use std::collections::BTreeMap;
use std::ffi::OsString;

use oclank_core::record::ContentHash;

/// The variables a command gets, and the hash its intent records.
pub(super) struct Environment {
    variables: BTreeMap<String, String>,
    hash: ContentHash,
}

impl Environment {
    /// `variables` without the names `excluded` lists and the `OCLANK_*`
    /// ones. A variable whose name or value is not UTF-8 is left out, since
    /// the supervisor passes text.
    pub(super) fn new(
        variables: impl IntoIterator<Item = (OsString, OsString)>,
        excluded: &[String],
    ) -> Self {
        let variables: BTreeMap<String, String> = variables
            .into_iter()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .filter(|(name, _)| !name.starts_with("OCLANK_") && !excluded.contains(name))
            .collect();
        let encoded: Vec<u8> = variables
            .iter()
            .flat_map(|(name, value)| [name.as_bytes(), b"=", value.as_bytes(), b"\0"].concat())
            .collect();
        let hash = ContentHash::of(&encoded);
        Self { variables, hash }
    }

    pub(super) const fn variables(&self) -> &BTreeMap<String, String> {
        &self.variables
    }

    pub(super) const fn hash(&self) -> &ContentHash {
        &self.hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn your_environment_passes_except_provider_keys_and_our_own_variables() {
        let environment = Environment::new(
            [
                ("PATH", "/usr/bin"),
                ("SSH_AUTH_SOCK", "/run/agent"),
                ("GITHUB_TOKEN", "ghp-yours"),
                ("OPENROUTER_API_KEY", "sk-or-ours"),
                ("OCLANK_MODEL", "local/x"),
                ("SECRET_EXTRA", "x"),
            ]
            .map(|(name, value)| (name.into(), value.into())),
            &["OPENROUTER_API_KEY".to_owned(), "SECRET_EXTRA".to_owned()],
        );
        let names: Vec<&str> = environment.variables().keys().map(String::as_str).collect();
        assert_eq!(names, ["GITHUB_TOKEN", "PATH", "SSH_AUTH_SOCK"]);
    }
}
