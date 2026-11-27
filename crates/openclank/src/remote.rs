//! Using a session from your phone: the settings, the computer's identity
//! and the relay's token, the connection to the relay, and a relay on this
//! computer for a tunnel, which runs while remote is on.

mod connection;
mod identity;
mod owner;
mod settings;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use openclank_core::redact::Redactor;
use openclank_tui::{Remote, RemoteState};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use self::connection::{Joining, State};
use self::identity::Secrets;
use self::owner::Owner;
use self::settings::Line;
pub(crate) use self::settings::{RawRemote, Relay, Settings, SettingsError};
use crate::config;
use crate::keys::Keychain;

/// Why remote can't be turned on, as the transcript says it.
#[derive(Debug, thiserror::Error)]
enum RemoteError {
    #[error(
        "Paste your relay's line after /remote: the address and secret `openclank relay --domain` printed, or `local` and your tunnel's https address."
    )]
    NoLine,
    #[error(transparent)]
    Line(#[from] SettingsError),
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Secret(#[from] identity::SecretError),
    #[error("remote: {0}")]
    Io(#[from] std::io::Error),
}

/// The phone remote of one session.
pub(crate) struct Runner {
    /// The configuration directory: `[remote]` and the private files.
    config: PathBuf,
    /// The data directory: who has remote, and a local relay's token.
    data: PathBuf,
    keychain: Box<dyn Keychain>,
    runtime: Handle,
    on: Option<On>,
}

/// Remote while it's on.
struct On {
    stop: CancellationToken,
    state: watch::Receiver<State>,
}

/// The relay this computer runs for a tunnel while remote is on, started
/// when it isn't running and stopped when this goes.
pub(crate) struct LocalRelay {
    port: u16,
    child: Option<Child>,
}

impl LocalRelay {
    /// The relay on `port`, not started yet.
    const fn on(port: u16) -> Self {
        Self { port, child: None }
    }

    /// Starts `openclank relay --local` on the port unless it's running.
    /// One that can't take the port, held by another session's relay,
    /// exits, and is started again at the next attempt.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be started.
    pub(crate) fn ensure(&mut self) -> std::io::Result<()> {
        if let Some(child) = &mut self.child
            && child.try_wait()?.is_none()
        {
            return Ok(());
        }
        self.child = Some(
            Command::new(std::env::current_exe()?)
                .args(["relay", "--local", "--port", &self.port.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        Ok(())
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            // A relay that has already stopped has nothing to end.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Runner {
    pub(crate) fn new(
        config: PathBuf,
        data: PathBuf,
        keychain: Box<dyn Keychain>,
        runtime: Handle,
    ) -> Self {
        Self {
            config,
            data,
            keychain,
            runtime,
            on: None,
        }
    }

    /// Turns remote on with `line`, or the settings kept.
    fn start(&mut self, line: Option<&str>) -> Result<(), RemoteError> {
        let configured = config::load(&self.config, None)?.and_then(|config| config.remote);
        let kept = configured.as_ref().and_then(|settings| settings.kept);
        let (mut settings, secret) = match line {
            Some(text) => {
                let line = Line::parse(text)?;
                (line.settings, line.secret)
            }
            None => (configured.ok_or(RemoteError::NoLine)?, None),
        };
        let secrets = Secrets::new(self.keychain.as_ref(), &self.config, kept);
        if let Some(secret) = &secret {
            secrets.set_token(secret)?;
        }
        let identity = secrets.identity()?;
        let (secret, local) = match settings.relay {
            Relay::Server(_) => (secrets.token()?.ok_or(RemoteError::NoLine)?, None),
            Relay::Local(port) => {
                let secret = secrets.local_secret()?;
                crate::relay::keep_local_secret(&self.data, &secret)?;
                (secret, Some(LocalRelay::on(port)))
            }
        };
        settings.kept = secrets.kept_in();
        if line.is_some() || settings.kept != kept {
            settings::write(&self.config, &settings)?;
        }
        let owner = Owner::claim(&self.data)?;
        let room = hex(&identity.room);
        let joining = Joining {
            address: settings.relay.session(&room),
            secret,
        };
        let (sender, state) = watch::channel(State::Connecting);
        let stop = CancellationToken::new();
        self.runtime
            .spawn(connection::run(joining, local, owner, sender, stop.clone()));
        self.on = Some(On { stop, state });
        Ok(())
    }
}

impl Remote for Runner {
    fn turn_on(&mut self, line: Option<&str>) -> Result<(), String> {
        self.turn_off();
        self.start(line).map_err(|error| error.to_string())
    }

    fn turn_off(&mut self) {
        if let Some(on) = self.on.take() {
            on.stop.cancel();
        }
    }

    fn state(&self) -> RemoteState {
        self.on
            .as_ref()
            .map_or(RemoteState::Off, |on| match *on.state.borrow() {
                State::Connecting => RemoteState::Connecting,
                State::Connected => RemoteState::Connected,
                State::Unreachable => RemoteState::Unreachable,
                State::Refused => RemoteState::Refused,
                State::Moved => RemoteState::Moved,
            })
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.turn_off();
    }
}

/// Adds the relays' secrets kept in the configuration directory `dir` to
/// `redactor`, as an endpoint's key joins it, so a secret pasted into
/// `/remote` is masked in the records, the transcript and any output from
/// the next session on. A configuration that can't be read is the launch's
/// to report, and a secret too short or long to mask was never kept.
pub(crate) fn mask_kept_secrets(keychain: &dyn Keychain, dir: &Path, redactor: &mut Redactor) {
    let kept = config::load(dir, None)
        .ok()
        .flatten()
        .and_then(|config| config.remote)
        .and_then(|settings| settings.kept);
    for secret in Secrets::new(keychain, dir, kept).kept() {
        let _ = redactor.add_key(&secret);
    }
}

/// `bytes` in lowercase hex.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        // Writing to a `String` cannot fail.
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
mod tests;
