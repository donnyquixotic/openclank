//! Where OpenClank keeps things on each platform: the configuration
//! directory, which holds what the user chose, and the data directory,
//! which holds sessions. Each has an `OPENCLANK_*` override, made absolute
//! against the working directory.

use std::env;
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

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
}
