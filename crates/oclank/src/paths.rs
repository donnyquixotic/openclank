//! Where OpenClank keeps things on each platform: the configuration
//! directory, which holds what the user chose, and the data directory,
//! which holds sessions. Each has an `OCLANK_*` override, made absolute
//! against the working directory.

use std::env;
use std::path::PathBuf;

/// Where the user's configuration lives: `OCLANK_CONFIG_DIR`, or the
/// platform's configuration directory; `None` when neither can be found.
pub(crate) fn config_dir() -> Option<PathBuf> {
    overridden("OCLANK_CONFIG_DIR").or_else(|| platform_config_dir().map(|dir| dir.join("oclank")))
}

/// Where sessions and the rest of the user's data live: `OCLANK_DATA_DIR`,
/// or the platform's data directory; `None` when neither can be found.
pub(crate) fn data_dir() -> Option<PathBuf> {
    overridden("OCLANK_DATA_DIR").or_else(|| platform_data_dir().map(|dir| dir.join("oclank")))
}

fn overridden(variable: &str) -> Option<PathBuf> {
    let dir = env::var_os(variable).filter(|dir| !dir.is_empty())?;
    env::current_dir().ok().map(|cwd| cwd.join(dir))
}

/// `~/.config` on macOS too, where the plan and most terminal tools keep
/// their configuration.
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
