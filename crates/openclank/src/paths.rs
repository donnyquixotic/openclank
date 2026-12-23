//! Where OpenClank keeps things on each platform: the configuration
//! directory, which holds what the user chose, and the data directory,
//! which holds sessions. Each has an `OPENCLANK_*` override, made absolute
//! against the working directory.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use openclank_core::workspace::resolve as resolve_links;

use crate::keys::KEYS_DIR;
use crate::launch::trust;
use crate::remote::phones;
use crate::{config, filesystem};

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
/// those of these files in them that a link leads elsewhere from:
/// `config.toml`, `rules.toml`, `phones.toml`, the `keys` folder and each
/// key in it, each project's `rules.toml` and the list of trusted folders.
///
/// Each is listed as written, so the sandbox sees the links on its way, and
/// one that leads to a file not made yet is followed by that file's path.
pub(crate) fn own(config: Option<&Path>, data: &Path) -> Vec<PathBuf> {
    let mut named = vec![data.join(trust::FILE)];
    named.extend(entries(&data.join("projects")).map(|dir| dir.join("rules.toml")));
    if let Some(config) = config {
        named.extend(
            [config::FILE, "rules.toml", phones::FILE, KEYS_DIR].map(|name| config.join(name)),
        );
        named.extend(entries(&config.join(KEYS_DIR)));
    }
    let mut own: Vec<PathBuf> = config
        .into_iter()
        .chain([data])
        .map(Path::to_owned)
        .collect();
    let mut places: Vec<PathBuf> = own.iter().filter_map(|dir| real(dir)).collect();
    for path in named {
        if let Some(target) = real(&path)
            && !places.iter().any(|place| target.starts_with(place))
        {
            let missing = !target.exists();
            places.push(target.clone());
            own.push(path);
            own.extend(missing.then_some(target));
        }
    }
    own
}

/// Where `path` leads with every link followed, made or not; `None` when
/// its links lead nowhere.
pub(crate) fn real(path: &Path) -> Option<PathBuf> {
    resolve_links(&filesystem::resolved(path).ok()?).ok()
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
    fn own_is_both_directories_and_the_files_with_authority_a_link_leads_to_elsewhere() {
        use std::os::unix::fs::symlink;
        let root = fs::canonicalize(env::temp_dir()).unwrap();
        let root = Scratch::created_in(&root, "own");
        let (config, data, dots) = (root.join("config"), root.join("data"), root.join("dots"));
        for dir in [
            config.join("keys"),
            data.join("projects/one"),
            data.join("projects/two"),
            dots.join("skills"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        for file in ["config.toml", "key", "project.toml", "AGENTS.md"] {
            fs::write(dots.join(file), "").unwrap();
        }
        fs::write(data.join("projects/two/rules.toml"), "").unwrap();
        let link = |target: &str, link: PathBuf| {
            symlink(dots.join(target), &link).unwrap();
            link
        };
        // Linked through another link.
        link("config.toml", dots.join("current.toml"));
        let mut expected = vec![
            config.clone(),
            data.clone(),
            link("project.toml", data.join("projects/one/rules.toml")),
            link("current.toml", config.join("config.toml")),
            link("key", config.join("keys/openrouter")),
            // Not made yet, so its place is named too.
            link("missing/rules.toml", config.join("rules.toml")),
            dots.join("missing/rules.toml"),
        ];
        // What grants the model nothing stays yours to work on with it.
        link("skills", config.join("skills"));
        link("AGENTS.md", config.join("AGENTS.md"));
        // One stays in the directory, and one leads nowhere.
        symlink("phones-kept.toml", config.join("phones.toml")).unwrap();
        symlink(trust::FILE, data.join(trust::FILE)).unwrap();
        let mut found = own(Some(&config), &data);
        expected.sort();
        found.sort();
        assert_eq!(found, expected);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_keys_folder_is_own_once_and_not_again_for_each_key_in_it() {
        use std::os::unix::fs::symlink;
        let root = Scratch::created("own");
        let (config, data) = (root.join("config"), root.join("data"));
        fs::create_dir_all(root.join("dots/keys")).unwrap();
        fs::create_dir_all(&config).unwrap();
        fs::create_dir(&data).unwrap();
        fs::write(root.join("dots/keys/openrouter"), "").unwrap();
        symlink(root.join("dots/keys"), config.join("keys")).unwrap();
        assert_eq!(
            own(Some(&config), &data),
            [config.clone(), data.clone(), config.join("keys")]
        );
    }
}
