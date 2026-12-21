//! Running commands: the shell a session's commands, and your hooks, run in,
//! the environment they get, the runner that starts each one in its own
//! process group, or on Windows its own job, and stops it, and the sandbox
//! it can run in.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

use openclank_core::tools::command::Shell;

mod backend;
pub(crate) mod environment;
mod hook;
mod runner;
pub(crate) mod sandbox;
mod temp;

pub(crate) use backend::open;
pub(crate) use hook::Hooks;

/// The shell commands run in: bash on the `PATH`, or else `/bin/sh`.
#[cfg(unix)]
fn shell(path: Option<&std::ffi::OsStr>, _workspace: &Path) -> io::Result<(PathBuf, Shell)> {
    path.into_iter()
        .flat_map(env::split_paths)
        .map(|directory| directory.join("bash"))
        .find(|candidate| candidate.is_absolute() && executable(candidate))
        .map(|bash| (bash, Shell::Bash))
        .or_else(|| {
            Some(PathBuf::from("/bin/sh"))
                .filter(|sh| executable(sh))
                .map(|sh| (sh, Shell::Sh))
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "neither bash nor /bin/sh"))
}

/// The shell commands run in: the first `pwsh.exe` on the `PATH` outside
/// `workspace`, a resolved path as [`Workspace::root`] gives it, that isn't
/// a Microsoft Store install, which can't run in the sandbox, or else
/// Windows PowerShell 5.1.
///
/// [`Workspace::root`]: openclank_core::workspace::Workspace::root
#[cfg(windows)]
fn shell(path: Option<&std::ffi::OsStr>, workspace: &Path) -> io::Result<(PathBuf, Shell)> {
    let in_store = |path: &Path| {
        path.components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case("WindowsApps"))
    };
    let pwsh = path
        .into_iter()
        .flat_map(env::split_paths)
        .map(|directory| directory.join("pwsh.exe"))
        .find(|candidate| {
            candidate.is_absolute()
                && executable(candidate)
                && !in_store(candidate)
                && std::fs::canonicalize(candidate)
                    .is_ok_and(|real| !in_store(&real) && !real.starts_with(workspace))
        });
    if let Some(pwsh) = pwsh {
        return Ok((pwsh, Shell::PowerShell));
    }
    env::var_os("SystemRoot")
        .map(|root| Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|found| executable(found))
        .map(|found| (found, Shell::WindowsPowerShell))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "neither PowerShell 7 nor Windows PowerShell",
            )
        })
}

/// Puts OpenClank in a job that ends every process it started when
/// OpenClank ends, however it ends: quitting, a crash, End task or a closed
/// window. Each command's own job sits inside it.
///
/// # Errors
///
/// Returns Windows's refusal to make the job or to put OpenClank in it.
#[cfg(windows)]
pub(crate) fn contain() -> io::Result<()> {
    // Never dropped: closing the job's last handle ends everything in it,
    // OpenClank included.
    static CONTAINED: std::sync::LazyLock<Result<win32job::Job, String>> =
        std::sync::LazyLock::new(|| {
            let mut limits = win32job::ExtendedLimitInfo::new();
            limits.limit_kill_on_job_close();
            let job = win32job::Job::create_with_limit_info(&limits)
                .map_err(|error| io::Error::from(error).to_string())?;
            job.assign_current_process()
                .map_err(|error| io::Error::from(error).to_string())?;
            Ok(job)
        });
    CONTAINED
        .as_ref()
        .map(drop)
        .map_err(|error| io::Error::other(error.clone()))
}

/// The file `program` names in `directory`.
#[cfg(unix)]
fn named(directory: &Path, program: &str) -> Vec<PathBuf> {
    vec![directory.join(program)]
}

/// The files `program` names in `directory`: as written, then with each
/// extension Windows runs, and as a PowerShell script.
#[cfg(windows)]
fn named(directory: &Path, program: &str) -> Vec<PathBuf> {
    std::iter::once(String::new())
        .chain([".exe", ".cmd", ".bat", ".com", ".ps1"].map(str::to_owned))
        .map(|extension| directory.join(format!("{program}{extension}")))
        .collect()
}

#[cfg(unix)]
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

