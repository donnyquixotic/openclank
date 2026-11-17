//! The environment a command gets: yours, unchanged, except OpenClank's
//! own provider keys, its `OCLANK_*` variables and the names `env_exclude`
//! lists in `config.toml`.

use std::collections::BTreeMap;
use std::ffi::OsString;

/// The variables a command gets.
pub(super) struct Environment {
    variables: BTreeMap<String, String>,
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
        Self { variables }
    }

    pub(super) const fn variables(&self) -> &BTreeMap<String, String> {
        &self.variables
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
