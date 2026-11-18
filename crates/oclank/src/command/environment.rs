//! The environment a command gets: yours, unchanged, except OpenClank's
//! own provider keys, its `OCLANK_*` variables and the names `env_exclude`
//! lists in `config.toml`.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

/// The variables a command gets.
pub(super) struct Environment {
    variables: BTreeMap<OsString, OsString>,
}

impl Environment {
    /// `variables` without the names `excluded` lists and the `OCLANK_*`
    /// ones.
    pub(super) fn new(
        variables: impl IntoIterator<Item = (OsString, OsString)>,
        excluded: &[String],
    ) -> Self {
        let variables = variables
            .into_iter()
            .filter(|(name, _)| {
                name.to_str().is_none_or(|name| {
                    !name.starts_with("OCLANK_") && !excluded.iter().any(|out| out == name)
                })
            })
            .collect();
        Self { variables }
    }

    /// The `PATH` a command searches for programs.
    pub(super) fn path(&self) -> Option<&OsStr> {
        self.variables
            .get(OsStr::new("PATH"))
            .map(OsString::as_os_str)
    }

    /// The variables as the portable runner passes them.
    #[cfg(any(not(target_os = "linux"), test))]
    pub(super) const fn variables(&self) -> &BTreeMap<OsString, OsString> {
        &self.variables
    }

    /// The variables whose names and values are text, which is what the
    /// command supervisor passes.
    #[cfg(target_os = "linux")]
    pub(super) fn text(&self) -> BTreeMap<String, String> {
        self.variables
            .iter()
            .filter_map(|(name, value)| {
                Some((name.to_str()?.to_owned(), value.to_str()?.to_owned()))
            })
            .collect()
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
        let names: Vec<&str> = environment
            .variables()
            .keys()
            .filter_map(|name| name.to_str())
            .collect();
        assert_eq!(names, ["GITHUB_TOKEN", "PATH", "SSH_AUTH_SOCK"]);
    }

    #[test]
    fn variables_that_are_not_text_pass_the_runner_but_not_the_supervisor() {
        use std::os::unix::ffi::OsStringExt;
        let raw = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
        let environment = Environment::new(
            [
                (raw(b"LANG_\xff"), raw(b"x")),
                (raw(b"DATA"), raw(b"\xfe\xff")),
                (raw(b"PATH"), raw(b"/usr/bin")),
                (raw(b"SECRET_EXTRA"), raw(b"\xff")),
            ],
            &["SECRET_EXTRA".to_owned()],
        );
        let names: Vec<&OsString> = environment.variables().keys().collect();
        assert_eq!(names, [&raw(b"DATA"), &raw(b"LANG_\xff"), &raw(b"PATH")]);
        #[cfg(target_os = "linux")]
        assert_eq!(environment.text().into_keys().collect::<Vec<_>>(), ["PATH"]);
    }
}
