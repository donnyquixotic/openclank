//! MXC, the sandbox on Windows: each command runs in a process container of
//! Microsoft Execution Containers, launched by OpenClank itself. The
//! launcher, `openclank --mxc-launch`, gets the command's pipe and job from the
//! runner as any command does, has MXC run the command attached to them, and
//! exits as the command does; MXC ends what the command started when the
//! launcher ends. The container reads every local drive but a ReFS one, such
//! as a Dev Drive, whose root Windows won't give it, and the registry,
//! writes the workspace and the session's temp folder but not the protected
//! paths, keeps its own windows but reaches no other program's, and reaches
//! no network unless your configuration shares yours.

use std::ffi::OsStr;
use std::iter;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;

use mxc_sdk::v1::configs::ProcessContainerConfig;
use mxc_sdk::v1::{
    self, ContainerRequest, Containment, FilesystemPolicy, NetworkAction, NetworkEgressPolicy,
    NetworkIngressPolicy, NetworkPolicy, SpawnExtendedOptions, SpawnStdio, UiPolicy, WaitResult,
};
use openclank_core::workspace::plain;
use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::core::PCWSTR;

use super::{NotRun, Sandbox, Unavailable, real, status_line};
use crate::command::environment::Environment;
use crate::command::runner::{Launch, powershell_arguments};

/// The argument that makes `openclank` the launcher.
const LAUNCH: &str = "--mxc-launch";

/// The variables MXC needs to start a process, and the only ones the probe
/// gets.
const PROBE_VARIABLES: [&str; 3] = ["SystemRoot", "SystemDrive", "LOCALAPPDATA"];

/// The variable that carries the launcher its request.
const REQUEST: &str = "OPENCLANK_MXC_REQUEST";

/// What the launcher runs, and where the container may write. Paths are as
/// you would type them, which is how MXC takes them.
#[derive(Serialize, Deserialize)]
struct Request {
    /// The command line, as Windows passes one to a program.
    command: String,
    directory: String,
    /// The drives to read, which were ready and kept permissions when the
    /// session started.
    readable: Vec<String>,
    writable: Vec<String>,
    /// Read-only inside the writable places.
    protected: Vec<String>,
    network: bool,
}

impl Sandbox {
    /// The sandbox for `workspace` and `temp`, its commands sharing your
    /// network when `network` says, where the host has MXC's process
    /// container.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::NoMxc`] where MXC's probe finds none,
    /// [`Unavailable::ReFs`] when the workspace or its temp folder is on a
    /// ReFS drive, and [`Unavailable::Mxc`] when OpenClank can't find its
    /// own executable to launch commands with.
    pub(crate) fn find(
        _path: Option<&OsStr>,
        workspace: &Path,
        temp: &Path,
        own: &[PathBuf],
        network: bool,
    ) -> Result<Self, Unavailable> {
        let probe = v1::probe(None).map_err(|error| Unavailable::NoMxc(error.to_string()))?;
        if let Some(error) = probe.error.filter(|_| probe.tier.is_none()) {
            return Err(Unavailable::NoMxc(error));
        }
        let (workspace, temp) = (real(workspace), real(temp));
        let drives = drives();
        if let Some(root) = on_refs(&[&workspace, &temp], &drives) {
            return Err(Unavailable::ReFs(root));
        }
        let here = std::env::current_exe().map_err(|error| Unavailable::Mxc(error.to_string()))?;
        let launcher = launcher(&here, &[&workspace, &temp])?;
        Ok(Self {
            launcher,
            drives: readable(drives),
            workspace,
            temp,
            own: own.to_vec(),
            network: network.into(),
        })
    }

    /// The sandbox's name, once a command ran in it: Windows's own
    /// `cmd.exe`, named by its path so that a workspace's `cmd.exe` can't
    /// stand in for it, with only the variables MXC needs.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::NotRun`] when no command could start, and
    /// [`Unavailable::Mxc`] with MXC's complaint for any other failure.
    pub(crate) fn probe(&self) -> Result<String, Unavailable> {
        let (request, environment) = self.probe_request()?;
        match v1::run(container(&request, environment), v1::RunOptions::default()) {
            Ok(ran) if ran.outcome == WaitResult::Exited(0) => Ok("MXC".to_owned()),
            Ok(ran) => Err(Unavailable::Mxc(format!(
                "a command in it ended {:?}: {}",
                ran.outcome,
                String::from_utf8_lossy(&ran.stderr).trim()
            ))),
            Err(error) => Err(Unavailable::Mxc(error.to_string())),
        }
    }

