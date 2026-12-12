//! A QR code's offer and whether its page can be reached: the code is made
//! once the relay has answered the attempt to join it, and then, once the
//! session is joined, the page's address is opened once from this computer
//! with a plain GET, which follows no redirect. What that finds follows the
//! code and never holds it back, since a phone may reach a name this
//! computer can't.

use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Empty;
use hyper::{Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use openclank_tui::{Offered, RemoteState};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::ConfigVerifierExt as _;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsConnector;
use tokio_util::either::Either;
use url::{Host, Position, Url};

use super::settings::Relay;

/// How long opening the page may take.
const OPENING: Duration = Duration::from_secs(5);

/// Sends on `offers` the link `link` makes once `state` has left
/// connecting, then what this computer finds: that it can't reach your
/// server's `relay`, or, once joined, that it couldn't open the page at
/// `address`, with what to do. A relay on this computer may not be up for
/// the first attempt, since it starts as remote turns on, so its page waits
/// for the session to join; nothing more is said once remote stops.
pub(crate) async fn offer(
    mut state: watch::Receiver<RemoteState>,
    address: &Url,
    relay: &Relay,
    link: impl FnOnce() -> Result<String, String>,
    offers: &mpsc::UnboundedSender<Offered>,
) {
    // A session that turned remote on again has no use for what's sent.
    let send = |offered| {
        let _ = offers.send(offered);
    };
    let Ok(first) = state
        .wait_for(|state| *state != RemoteState::Connecting)
        .await
        .map(|state| *state)
    else {
        return;
    };
    match link() {
        Ok(link) => send(Offered::Link(link)),
        Err(why) => return send(Offered::Said(why)),
    }
    if let (RemoteState::Unreachable, Relay::Server(server)) = (first, relay) {
        return send(Offered::Said(format!(
            "Remote can't reach the relay at {server}; check that it's running."
        )));
    }
    if state
        .wait_for(|state| matches!(state, RemoteState::Connected | RemoteState::Attached))
        .await
        .is_err()
    {
        return;
    }
    let why = match tokio::time::timeout(OPENING, status(address)).await {
        Ok(Ok(status)) if status.is_success() || status.is_redirection() => return,
        Ok(Ok(status)) => format!("it answered {}", status.as_u16()),
        Ok(Err(why)) => why,
        Err(_) => "it timed out".to_owned(),
    };
    let what = match relay {
        Relay::Local(_) => "start your tunnel",
        Relay::Server(_) => "check your relay",
    };
    send(Offered::Said(format!(
        "This computer couldn't open {address}: {why}. If your phone can't either, {what}."
    )));
}

/// The status `address` answers a plain GET with, or why it gave none.
async fn status(address: &Url) -> Result<StatusCode, String> {
    let host = host(address).ok_or("it names no host")?;
    let port = address.port_or_known_default().ok_or("it names no port")?;
    let tcp = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|error| in_words(&error))?;
    let stream = if address.scheme() == "https" {
        let config = ClientConfig::with_platform_verifier().map_err(|error| error.to_string())?;
        let name = ServerName::try_from(host).map_err(|error| error.to_string())?;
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
    let mut response = pin!(sender.send_request(request));
    let mut connection = pin!(connection);
    let response = tokio::select! {
        response = &mut response => response,
        // The response may have come in with the connection's end, and is
        // ready now either way.
        _ = &mut connection => response.await,
    };
    response
        .map(|response| response.status())
        .map_err(|error| error.to_string())
}

/// The host `address` names as a socket and a certificate take it: an IPv6
/// address without the brackets a URL writes it in.
fn host(address: &Url) -> Option<String> {
    match address.host()? {
        Host::Ipv6(ip) => Some(ip.to_string()),
        host => Some(host.to_string()),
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
