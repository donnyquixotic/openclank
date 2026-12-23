//! Where OpenClank keeps things on each platform: the configuration
//! directory, which holds what the user chose, and the data directory,
//! which holds sessions. Each has an `OPENCLANK_*` override, made absolute
//! against the working directory.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::keys::KEYS_DIR;

/// Where the user's configuration lives: `OPENCLANK_CONFIG_DIR`, or the
/// platform's configuration directory; `None` when neither can be found.
pub(crate) fn config_dir() -> Option<PathBuf> {
    overridden("OPENCLANK_CONFIG_DIR")
        .or_else(|| platform_config_dir().map(|dir| dir.join("openclank")))
}

/// Where sessions and the rest of the user's data live: `OPENCLANK_DATA_DIR`,
/// or the platform's data directory; `None` when neither can be found.
pub(crate) fn data_dir() -> Option<PathBuf> {
    overridden("OPENCLANK_DATA_DIR")
        .or_else(|| platform_data_dir().map(|dir| dir.join("openclank")))
}

/// What the model never writes: the `config` and `data` directories, and
/// each file or folder OpenClank reads from them that really lives
/// elsewhere, as one linked in from a dotfiles repository does. Each is as
/// written, so the sandbox sees the links on its way.
pub(crate) fn own(config: Option<&Path>, data: &Path) -> Vec<PathBuf> {
    let mut own: Vec<PathBuf> = config
        .into_iter()
        .chain([data])
        .map(Path::to_owned)
        .collect();
    let mut places: Vec<PathBuf> = own
        .iter()
        .filter_map(|dir| fs::canonicalize(dir).ok())
        .collect();
    let mut read: Vec<PathBuf> = entries(data).collect();
    read.extend(entries(&data.join("projects")).map(|dir| dir.join("rules.toml")));
    if let Some(config) = config {
        read.extend(entries(config));
        read.extend(entries(&config.join("skills")).map(|dir| dir.join("SKILL.md")));
        read.extend(entries(&config.join("agents")));
        read.extend(entries(&config.join(KEYS_DIR)));
    }
    for path in read {
        if let Ok(found) = fs::canonicalize(&path)
            && !places.iter().any(|place| found.starts_with(place))
        {
            places.push(found);
            own.push(path);
        }
    }
    own
}

/// The paths of what `dir` holds; none when it can't be read.
fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
}

fn overridden(variable: &str) -> Option<PathBuf> {
    resolve(env::var_os(variable)?, env::current_dir)
}

/// The directory an override names, made absolute against the working
/// directory `cwd` gives. An override that is set always wins: when the
/// working directory is gone, a relative one is kept as written, so that
/// using it fails rather than a default being used in its place.
fn resolve(dir: OsString, cwd: impl FnOnce() -> io::Result<PathBuf>) -> Option<PathBuf> {
    if dir.is_empty() {
        return None;
    }
    let dir = PathBuf::from(dir);
    if dir.is_absolute() {
        return Some(dir);
    }
    Some(cwd().map_or_else(|_| dir.clone(), |cwd| cwd.join(&dir)))
}

/// `~/.config` on macOS too, where most terminal tools keep their
/// configuration.
#[cfg(unix)]
fn platform_config_dir() -> Option<PathBuf> {
    absolute("XDG_CONFIG_HOME").or_else(|| home().map(|home| home.join(".config")))
}

#[cfg(windows)]
fn platform_config_dir() -> Option<PathBuf> {
    absolute("APPDATA")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_data_dir() -> Option<PathBuf> {
    absolute("XDG_DATA_HOME").or_else(|| home().map(|home| home.join(".local").join("share")))
}

#[cfg(target_os = "macos")]
fn platform_data_dir() -> Option<PathBuf> {
    home().map(|home| home.join("Library").join("Application Support"))
}

#[cfg(windows)]
fn platform_data_dir() -> Option<PathBuf> {
    absolute("APPDATA")
}

#[cfg(unix)]
fn home() -> Option<PathBuf> {
    absolute("HOME")
}

/// The directory `variable` names, ignored unless it is absolute.
fn absolute(variable: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::fixture::Scratch;

    fn gone() -> io::Result<PathBuf> {
        Err(io::Error::from(io::ErrorKind::NotFound))
    }

    #[test]
    fn an_override_is_made_absolute_against_the_working_directory() {
        let cwd = env::temp_dir();
        let resolved = resolve(OsString::from("data"), || Ok(cwd.clone()));
        assert_eq!(resolved, Some(cwd.join("data")));
    }

    #[test]
    fn an_override_wins_when_the_working_directory_is_gone() {
        let absolute = env::temp_dir().join("data");
        assert_eq!(
            resolve(absolute.clone().into_os_string(), gone),
            Some(absolute)
        );
        assert_eq!(
            resolve(OsString::from("data"), gone),
            Some(PathBuf::from("data"))
        );
    }

    #[test]
    fn an_empty_override_is_no_override() {
        assert_eq!(resolve(OsString::new(), || Ok(env::temp_dir())), None);
    }

    #[cfg(unix)]
    #[test]
    fn own_is_both_directories_and_what_a_link_in_them_leads_to_elsewhere() {
        use std::os::unix::fs::symlink;
        let root = Scratch::created("own");
        let (config, data, dots) = (root.join("config"), root.join("data"), root.join("dots"));
        for dir in [
            config.join("skills/plain"),
            config.join("agents"),
            config.join("keys"),
            data.join("projects/one"),
            dots.join("skill"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        for file in [
            "config.toml",
            "agent.md",
            "key",
            "rules.toml",
            "skill/SKILL.md",
        ] {
            fs::write(dots.join(file), "").unwrap();
        }
        for file in ["AGENTS.md", "skills/plain/SKILL.md", "skills/.DS_Store"] {
            fs::write(config.join(file), "").unwrap();
        }
        // Linked through another link.
        symlink("config.toml", dots.join("current.toml")).unwrap();
        let linked = [
            (
                dots.join("rules.toml"),
                data.join("projects/one/rules.toml"),
            ),
            (dots.join("current.toml"), config.join("config.toml")),
            (dots.join("agent.md"), config.join("agents/mine.md")),
            (dots.join("key"), config.join("keys/openrouter")),
        ];
        for (target, link) in &linked {
            symlink(target, link).unwrap();
        }
        symlink(dots.join("skill"), config.join("skills/mine")).unwrap();
        // Neither leads elsewhere: one stays in the directory, one nowhere.
        symlink("AGENTS.md", config.join("CLAUDE.md")).unwrap();
        symlink("loop", config.join("loop")).unwrap();
        let mut expected = vec![
            config.clone(),
            data.clone(),
            config.join("skills/mine/SKILL.md"),
        ];
        expected.extend(linked.map(|(_, link)| link));
        expected.sort();
        let mut found = own(Some(&config), &data);
        found.sort();
        assert_eq!(found, expected);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_folder_is_own_once_and_not_again_for_each_file_in_it() {
        use std::os::unix::fs::symlink;
        let root = Scratch::created("own");
        let (config, data) = (root.join("config"), root.join("data"));
        fs::create_dir_all(root.join("dots/agents")).unwrap();
        fs::create_dir(&config).unwrap();
        fs::write(root.join("dots/agents/mine.md"), "").unwrap();
        symlink(root.join("dots/agents"), config.join("agents")).unwrap();
        assert_eq!(
            own(Some(&config), &data),
            [config.clone(), data.clone(), config.join("agents")]
        );
    }
}