/// Whether `path` is a file, as Windows runs any file it is asked to.
#[cfg(windows)]
fn executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::fixture::Scratch;

    /// `name` in each of `directories`, created, and the `PATH` that lists
    /// them in order.
    fn path_of(directories: &[&Path], name: &str) -> std::ffi::OsString {
        for directory in directories {
            fs::create_dir_all(directory).unwrap();
            fs::write(directory.join(name), "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(directory.join(name), fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        }
        env::join_paths(directories).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_shell_is_the_first_bash_on_the_path_or_else_sh() {
        let root = Scratch::created("permissions");
        let (first, second) = (root.join("one"), root.join("two"));
        let none = root.join("none");
        fs::create_dir_all(&none).unwrap();
        let path = path_of(&[&first, &second], "bash");
        let path = env::join_paths(env::split_paths(&path).chain([none.clone()])).unwrap();
        let workspace = root.join("workspace");
        let found = |path: Option<&std::ffi::OsStr>| shell(path, &workspace).unwrap();
        assert_eq!(found(Some(&path)), (first.join("bash"), Shell::Bash));
        let path = env::join_paths([&none]).unwrap();
        assert_eq!(found(Some(&path)), (PathBuf::from("/bin/sh"), Shell::Sh));
        assert_eq!(found(None), (PathBuf::from("/bin/sh"), Shell::Sh));
    }

    #[cfg(windows)]
    #[test]
    fn a_program_is_found_with_the_extensions_windows_runs_and_as_a_script() {
        let root = Scratch::created("named");
        fs::write(root.join("git.exe"), "").unwrap();
        let found = named(&root, "git")
            .into_iter()
            .find(|path| executable(path));
        assert_eq!(found, Some(root.join("git.exe")));
        fs::write(root.join("build.ps1"), "").unwrap();
        let script = named(&root, "build")
            .into_iter()
            .find(|path| executable(path));
        assert_eq!(script, Some(root.join("build.ps1")));
    }

    #[cfg(windows)]
    #[test]
    fn a_program_is_located_where_powershell_finds_it_on_the_path() {
        use openclank_core::tools::command::CommandBackend as _;
        let root = Scratch::created("locate");
        let (workspace, outside) = (root.join("work"), root.join("outside"));
        for (directory, name) in [(&workspace.join("bin"), "git.ps1"), (&outside, "git.exe")] {
            fs::create_dir_all(directory).unwrap();
            fs::write(directory.join(name), "").unwrap();
        }
        let path = env::join_paths([workspace.join("bin"), outside.clone()]).unwrap();
        let backend = backend::Backend {
            shell: PathBuf::from("pwsh.exe"),
            runs_in: Shell::PowerShell,
            workspace,
            environment: environment::Environment::new([("Path".into(), path)], &[]),
            unsandboxed: true.into(),
            network: false.into(),
            own: Vec::new(),
            data: root.join("data"),
            temp: temp::TempDir::create().unwrap(),
            auto: std::sync::OnceLock::new(),
        };
        // The workspace's script comes first, so `git --version` can't be
        // taken for the program outside.
        assert_eq!(backend.locate("git"), Some(root.join(r"work\bin\git.ps1")));
        assert_eq!(backend.locate("git.exe"), Some(outside.join("git.exe")));
        assert_eq!(backend.locate("git.cmd"), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_shell_is_the_first_pwsh_outside_the_store_and_the_workspace_or_else_windows_powershell()
    {
        let root = Scratch::created("permissions");
        fs::create_dir_all(root.join("workspace")).unwrap();
        // Resolved, as the workspace's root is.
        let workspace = fs::canonicalize(root.join("workspace")).unwrap();
        let (store, inside, installed) = (
            root.join(r"Microsoft\WindowsApps"),
            root.join(r"workspace\tools"),
            root.join(r"PowerShell\7"),
        );
        let path = path_of(&[&store, &inside, &installed], "pwsh.exe");
        assert_eq!(
            shell(Some(&path), &workspace).unwrap(),
            (installed.join("pwsh.exe"), Shell::PowerShell)
        );
        let path = path_of(&[&store, &inside], "pwsh.exe");
        let (found, shell) = shell(Some(&path), &workspace).unwrap();
        assert_eq!(shell, Shell::WindowsPowerShell);
        assert!(found.ends_with(r"WindowsPowerShell\v1.0\powershell.exe"));
    }

    /// Set in the child the test below starts, to the file the child writes
    /// its sleeper's process id to.
    #[cfg(windows)]
    const CONTAINED: &str = "OPENCLANK_TEST_CONTAINED";

    #[cfg(windows)]
    #[test]
    fn what_openclank_started_ends_when_openclank_is_killed() {
        use std::process::Command;
        use std::time::Duration;
        if let Some(pid) = env::var_os(CONTAINED) {
            contain().unwrap();
            let mut sleeper = Command::new("powershell")
                .args(["-NoProfile", "-Command", "Start-Sleep 60"])
                .spawn()
                .unwrap();
            fs::write(pid, sleeper.id().to_string()).unwrap();
            sleeper.wait().unwrap();
            return;
        }
        let root = Scratch::created("contain");
        let pid = root.join("pid");
        let mut openclank = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "command::tests::what_openclank_started_ends_when_openclank_is_killed",
            ])
            .env(CONTAINED, &pid)
            .spawn()
            .unwrap();
        while fs::read_to_string(&pid).is_err() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let sleeper = fs::read_to_string(&pid).unwrap().parse().unwrap();
        assert!(crate::fixture::running(sleeper));
        openclank.kill().unwrap();
        openclank.wait().unwrap();
        assert!(crate::fixture::ends_within(sleeper, Duration::from_secs(2)));
    }
}
