//! The remote's settings, `[remote]` in your own configuration: the address
//! your phone opens, and the relay the session joins, your server's or one
//! the session starts on this computer behind a tunnel. The relay's line
//! that `/remote` takes sets them.

use std::path::Path;

use serde::Deserialize;
use toml_edit::{Item, Table, value};
use url::Url;

use super::identity::Kept;
use crate::config::{ConfigError, edit};

/// The port a relay on this computer serves by default.
pub(crate) const DEFAULT_PORT: u16 = 7443;

/// Where the phone goes and where the session joins it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    /// The page your phone opens: an `https` address.
    pub(crate) address: Url,
    pub(crate) relay: Relay,
    /// Where the remote's secrets are kept; `None` until the first is.
    pub(crate) kept: Option<Kept>,
}

/// The relay a session joins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Relay {
    /// Your server's, at this `wss` address.
    Server(Url),
    /// One the session starts on this computer, serving this port to a
    /// tunnel in front of it.
    Local(u16),
}

impl Relay {
    /// The address the session's WebSocket opens for `room`, in hex.
    pub(crate) fn session(&self, room: &str) -> String {
        match self {
            Self::Server(url) => {
                format!("{}/session?room={room}", url.as_str().trim_end_matches('/'))
            }
            Self::Local(port) => format!("ws://127.0.0.1:{port}/session?room={room}"),
        }
    }
}

/// `[remote]` as it is spelled.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RawRemote {
    address: Option<String>,
    relay: Option<String>,
    port: Option<u16>,
    secrets: Option<Kept>,
}

/// Why a relay's line or `[remote]` can't be used.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SettingsError {
    #[error("`{0}` isn't an https address your phone can open")]
    Address(String),
    #[error("`{0}` isn't a relay: write a wss:// address, or \"local\"")]
    Relay(String),
    #[error("`[remote]` needs both `address` and `relay`")]
    Incomplete,
    #[error("`port` is for `relay = \"local\"` only")]
    Port,
    #[error(
        "paste the line your relay printed, its address and secret, or `local` and your tunnel's https address"
    )]
    Line,
}

impl RawRemote {
    /// The settings `[remote]` holds; `None` when it holds none.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError`] when they can't be used.
    pub(crate) fn settings(&self) -> Result<Option<Settings>, SettingsError> {
        let (address, relay) = match (&self.address, &self.relay) {
            (None, None) if self.port.is_none() && self.secrets.is_none() => return Ok(None),
            (Some(address), Some(relay)) => (address, relay),
            _ => return Err(SettingsError::Incomplete),
        };
        let relay = match (relay.as_str(), self.port) {
            ("local", port) => Relay::Local(port.unwrap_or(DEFAULT_PORT)),
            (_, Some(_)) => return Err(SettingsError::Port),
            (relay, None) => Relay::Server(
                Url::parse(relay)
                    .ok()
                    .filter(|url| url.scheme() == "wss" && url.host().is_some())
                    .ok_or_else(|| SettingsError::Relay(relay.to_owned()))?,
            ),
        };
        Ok(Some(Settings {
            address: page(address)?,
            relay,
            kept: self.secrets,
        }))
    }
}

/// What a line pasted into `/remote` sets: the settings, and for your own
/// server its relay's secret.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) settings: Settings,
    /// `None` for a relay on this computer, which tells its own.
    pub(crate) secret: Option<String>,
}

impl Line {
    /// The line `text` is: `<address> <secret>`, as `openclank relay
    /// --domain` prints it, or `local <address>`, your tunnel's.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError`] when it's neither.
    pub(crate) fn parse(text: &str) -> Result<Self, SettingsError> {
        let words: Vec<&str> = text.split_whitespace().collect();
        match words.as_slice() {
            ["local", address] => Ok(Self {
                settings: Settings {
                    address: page(address)?,
                    relay: Relay::Local(DEFAULT_PORT),
                    kept: None,
                },
                secret: None,
            }),
            [address, secret] if is_secret(secret) => {
                let address = page(address)?;
                let mut relay = address.clone();
                relay
                    .set_scheme("wss")
                    .map_err(|()| SettingsError::Address(address.to_string()))?;
                Ok(Self {
                    settings: Settings {
                        address,
                        relay: Relay::Server(relay),
                        kept: None,
                    },
                    secret: Some((*secret).to_owned()),
                })
            }
            _ => Err(SettingsError::Line),
        }
    }
}

/// Writes `settings` as `[remote]` in the configuration in `dir`.
///
/// # Errors
///
/// Returns [`ConfigError`] when the configuration can't be read or
/// written.
pub(crate) fn write(dir: &Path, settings: &Settings) -> Result<(), ConfigError> {
    let mut table = Table::new();
    table.insert("address", value(settings.address.as_str()));
    match &settings.relay {
        Relay::Server(url) => {
            table.insert("relay", value(url.as_str()));
        }
        Relay::Local(port) => {
            table.insert("relay", value("local"));
            table.insert("port", value(i64::from(*port)));
        }
    }
    if let Some(kept) = settings.kept {
        table.insert("secrets", value(kept.name()));
    }
    edit::rewrite(dir, |document| {
        document.insert("remote", Item::Table(table));
        Ok(())
    })
    .map(drop)
}

/// `text` as the page's address: browsers allow its cryptography only over
/// HTTPS.
fn page(text: &str) -> Result<Url, SettingsError> {
    Url::parse(text)
        .ok()
        .filter(|url| url.scheme() == "https" && url.host().is_some())
        .ok_or_else(|| SettingsError::Address(text.to_owned()))
}

/// Whether `word` is a relay's secret as it prints one: 64 hex digits.
fn is_secret(word: &str) -> bool {
    word.len() == 64 && word.bytes().all(|byte| byte.is_ascii_hexdigit())
}
