//! The environment a command gets: yours, unchanged, except OpenClank's
//! own provider keys, its `OPENCLANK_*` variables and the names `env_exclude`
//! lists in `config.toml`, and in a workspace with no repository of its own
//! one Git setting after yours. On Windows, where a variable's name has no
//! case, names are compared without it.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use openclank_core::workspace::holds_repository;

/// Git opens a bare repository only where `--git-dir` or `GIT_DIR` names
/// it, never one a sandboxed command could have written at the top.
const GIT_SETTING: [&str; 2] = ["safe.bareRepository", "explicit"];

/// The variables a command gets.
#[derive(Clone)]
pub(crate) struct Environment {
    variables: BTreeMap<OsString, OsString>,
}

impl Environment {
    /// `variables` without the names `excluded` lists and the `OPENCLANK_*`
    /// ones.
    pub(crate) fn new(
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

    /// These variables with [`GIT_SETTING`] when `workspace` holds no
    /// repository of its own, as a session finds it when it starts.
    pub(crate) fn in_workspace(mut self, workspace: &Path) -> Self {
        if !holds_repository(workspace).unwrap_or(false) {
            add_git_setting(&mut self.variables);
        }
        self
    }

    /// The `PATH` a command searches for programs.
    pub(super) fn path(&self) -> Option<&OsStr> {
        self.variables
            .iter()
            .find(|(name, _)| name.to_str().is_some_and(|name| same_name(name, "PATH")))
            .map(|(_, value)| value.as_os_str())
    }

    /// The variables as the runner passes them.
    pub(crate) const fn variables(&self) -> &BTreeMap<OsString, OsString> {
        &self.variables
    }
}

/// Adds [`GIT_SETTING`] after those `GIT_CONFIG_COUNT` gives Git, read as
/// Git does; a count Git can't read is left for Git to refuse.
fn add_git_setting(variables: &mut BTreeMap<OsString, OsString>) {
    let Some(count) = variables
        .get(OsStr::new("GIT_CONFIG_COUNT"))
        .map_or(Some(0), |count| match count.to_str()? {
            "" => Some(0),
            count => count.trim_start().parse::<usize>().ok(),
        })
    else {
        return;
    };
    let [key, value] = GIT_SETTING;
    variables.insert(format!("GIT_CONFIG_KEY_{count}").into(), key.into());
    variables.insert(format!("GIT_CONFIG_VALUE_{count}").into(), value.into());
    variables.insert("GIT_CONFIG_COUNT".into(), (count + 1).to_string().into());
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

    #[test]
    fn git_opens_no_bare_repository_it_finds_where_the_workspace_has_none_of_its_own() {
        use crate::fixture::Scratch;
        let root = Scratch::created("environment");
        let yours = || {
            Environment::new(
                [
                    ("GIT_CONFIG_COUNT", "1"),
                    ("GIT_CONFIG_KEY_0", "maintenance.auto"),
                    ("GIT_CONFIG_VALUE_0", "false"),
                ]
                .map(|(name, value)| (name.into(), value.into())),
                &[],
            )
        };
        let (plain, repository, worktree) =
            (root.join("plain"), root.join("repo"), root.join("tree"));
        for folder in [
            &plain,
            &repository.join(".git"),
            &repository.join("sub"),
            &worktree,
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(repository.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: elsewhere\n").unwrap();
        for own in [&repository, &worktree] {
            assert_eq!(yours().in_workspace(own).variables(), yours().variables());
        }
        for none in [plain, repository.join("sub")] {
            let added = yours().in_workspace(&none);
            let variable = |name: &str| added.variables()[OsStr::new(name)].to_str().unwrap();
            assert_eq!(variable("GIT_CONFIG_COUNT"), "2");
            assert_eq!(variable("GIT_CONFIG_KEY_0"), "maintenance.auto");
            assert_eq!(variable("GIT_CONFIG_KEY_1"), "safe.bareRepository");
            assert_eq!(variable("GIT_CONFIG_VALUE_1"), "explicit");
        }
    }

    #[test]
    fn a_git_count_is_read_as_git_reads_it() {
        let count = |count: &str| {
            let mut variables = BTreeMap::from([("GIT_CONFIG_COUNT".into(), count.into())]);
            add_git_setting(&mut variables);
            variables[OsStr::new("GIT_CONFIG_COUNT")]
                .to_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(count(""), "1");
        assert_eq!(count(" 2"), "3");
        // Git refuses these itself.
        for unread in [" ", "1 ", "x"] {
            assert_eq!(count(unread), unread);
        }
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_names_are_compared_without_case() {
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