    /// What the probe runs, and the variables it runs with.
    fn probe_request(&self) -> Result<(Request, Vec<(String, String)>), Unavailable> {
        let root = std::env::var_os("SystemRoot")
            .ok_or_else(|| Unavailable::Mxc("SystemRoot isn't set".to_owned()))?;
        let cmd = Path::new(&root).join(r"System32\cmd.exe");
        let request = self.request(format!("{} /d /c exit 0", quoted(&text(&cmd)?)))?;
        let variables = PROBE_VARIABLES
            .iter()
            .filter_map(|name| Some(((*name).into(), std::env::var_os(name)?)));
        let environment = environment(variables).map_err(Unavailable::Mxc)?;
        Ok((request, environment))
    }

    /// `command` in PowerShell at `shell` in this sandbox, in the workspace
    /// with `environment`, and `TEMP` and `TMP` at the temp folder.
    ///
    /// # Errors
    ///
    /// Returns [`NotRun::Linked`] when a protected folder is reached through
    /// a link a command could change, and [`NotRun::Unicode`] for a path
    /// MXC can't take.
    pub(in crate::command) fn launch(
        &self,
        shell: &Path,
        command: &str,
        environment: &Environment,
    ) -> Result<Launch, NotRun> {
        // Windows gives a container's processes a temp folder of their own,
        // whatever TEMP says when MXC starts them, so the command sets it.
        let temp = text(&self.temp)?.replace('\'', "''");
        let command = format!("$env:TEMP = $env:TMP = '{temp}'; {command}");
        let line = iter::once(text(shell)?)
            .chain(powershell_arguments(&command))
            .map(|argument| quoted(&argument))
            .collect::<Vec<_>>()
            .join(" ");
        let request = self.request(line)?;
        let mut launched = Command::new(&self.launcher);
        launched
            .arg(LAUNCH)
            .current_dir(&self.workspace)
            .env_clear()
            .envs(environment.variables())
            .env(
                REQUEST,
                serde_json::to_string(&request)
                    .map_err(|error| NotRun::Request(error.to_string()))?,
            );
        Ok(Launch { command: launched })
    }

    /// What the launcher runs `command` with.
    ///
    /// # Errors
    ///
    /// Returns [`NotRun::Movable`] when a protected path sits below a folder
    /// a command could rename, since MXC can only make that folder read-only
    /// as a whole.
    fn request(&self, command: String) -> Result<Request, NotRun> {
        let protected = self.protected()?;
        if let Some(folder) = self.pinned(&protected).into_iter().next() {
            let path = protected
                .iter()
                .find(|path| path.starts_with(folder))
                .map_or_else(|| folder.to_owned(), Clone::clone);
            return Err(NotRun::Movable {
                path,
                folder: folder.to_owned(),
            });
        }
        Ok(Request {
            command,
            directory: text(&self.workspace)?,
            readable: self.drives.clone(),
            writable: vec![text(&self.workspace)?, text(&self.temp)?],
            protected: protected
                .iter()
                .map(|path| text(path))
                .collect::<Result<_, _>>()?,
            network: self.network(),
        })
    }
}

/// `here`, this `openclank`, with links and junctions followed, which
/// launches each command outside the container. It mustn't be in any of
/// `outside`, where a command could put its own in its place, and the path
/// it gives passes through nothing a command could later point elsewhere.
fn launcher(here: &Path, outside: &[&Path]) -> Result<PathBuf, Unavailable> {
    let launcher =
        std::fs::canonicalize(here).map_err(|error| Unavailable::Mxc(error.to_string()))?;
    if outside.iter().any(|place| launcher.starts_with(place)) {
        return Err(Unavailable::Replaceable(launcher));
    }
    Ok(launcher)
}

/// `path` as you would type it, as MXC takes it.
fn text(path: &Path) -> Result<String, NotRun> {
    plain(path)
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| NotRun::Unicode(path.to_owned()))
}

