//! Running commands: the shell a session's commands run in, the environment
//! they get, and how each one runs: under the command supervisor on Linux,
//! which cleans up everything it started, and through the runner elsewhere.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

mod backend;
#[cfg(target_os = "linux")]
mod client;
mod environment;
#[cfg(all(target_os = "linux", test))]
#[path = "../tests/command_supervisor/process.rs"]
pub(crate) mod fixture_process;
#[cfg(target_os = "linux")]
pub(crate) mod helper;
#[cfg(any(not(target_os = "linux"), test))]
mod runner;
#[cfg(target_os = "linux")]
pub(crate) mod supervisor;
#[cfg(target_os = "linux")]
pub(crate) mod transport;

pub(crate) use backend::open;

/// The shell commands run in: bash on the `PATH`, or else `/bin/sh`.
fn shell(path: Option<&std::ffi::OsStr>) -> io::Result<PathBuf> {
    path.into_iter()
        .flat_map(env::split_paths)
        .map(|directory| directory.join("bash"))
        .find(|candidate| candidate.is_absolute() && executable(candidate))
        .or_else(|| Some(PathBuf::from("/bin/sh")).filter(|sh| executable(sh)))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "neither bash nor /bin/sh"))
}

fn executable(path: &Path) -> bool {
    path.is_file()
        && rustix::fs::accessat(
            rustix::fs::CWD,
            path,
            rustix::fs::Access::EXEC_OK,
            rustix::fs::AtFlags::EACCESS,
        )
        .is_ok()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::fixture::Scratch;

    #[test]
    fn the_shell_is_the_first_bash_on_the_path_or_else_sh() {
        let root = Scratch::created("permissions");
        let (none, first, second) = (root.join("none"), root.join("one"), root.join("two"));
        for dir in [&none, &first, &second] {
            fs::create_dir_all(dir).unwrap();
        }
        for dir in [&first, &second] {
            fs::write(dir.join("bash"), "").unwrap();
            fs::set_permissions(dir.join("bash"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = env::join_paths([&none, &first, &second]).unwrap();
        assert_eq!(shell(Some(&path)).unwrap(), first.join("bash"));
        let path = env::join_paths([&none]).unwrap();
        assert_eq!(shell(Some(&path)).unwrap(), PathBuf::from("/bin/sh"));
        assert_eq!(shell(None).unwrap(), PathBuf::from("/bin/sh"));
    }
}
