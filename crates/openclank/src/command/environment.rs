//! The environment a command gets: yours, unchanged, except OpenClank's
//! own provider keys, its `OPENCLANK_*` variables and the names `env_exclude`
//! lists in `config.toml`. On Windows, where a variable's name has no case,
//! names are compared without it.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};

/// The variables a command gets.
#[derive(Clone)]
pub(super) struct Environment {
    variables: BTreeMap<OsString, OsString>,
}

impl Environment {
    /// `variables` without the names `excluded` lists and the `OPENCLANK_*`
    /// ones.
    pub(super) fn new(
        variables: impl IntoIterator<Item = (OsString, OsString)>,
        excluded: &[String],
    ) -> Self {
        let variables = variables
            .into_iter()
            .filter(|(name, _)| {
                name.to_str().is_none_or(|name| {
                    !name
                        .get(.."OPENCLANK_".len())
                        .is_some_and(|head| same_name(head, "OPENCLANK_"))
                        && !excluded.iter().any(|out| same_name(out, name))
                })
            })
            .collect();
        Self { variables }
    }

    /// The `PATH` a command searches for programs.
    pub(super) fn path(&self) -> Option<&OsStr> {
        self.variables
            .iter()
            .find(|(name, _)| name.to_str().is_some_and(|name| same_name(name, "PATH")))
            .map(|(_, value)| value.as_os_str())
    }

    /// The variables as the runner passes them.
    pub(super) const fn variables(&self) -> &BTreeMap<OsString, OsString> {
        &self.variables
    }
}

/// Whether two variable names are the same.
#[cfg(unix)]
fn same_name(one: &str, other: &str) -> bool {
    one == other
}

/// Whether two variable names are the same, ignoring case as Windows does.
#[cfg(windows)]
const fn same_name(one: &str, other: &str) -> bool {
    one.eq_ignore_ascii_case(other)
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
                ("OPENCLANK_MODEL", "local/x"),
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

    #[cfg(windows)]
    #[test]
    fn on_case_insensitive_names_are_compared_without_case() {
        let environment = Environment::new(
            [
                ("Path", r"C:\bin"),
                ("openrouter_api_key", "sk-or-ours"),
                ("Openclank_Model", "local/x"),
                ("TEMP", r"C:\temp"),
            ]
            .map(|(name, value)| (name.into(), value.into())),
            &["OPENROUTER_API_KEY".to_owned()],
        );
        let names: Vec<&str> = environment
            .variables()
            .keys()
            .filter_map(|name| name.to_str())
            .collect();
        assert_eq!(names, ["Path", "TEMP"]);
        assert_eq!(environment.path(), Some(OsStr::new(r"C:\bin")));
    }

    #[cfg(unix)]
    #[test]
    fn variables_that_are_not_text_pass_unchanged() {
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
    }
}