/// The container `request` asks for, with `environment` as its variables.
fn container(request: &Request, environment: Vec<(String, String)>) -> ContainerRequest {
    let mut config = ProcessContainerConfig::default();
    // Read as in Codex; nothing grants a write.
    config.capabilities = vec!["registryRead".to_owned()];
    let mut readonly = request.readable.clone();
    readonly.extend(request.protected.iter().cloned());
    ContainerRequest {
        filesystem: Some(FilesystemPolicy {
            readwrite_paths: request.writable.clone(),
            readonly_paths: readonly,
            ..FilesystemPolicy::default()
        }),
        network: request.network.then(everything),
        // PowerShell can't start without its desktop; the container's other
        // restrictions keep other programs' windows, the clipboard and
        // keystrokes out of reach.
        ui: Some(UiPolicy {
            disable: false,
            ..UiPolicy::default()
        }),
        containment: Containment::ProcessContainer(config),
        working_directory: Some(request.directory.clone()),
        environment: Some(environment),
        ..ContainerRequest::new(request.command.clone())
    }
}

/// The network in and out, your machine's loopback included, as on Linux.
fn everything() -> NetworkPolicy {
    NetworkPolicy {
        egress: Some(NetworkEgressPolicy {
            default: Some(NetworkAction::Allow),
            ..NetworkEgressPolicy::default()
        }),
        ingress: Some(NetworkIngressPolicy {
            default: Some(NetworkAction::Allow),
            host_loopback: Some(NetworkAction::Allow),
        }),
        runtime_config: None,
    }
}

/// `variables` as MXC takes them, without the launcher's request.
///
/// # Errors
///
/// Returns the name of a variable whose name or value isn't Unicode.
fn environment(
    variables: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Result<Vec<(String, String)>, String> {
    variables
        .into_iter()
        .filter(|(name, _)| !name.eq_ignore_ascii_case(REQUEST))
        .map(|(name, value)| {
            let shown = name.to_string_lossy().into_owned();
            match (name.into_string(), value.into_string()) {
                (Ok(name), Ok(value)) => Ok((name, value)),
                _ => Err(format!(
                    "MXC takes only Unicode variables, and `{shown}` isn't"
                )),
            }
        })
        .collect()
}

/// `argument` quoted for a Windows command line, as a program's C runtime
/// splits it back: in quotes when it is empty or holds a space, a tab or a
/// quote, with the backslashes before a quote doubled.
fn quoted(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']) {
        return argument.to_owned();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for c in argument.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                quoted.extend(iter::repeat_n('\\', backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            c => {
                quoted.extend(iter::repeat_n('\\', backslashes));
                quoted.push(c);
                backslashes = 0;
            }
        }
    }
    quoted.extend(iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

/// What Windows says of a drive letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drive {
    /// A local drive that can be read now, whose file system keeps
    /// permissions, as NTFS does.
    Ready,
    /// A local drive that can be read now, whose file system keeps no
    /// permissions, such as a disc or a FAT or exFAT stick.
    WithoutPermissions,
    /// A local ReFS drive, such as a Dev Drive, whose root Windows won't
    /// give a container: it refuses to build one with `ERROR_INVALID_DRIVE`.
    ReFs,
    /// A local drive with nothing to read, such as an empty DVD drive or
    /// card reader.
    NotReady,
    Remote,
}

/// The roots of `drives` a container reads: the local drives that are
/// ready, since MXC won't start a container given one that isn't, and keep
/// permissions, since a container is refused a drive that doesn't, other
/// than a ReFS drive's, which Windows refuses too.
fn readable(drives: impl IntoIterator<Item = (String, Drive)>) -> Vec<String> {
    drives
        .into_iter()
        .filter(|(_, drive)| *drive == Drive::Ready)
        .map(|(root, _)| root)
        .collect()
}

/// The root of the first ReFS drive among `drives` that one of `paths` is
/// on, if any.
fn on_refs(paths: &[&Path], drives: &[(String, Drive)]) -> Option<String> {
    paths.iter().copied().filter_map(root).find(|root| {
        drives
            .iter()
            .any(|(drive, kind)| drive == root && *kind == Drive::ReFs)
    })
}

/// The root of the drive `path` names, as [`drives`] spells it: `V:\` for
/// both `v:\work` and `\\?\V:\work`.
fn root(path: &Path) -> Option<String> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            Some(format!("{}:\\", char::from(letter.to_ascii_uppercase())))
        }
        _ => None,
    }
}

