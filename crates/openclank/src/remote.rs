//! Using a session from your phone: the settings, the computer's identity
//! and the relay's token, the connection to the relay, and a relay on this
//! computer for a tunnel, which runs while remote is on.

mod connection;
mod identity;
mod owner;
mod page;
pub(crate) mod phones;
mod reach;
mod settings;

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use openclank_core::redact::Redactor;
use openclank_noise::{Event, Link, PublicKey, ROOM_LENGTH, Update, hex};
use openclank_tui::{Asking, Offered, PhoneScreen, Remote, RemoteState};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use self::connection::{Desk, Joining, Pairing, ToPhone, lock};
use self::identity::{Kept, Secrets};
use self::owner::Owner;
use self::page::Offer;
use self::phones::Forget;
use self::settings::Line;
pub(crate) use self::settings::{RawRemote, Relay, Settings, SettingsError};
use crate::config;
use crate::keys::{self, Keychain};

/// What `openclank remote` does.
#[derive(Debug, clap::Subcommand)]
pub(crate) enum Action {
    /// Forgets a paired phone, or every one with `--all`; one connected to a
    /// session is cut off at once.
    Forget {
        /// The phone's name, as `/remote` lists it.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        name: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

/// Runs `action` and says what it did.
pub(crate) fn main(action: &Action) -> ExitCode {
    let Action::Forget { name, all: _ } = action;
    let which = name.as_deref().map_or(Forget::All, Forget::Named);
    let said = crate::paths::config_dir()
        .ok_or(ForgetError::NoConfigDir)
        .and_then(|dir| forget(keys::os_keychain().as_ref(), &dir, which))
        .and_then(|gone| forgotten(which, &gone));
    let written = match &said {
        Ok(said) => writeln!(io::stdout().lock(), "{said}"),
        Err(why) => writeln!(io::stderr().lock(), "openclank: {why}"),
    };
    if said.is_ok() && written.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Why no phone was forgotten.
#[derive(Debug, thiserror::Error)]
enum ForgetError {
    #[error("there is no configuration directory; set OPENCLANK_CONFIG_DIR or HOME")]
    NoConfigDir,
    #[error("no paired phone is named `{0}`")]
    NotPaired(String),
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Phones(#[from] phones::PhonesError),
}

/// Forgets the phones `which` names in the configuration directory `dir`,
/// with their pre-shared keys, kept where `[remote] secrets` says; says
/// which went.
fn forget(
    keychain: &dyn Keychain,
    dir: &Path,
    which: Forget<'_>,
) -> Result<Vec<phones::Phone>, ForgetError> {
    let secrets = Secrets::new(keychain, dir, kept_in(dir)?);
    Ok(phones::forget(dir, &secrets, which)?)
}

/// Where the remote's secrets are kept, as `[remote] secrets` in the
/// configuration in `dir` records it.
fn kept_in(dir: &Path) -> Result<Option<Kept>, config::ConfigError> {
    Ok(config::load(dir, None)?
        .and_then(|config| config.remote)
        .and_then(|settings| settings.kept))
}

/// What forgetting `which` says, with `gone` the phones that went; naming
/// a phone that isn't paired is an error.
fn forgotten(which: Forget<'_>, gone: &[phones::Phone]) -> Result<String, ForgetError> {
    match (which, gone) {
        (Forget::Named(name), []) => Err(ForgetError::NotPaired(name.to_owned())),
        (Forget::All, []) => Ok("No phone is paired.".to_owned()),
        (_, gone) => {
            let names: Vec<&str> = gone.iter().map(|phone| phone.name.as_str()).collect();
            Ok(format!(
                "Forgot {}; a phone pairs again from /remote.",
                names.join(", ")
            ))
        }
    }
}

/// Why remote can't be turned on, as the transcript says it.
#[derive(Debug, thiserror::Error)]
enum RemoteError {
    #[error(
        "Paste your relay's line after /remote: the address and secret `openclank relay --domain` printed, or `local` and your tunnel's https address."
    )]
    NoLine,
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error(transparent)]
    Secret(#[from] identity::SecretError),
    #[error(transparent)]
    Phones(#[from] phones::PhonesError),
    #[error("remote: {0}")]
    Io(#[from] io::Error),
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
    state: watch::Receiver<RemoteState>,
    desk: Arc<Mutex<Desk>>,
    answers: mpsc::UnboundedSender<(Asking, bool)>,
    to_phone: mpsc::UnboundedSender<(u64, ToPhone)>,
    events: mpsc::UnboundedReceiver<(u64, Event)>,
    /// What each code asked for makes, as it's made.
    offers: mpsc::UnboundedSender<Offered>,
    offered: mpsc::UnboundedReceiver<Offered>,
    /// The page your phone opens, which the QR code links to.
    address: Url,
    relay: Relay,
    room: [u8; ROOM_LENGTH],
    computer: PublicKey,
    /// Where the remote's secrets are kept, as `[remote] secrets` records.
    kept: Option<Kept>,
    /// The attachment updates went to last, and the last one's number,
    /// which counts from 1 on each attachment, whichever session draws.
    sent: (u64, u64),
}

/// The relay this process runs for a tunnel, in one place for the whole
/// process, so that a hang-up's exit, which runs no guard, can stop it.
static LOCAL_RELAY: Mutex<Option<Child>> = Mutex::new(None);

/// The relay this computer runs for a tunnel while remote is on, started
/// when it isn't running and stopped when this goes.
pub(crate) struct LocalRelay {
    port: u16,
    /// The process this started, the one its guard may stop: a relay a
    /// newer session started after it is that session's.
    started: Option<u32>,
}

impl LocalRelay {
    /// The relay on `port`, not started yet.
    const fn on(port: u16) -> Self {
        Self {
            port,
            started: None,
        }
    }

    /// Starts `openclank relay --local` on the port unless the one this
    /// started is running. One that can't take the port, held by another
    /// session's relay, exits, and is started again at the next attempt.
    ///
    /// # Errors
    ///
    /// Returns why it couldn't be started.
    pub(crate) fn ensure(&mut self) -> io::Result<()> {
        let mut slot = LOCAL_RELAY.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(child) = slot.as_mut()
            && Some(child.id()) == self.started
            && child.try_wait()?.is_none()
        {
            return Ok(());
        }
        end(slot.take());
        let child = Command::new(std::env::current_exe()?)
            .args(["relay", "--local", "--port", &self.port.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        self.started = Some(child.id());
        *slot = Some(child);
        Ok(())
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        let mut slot = LOCAL_RELAY.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().map(Child::id) == self.started {
            end(slot.take());
        }
    }
}

/// Stops the relay this process runs for a tunnel, if it runs one, as the
/// process ends on a hang-up without dropping what holds it.
pub(crate) fn stop_local_relay() {
    end(LOCAL_RELAY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take());
}

/// Ends `relay` and waits for it; one that has stopped already has nothing
/// to end.
fn end(relay: Option<Child>) {
    if let Some(mut relay) = relay {
        let _ = relay.kill();
        let _ = relay.wait();
    }
}

impl Runner {
    /// Sends `message` to the phone attached as `attachment`.
    fn send(&self, attachment: u64, message: ToPhone) {
        if let Some(on) = &self.on {
            // A connection that has ended has no phone to send it to.
            let _ = on.to_phone.send((attachment, message));
        }
    }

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
    fn start(&mut self, line: Option<Line>) -> Result<(), RemoteError> {
        let configured = config::load(&self.config, None)?.and_then(|config| config.remote);
        let kept = configured.as_ref().and_then(|settings| settings.kept);
        let pasted = line.is_some();
        let (mut settings, secret) = match line {
            Some(line) => (line.settings, line.secret),
            None => (configured.ok_or(RemoteError::NoLine)?, None),
        };
        let secrets = Secrets::new(self.keychain.as_ref(), &self.config, kept);
        if let Some(secret) = &secret {
            secrets.set_token(secret)?;
        }
        let identity = secrets.identity()?;
        let paired = phones::pre_shared(&self.config, &secrets)?;
        let (secret, local) = match settings.relay {
            Relay::Server(_) => (secrets.token()?.ok_or(RemoteError::NoLine)?, None),
            Relay::Local(port) => {
                let secret = secrets.local_secret()?;
                crate::relay::keep_local_secret(&self.data, &secret)?;
                (secret, Some(LocalRelay::on(port)))
            }
        };
        settings.kept = secrets.kept_in();
        if pasted || settings.kept != kept {
            settings::write(&self.config, &settings)?;
        }
        let owner = Owner::claim(&self.data)?;
        let room = hex(&identity.room);
        let joining = Joining {
            address: settings.relay.session(&room),
            secret,
        };
        let (sender, state) = watch::channel(RemoteState::Connecting);
        let stop = CancellationToken::new();
        let desk = Arc::new(Mutex::new(Desk {
            paired,
            ..Desk::default()
        }));
        let (answers, answered) = mpsc::unbounded_channel();
        let (to_phone, for_phone) = mpsc::unbounded_channel();
        let (sent, events) = mpsc::unbounded_channel();
        let (offers, offered) = mpsc::unbounded_channel();
        let computer = *identity.keys.public();
        let pairing = Pairing {
            keys: identity.keys,
            dir: self.config.clone(),
            desk: Arc::clone(&desk),
            answers: answered,
            to_phone: for_phone,
            events: sent,
            attachments: 0,
        };
        self.runtime.spawn(connection::run(
            joining,
            local,
            owner,
            pairing,
            sender,
            stop.clone(),
        ));
        self.on = Some(On {
            stop,
            state,
            desk,
            answers,
            to_phone,
            events,
            offers,
            offered,
            address: settings.address,
            relay: settings.relay,
            room: identity.room,
            computer,
            kept: settings.kept,
            sent: (0, 0),
        });
        Ok(())
    }
}

impl Remote for Runner {
    fn turn_on(&mut self, line: Option<&str>) -> Result<(), String> {
        // A line that isn't one leaves a working remote on.
        let line = line
            .map(Line::parse)
            .transpose()
            .map_err(|error| error.to_string())?;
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
            .map_or(RemoteState::Off, |on| *on.state.borrow())
    }

    fn offer(&mut self) -> Result<(), String> {
        let on = self.on.as_ref().ok_or("Remote is off.")?;
        let state = on.state.clone();
        let (address, relay) = (on.address.clone(), on.relay.clone());
        let (desk, offers) = (Arc::clone(&on.desk), on.offers.clone());
        let (room, computer) = (on.room, on.computer);
        let making = async move {
            let link = || {
                let offer = Offer::new()?;
                let link = Link {
                    room,
                    computer,
                    secret: offer.secret.clone(),
                };
                lock(&desk).offer = Some(offer);
                Ok(format!("{address}#{}", link.fragment()))
            };
            reach::offer(state, &address, &relay, link, &offers).await;
        };
        self.runtime
            .spawn(on.stop.clone().run_until_cancelled_owned(making));
        Ok(())
    }

    fn offered(&mut self) -> Option<Offered> {
        self.on.as_mut()?.offered.try_recv().ok()
    }

    fn asking(&self) -> Option<Asking> {
        let desk = lock(&self.on.as_ref()?.desk);
        desk.asking.as_ref().map(|(asking, _)| asking.clone())
    }

    fn answer(&mut self, asking: &Asking, yes: bool) {
        if let Some(on) = &self.on {
            let secrets = Secrets::new(self.keychain.as_ref(), &self.config, on.kept);
            connection::answer(&on.desk, &on.answers, &secrets, &self.config, asking, yes);
        }
    }

    fn problem(&self) -> Option<String> {
        lock(&self.on.as_ref()?.desk).problem.clone()
    }

    fn phones(&self) -> Result<Vec<String>, String> {
        let phones = phones::read(&self.config).map_err(|error| error.to_string())?;
        Ok(phones.into_iter().map(|phone| phone.name).collect())
    }

    fn forget(&mut self, phone: &str) -> Result<(), String> {
        let gone = forget(self.keychain.as_ref(), &self.config, Forget::Named(phone))
            .map_err(|error| error.to_string())?;
        if let Some(on) = &self.on {
            let mut desk = lock(&on.desk);
            for key in gone.iter().filter_map(phones::Phone::key) {
                desk.paired.remove(&key);
            }
        }
        Ok(())
    }

    fn phone(&self) -> Option<PhoneScreen> {
        lock(&self.on.as_ref()?.desk).phone
    }

    fn show(&mut self, attachment: u64, mut update: Update) -> u64 {
        let Some(on) = self.on.as_mut() else {
            return 0;
        };
        if on.sent.0 != attachment {
            on.sent = (attachment, 0);
        }
        on.sent.1 += 1;
        let number = on.sent.1;
        update.number = number;
        self.send(attachment, ToPhone::Update(update));
        number
    }

    fn events(&mut self) -> Vec<(u64, Event)> {
        let Some(on) = self.on.as_mut() else {
            return Vec::new();
        };
        std::iter::from_fn(|| on.events.try_recv().ok()).collect()
    }

    fn confirm(&mut self, attachment: u64, number: u64) {
        self.send(attachment, ToPhone::Taken(number));
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.turn_off();
    }
}

/// The host `address` names as a socket and a certificate take it: an IPv6
/// address without the brackets a URL writes it in.
fn host(address: &Url) -> Option<String> {
    match address.host()? {
        Host::Ipv6(ip) => Some(ip.to_string()),
        host => Some(host.to_string()),
    }
}

/// Adds the relays' secrets kept in the configuration directory `dir` to
/// `redactor`, as an endpoint's key joins it, so a secret pasted into
/// `/remote` is masked in the records, the transcript and any output from
/// the next session on. A configuration that can't be read is the launch's
/// to report, and a secret too short or long to mask was never kept.
pub(crate) fn mask_kept_secrets(keychain: &dyn Keychain, dir: &Path, redactor: &mut Redactor) {
    let kept = kept_in(dir).ok().flatten();
    for secret in Secrets::new(keychain, dir, kept).kept() {
        let _ = redactor.add_key(&secret);
    }
}

#[cfg(test)]
mod tests;
