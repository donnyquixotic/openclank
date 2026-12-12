//! Whether a QR code's page can be reached: once the relay has answered the
//! attempt to join it, the page's address is opened once from this computer
//! with a plain GET, which follows no redirect. What it finds goes with the
//! code and never holds it back, since a phone may reach a name this
//! computer can't.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Empty;
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use openclank_tui::RemoteState;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::ConfigVerifierExt as _;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_rustls::TlsConnector;
use tokio_util::either::Either;
use url::{Position, Url};

use super::settings::Relay;

/// How long opening the page may take.
const OPENING: Duration = Duration::from_secs(5);

/// What a code whose page is at `address` says once `state` has left
/// connecting: that this computer can't reach `relay`, or couldn't open the
/// page and why, with what to do; `None` when the page answered, or remote
/// stopped meanwhile.
pub(crate) async fn unreached(
    mut state: watch::Receiver<RemoteState>,
    address: &Url,
    relay: &Relay,
) -> Option<String> {
    let answered = state
        .wait_for(|state| *state != RemoteState::Connecting)
        .await
        .map(|state| *state);
    match answered {
        Ok(RemoteState::Connected | RemoteState::Attached) => {}
        Ok(RemoteState::Unreachable) => {
            return Some(match relay {
                Relay::Server(relay) => {
                    format!("Remote can't reach the relay at {relay}; check that it's running.")
                }
                Relay::Local(port) => format!(
                    "Remote can't reach the relay it runs on this computer, on port {port}."
                ),
            });
        }
        // The status line says why remote stopped.
        Ok(
            RemoteState::Off | RemoteState::Connecting | RemoteState::Refused | RemoteState::Moved,
        )
        | Err(_) => return None,
    }
    let why = match tokio::time::timeout(OPENING, status(address)).await {
        Ok(Ok(status)) if status.is_success() || status.is_redirection() => return None,
        Ok(Ok(status)) => format!("it answered {}", status.as_u16()),
        Ok(Err(why)) => why,
        Err(_) => "it timed out".to_owned(),
    };
    let what = match relay {
        Relay::Local(_) => "start your tunnel",
        Relay::Server(_) => "check your relay",
    };
    Some(format!(
        "This computer couldn't open {address}: {why}. If your phone can't either, {what}."
    ))
}

/// The status `address` answers a plain GET with, or why it gave none.
async fn status(address: &Url) -> Result<StatusCode, String> {
    let host = address.host_str().ok_or("it names no host")?;
    let port = address.port_or_known_default().ok_or("it names no port")?;
    let tcp = TcpStream::connect((host, port))
        .await
        .map_err(|error| in_words(&error))?;
    let stream = if address.scheme() == "https" {
        let config = ClientConfig::with_platform_verifier().map_err(|error| error.to_string())?;
        let name = ServerName::try_from(host.to_owned()).map_err(|error| error.to_string())?;
        let tls = TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|error| in_words(&error))?;
        Either::Left(tls)
    } else {
        Either::Right(tcp)
    };
    let request = Request::get(&address[Position::BeforePath..Position::AfterQuery])
        .header(
            header::HOST,
            &address[Position::BeforeHost..Position::AfterPort],
        )
        .body(Empty::<Bytes>::new())
        .map_err(|error| error.to_string())?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| error.to_string())?;
    let mut connection = std::pin::pin!(connection);
    tokio::select! {
        response = sender.send_request(request) => response
            .map(|response| response.status())
            .map_err(|error| error.to_string()),
        ended = &mut connection => Err(ended.map_or_else(
            |error| error.to_string(),
            |()| "it closed the connection".to_owned(),
        )),
    }
}

/// `error` as a sentence says it.
fn in_words(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "connection refused".to_owned(),
        io::ErrorKind::TimedOut => "it timed out".to_owned(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests;
