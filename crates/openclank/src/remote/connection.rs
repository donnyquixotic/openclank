//! The session's connection to the relay: a WebSocket to the computer's
//! room, with the relay's token, opened again a while after it drops, until
//! remote is turned off, the relay refuses this computer, or another session
//! on this computer takes remote over.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::ConfigVerifierExt as _;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::{self, http};
use tokio_tungstenite::{WebSocketStream, client_async};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::LocalRelay;
use super::owner::Owner;

/// The first wait before opening the connection again; each failure
/// doubles it, up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_secs(1);

/// The longest wait before opening the connection again.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How often a held connection looks at who has remote.
const OWNED: Duration = Duration::from_secs(1);

/// How long opening the connection may take.
const OPENING: Duration = Duration::from_secs(15);

/// What the connection is doing, which the status line shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Connecting,
    /// Joined to the room, waiting for a phone.
    Connected,
    /// The relay can't be reached; it's tried again.
    Unreachable,
    /// The relay refused the token, so it isn't tried again.
    Refused,
    /// Another session on this computer took remote over.
    Moved,
}

/// Where the session joins its room, and how it proves itself.
#[derive(Clone, Debug)]
pub(crate) struct Joining {
    /// The room's address at the relay: `wss://…/session?room=…`, or `ws://`
    /// on this computer.
    pub(crate) address: String,
    /// The relay's secret, presented as a bearer token.
    pub(crate) secret: String,
}

/// Why the connection couldn't be opened.
enum Failure {
    Refused,
    Unreachable,
}

/// Keeps the connection `joining` describes open, saying what it does on
/// `state`, until `stop` fires, the relay refuses it, or `owner` has moved.
/// Ownership is checked before every attempt, so a session another has
/// taken remote from never takes the room back. With `local`, the relay on
/// this computer is started again before an attempt whenever it isn't
/// running, as when the session it took remote from has just stopped its
/// own; it stops when this ends.
pub(crate) async fn run(
    joining: Joining,
    mut local: Option<LocalRelay>,
    owner: Owner,
    state: watch::Sender<State>,
    stop: CancellationToken,
) {
    let mut wait = FIRST_WAIT;
    loop {
        if owner.moved() {
            state.send_replace(State::Moved);
            return;
        }
        state.send_replace(State::Connecting);
        let started = local.as_mut().map_or(Ok(()), LocalRelay::ensure);
        let opened = match started {
            Ok(()) => {
                stop.run_until_cancelled(tokio::time::timeout(OPENING, open(&joining)))
                    .await
            }
            Err(_) => Some(Ok(Err(Failure::Unreachable))),
        };
        match opened {
            None => return,
            Some(Ok(Ok(socket))) => {
                state.send_replace(State::Connected);
                wait = FIRST_WAIT;
                stop.run_until_cancelled(held(socket, &owner)).await;
            }
            Some(Ok(Err(Failure::Refused))) => {
                state.send_replace(State::Refused);
                return;
            }
            Some(Ok(Err(Failure::Unreachable)) | Err(_)) => {
                state.send_replace(State::Unreachable);
            }
        }
        if stop
            .run_until_cancelled(tokio::time::sleep(wait))
            .await
            .is_none()
        {
            return;
        }
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// Holds `socket` open until the relay ends it or `owner` has moved, which
/// is looked at every [`OWNED`], since a session that took remote over may
/// have joined another relay; what a page sends waits for pairing.
async fn held<S: AsyncRead + AsyncWrite + Unpin>(mut socket: WebSocketStream<S>, owner: &Owner) {
    let mut looked = tokio::time::interval(OWNED);
    loop {
        tokio::select! {
            message = socket.next() => {
                if !matches!(message, Some(Ok(_))) {
                    return;
                }
            }
            _ = looked.tick() => {
                if owner.moved() {
                    return;
                }
            }
        }
    }
}

/// The socket a WebSocket to `joining`'s address opens: over TLS for a
/// `wss` address, verified as the system verifies certificates.
async fn open(
    joining: &Joining,
) -> Result<WebSocketStream<impl AsyncRead + AsyncWrite + Unpin>, Failure> {
    let url = Url::parse(&joining.address).map_err(|_| Failure::Unreachable)?;
    let host = url.host_str().ok_or(Failure::Unreachable)?.to_owned();
    let port = url.port_or_known_default().ok_or(Failure::Unreachable)?;
    let mut request = joining
        .address
        .as_str()
        .into_client_request()
        .map_err(|_| Failure::Unreachable)?;
    let bearer = http::HeaderValue::from_str(&format!("Bearer {}", joining.secret))
        .map_err(|_| Failure::Refused)?;
    request
        .headers_mut()
        .insert(http::header::AUTHORIZATION, bearer);
    let tcp = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|_| Failure::Unreachable)?;
    let stream = if url.scheme() == "wss" {
        let config = ClientConfig::with_platform_verifier().map_err(|_| Failure::Unreachable)?;
        let name = ServerName::try_from(host).map_err(|_| Failure::Unreachable)?;
        let tls = TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|_| Failure::Unreachable)?;
        tokio_util::either::Either::Left(tls)
    } else {
        tokio_util::either::Either::Right(tcp)
    };
    match client_async(request, stream).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(response))
            if response.status() == StatusCode::UNAUTHORIZED =>
        {
            Err(Failure::Refused)
        }
        Err(_) => Err(Failure::Unreachable),
    }
}
