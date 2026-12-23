//! Seatbelt, the macOS sandbox: `sandbox-exec` runs each command under a
//! deny-by-default profile that reads everything and writes only the two
//! writable places, outside the protected paths. It refuses connecting to
//! any socket, the loopback's included, unless your configuration shares your
//! network, and Unix sockets either way. Apple Events and launch services are
//! out of reach.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use super::{NotRun, Sandbox, Unavailable, real, status_line};
use crate::command::environment::Environment;
use crate::command::runner::{Launch, Reach};

/// Seatbelt's launcher, where macOS installs it and nothing else can.
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// What every command may do. Later rules win over earlier ones.
const PROFILE: &str = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target same-sandbox))
(allow sysctl-read)
(allow mach-lookup
  (global-name "com.apple.system.logger")
  (global-name "com.apple.system.notification_center"))
(allow file-read*)
(allow file-write-data (require-all (path "/dev/null") (vnode-type CHARACTER-DEVICE)))
(allow file-write* (subpath (param "WORKSPACE")) (subpath (param "TEMP")))
; These two change a file through a descriptor opened only for reading.
(deny system-fcntl (fcntl-command 80 110))
"#;

/// What the network setting adds: the network in and out, the mach services
/// TLS trust and DNS configuration use, as Codex lists them, and name
/// lookup's one socket.
const NETWORK: &str = r#"(allow network-outbound (remote ip "*:*"))
(allow network-inbound (local ip "*:*"))
(allow network-bind (local ip "*:*"))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
(allow system-socket (require-all (socket-domain AF_SYSTEM) (socket-protocol 2)))
(allow mach-lookup
  (global-name "com.apple.bsd.dirhelper")
  (global-name "com.apple.system.opendirectoryd.membership")
  (global-name "com.apple.SecurityServer")
  (global-name "com.apple.networkd")
  (global-name "com.apple.ocspd")
  (global-name "com.apple.trustd.agent")
  (global-name "com.apple.TrustEvaluationAgent")
  (global-name "com.apple.SystemConfiguration.DNSConfiguration")
  (global-name "com.apple.SystemConfiguration.configd"))
"#;

impl Sandbox {
    /// The sandbox for `workspace` and `temp`, run by `sandbox-exec`, its
    /// commands sharing your network when `network` says. Unlike
    /// bubblewrap's, the launcher isn't looked for on `path`.
    ///
    /// # Errors
    ///
    /// Never, here; bubblewrap's can fail.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as bubblewrap's, which can fail"
    )]
    pub(crate) fn find(
        _path: Option<&OsStr>,
        workspace: &Path,
        temp: &Path,
        own: &[PathBuf],
        network: bool,
    ) -> Result<Self, Unavailable> {
        Ok(Self {
            launcher: PathBuf::from(SANDBOX_EXEC),
            workspace: real(workspace),
            temp: real(temp),
            own: own.to_vec(),
            network: Arc::new(network.into()),
            lock: None,
        })
    }

    /// The sandbox's name, once a command ran in it.
    ///
    /// # Errors
    ///
    /// Returns [`Unavailable::NotRun`] when the command could not start,
    /// and [`Unavailable::Seatbelt`] with its first line of complaint for
    /// any other failure.
    pub(crate) fn probe(&self) -> Result<String, Unavailable> {
        let mut launch = self.launch(Path::new("/bin/sh"), "true", &Environment::new([], &[]))?;
        let ran = launch
            .command
            .stdin(Stdio::null())
            .output()
            .map_err(|error| Unavailable::Seatbelt(error.to_string()))?;
        if ran.status.success() {
            return Ok("Seatbelt".to_owned());
        }
        let stderr = String::from_utf8_lossy(&ran.stderr);
        let complaint = stderr.lines().next().unwrap_or_default().trim();
        Err(Unavailable::Seatbelt(complaint.to_owned()))
    }

    /// `shell -c command` in this sandbox, in the workspace with
    /// `environment` and `$TMPDIR` at the temp directory.
    ///
    /// # Errors
    ///
    /// Returns [`NotRun::Linked`] when a protected folder is reached through
    /// a link a command could change, [`NotRun::Missing`] when a file of
    /// OpenClank's own is a link to one a command could make,
    /// and [`NotRun::NoGit`] when a missing `.git` can't be stood in for.
    pub(in crate::command) fn launch(
        &self,
        shell: &Path,
        command: &str,
        environment: &Environment,
    ) -> Result<Launch, NotRun> {
        let protected = self.protected()?;
        let mut profile = PROFILE.to_owned();
        if self.network() {
            profile.push_str(NETWORK);
        }
        let mut places = vec![
            ("WORKSPACE".to_owned(), self.workspace.as_path()),
            ("TEMP".to_owned(), &self.temp),
        ];
        let read_only = protected.iter().enumerate().map(|(index, path)| {
            let key = format!("PROTECTED_{index}");
            let rule = format!("(deny file-write* (subpath (param \"{key}\")))\n");
            (key, rule, path.as_path())
        });
        // Renaming or removing a writable place, or a folder between one and
        // a protected path, would move that path away from its rule, and a
        // rename is an unlink of its old name.
        let pinned = self.pinned(&protected);
        let places_and_pinned = [self.workspace.as_path(), &self.temp]
            .into_iter()
            .chain(pinned);
        let fixed = places_and_pinned.enumerate().map(|(index, path)| {
            let key = format!("PINNED_{index}");
            let rule = format!(
                "(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal (param \"{key}\"))))\n"
            );
            (key, rule, path)
        });
        for (key, rule, path) in read_only.chain(fixed) {
            profile.push_str(&rule);
            places.push((key, path));
        }
        let mut launched = Command::new(&self.launcher);
        launched.arg("-p").arg(profile);
        for (key, path) in places {
            let mut define = OsString::from(format!("-D{key}="));
            define.push(path);
            launched.arg(define);
        }
        launched
            .arg("--")
            .arg(shell)
            .arg("-c")
            .arg(command)
            .current_dir(&self.workspace)
            .env_clear()
            .envs(environment.variables())
            .env("TMPDIR", &self.temp);
        Ok(Launch {
            command: launched,
            reach: Reach::Group,
        })
    }
}

/// `doctor`'s line on the sandbox: whether a command runs in it here, with
/// the `network` or without, tried in an empty temp directory.
pub(crate) fn status(network: bool) -> Result<String, String> {
    status_line(network, |temp| {
        Sandbox::find(None, temp, temp, &[], network)?.probe()
    })
}