/// Each of Windows's drive letters, as its root, and what Windows says of
/// it.
#[expect(
    unsafe_code,
    reason = "GetLogicalDrives, GetDriveTypeW and GetVolumeInformationW, the only way Windows lists its drives and tells a network one, one with nothing in it, one whose file system keeps no permissions or a ReFS one, each reading only a null-terminated string and writing only a flags word and a file system's name that outlive the call; and SetThreadErrorMode, Microsoft's way to make a check of an empty drive fail instead of opening a \"There is no disk in the drive\" box that would hold up the session's start"
)]
fn drives() -> Vec<(String, Drive)> {
    use windows::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE,
    };
    use windows::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
    use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;
    let mut previous = THREAD_ERROR_MODE::default();
    // SAFETY: `previous` outlives the call that writes it.
    let quiet =
        unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&raw mut previous)) }.is_ok();
    // SAFETY: takes nothing and returns a bit mask.
    let mask = unsafe { GetLogicalDrives() };
    let drives = (0..26_u8)
        .filter(|letter| mask & (1 << letter) != 0)
        .map(|letter| {
            let root = format!("{}:\\", char::from(b'A' + letter));
            let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
            let path = PCWSTR(wide.as_ptr());
            let mut flags = 0;
            let mut system = [0_u16; 32];
            // SAFETY: `wide` is null-terminated, `flags` is a `u32` and
            // `system` a buffer whose length the binding passes, and all
            // live past the calls; the second writes only `flags` and
            // `system`.
            let drive = if unsafe { GetDriveTypeW(path) } == DRIVE_REMOTE {
                Drive::Remote
            } else if unsafe {
                GetVolumeInformationW(
                    path,
                    None,
                    None,
                    None,
                    Some(&raw mut flags),
                    Some(&mut system),
                )
            }
            .is_err()
            {
                Drive::NotReady
            } else if flags & FILE_PERSISTENT_ACLS == 0 {
                Drive::WithoutPermissions
            } else if String::from_utf16_lossy(&system).trim_end_matches('\0') == "ReFS" {
                Drive::ReFs
            } else {
                Drive::Ready
            };
            (root, drive)
        })
        .collect();
    if quiet {
        // SAFETY: gives Windows back the mode it had, and asks for nothing.
        // Should that fail, the thread only stays quiet about empty drives.
        unsafe { SetThreadErrorMode(previous, None) }.ok();
    }
    drives
}

/// When this `openclank` is the launcher, runs the command its request names
/// in the container and gives the code the command exited with, or why it
/// couldn't run; `None` for any other `openclank`.
pub(crate) fn launched() -> Option<Result<i32, String>> {
    (std::env::args_os().nth(1).as_deref() == Some(OsStr::new(LAUNCH))).then(launch_requested)
}

fn launch_requested() -> Result<i32, String> {
    let request = std::env::var(REQUEST).map_err(|error| format!("{REQUEST}: {error}"))?;
    let request: Request =
        serde_json::from_str(&request).map_err(|error| format!("{REQUEST}: {error}"))?;
    let environment = environment(std::env::vars_os())?;
    let mut options = SpawnExtendedOptions::default();
    options.stdio = SpawnStdio::Inherit;
    let mut child = v1::spawn_with_extended_options(container(&request, environment), options)
        .map_err(|error| error.to_string())?;
    match child.wait().map_err(|error| error.to_string())? {
        WaitResult::Exited(code) => Ok(code),
        WaitResult::TimedOut => Err("the sandboxed command timed out".to_owned()),
    }
}

/// `doctor`'s line on the sandbox: whether a command runs in it here, with
/// the `network` or without, tried in an empty temp folder.
pub(crate) fn status(network: bool) -> String {
    status_line(network, |temp| {
        Sandbox::find(None, temp, temp, &[], network)?.probe()
    })
}

#[cfg(test)]
mod tests;
