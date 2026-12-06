//! The relay's HTTP: the phone's page, `GET /session?room=…` with the
//! relay's token as a bearer, and `GET /page?room=…`, the last two upgraded
//! to a WebSocket whose binary messages, at most [`MOST_BYTES`] each, are
//! forwarded to the room's other end. Anything else is refused. Connections are bounded in all, each one
//! counted until its socket closes, upgraded or not.

use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use openclank_noise::REPLACED;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Message, Role, WebSocketConfig};
use tokio_util::sync::CancellationToken;

use super::rooms::{Refused, Room, Rooms, Side};

/// The largest message forwarded, the longest either end sends.
pub(super) const MOST_BYTES: usize = openclank_noise::LONGEST_MESSAGE;

/// The most connections open at once, two for each room.
const MOST_CONNECTIONS: usize = 128;

/// How many messages may wait for an end before a sender waits too.
const QUEUED: usize = 16;

/// How long a connection's close may take.
const CLOSING: std::time::Duration = std::time::Duration::from_secs(1);

/// How long a connection has to finish its TLS handshake, and then each
/// request's head, before it's closed, so connections that send nothing
/// can't hold the budget of [`MOST_CONNECTIONS`].
pub(super) const REQUEST_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// The relay's budget of open connections, shared by its listeners.
pub(super) fn connections() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(MOST_CONNECTIONS))
}

/// A connection's place in the budget, held until its socket closes.
pub(super) type Counted = Arc<OwnedSemaphorePermit>;

/// Serves plain HTTP on `listener`, the local relay behind a tunnel.
///
/// # Errors
///
/// Returns why a connection couldn't be accepted.
pub(super) async fn serve_plain(
    listener: TcpListener,
    rooms: Arc<Rooms>,
) -> Result<(), super::RelayError> {
    let open = connections();
    loop {
        let (stream, _) = listener.accept().await?;
        // Past the bound, a connection is closed at once.
        let Ok(permit) = Arc::clone(&open).try_acquire_owned() else {
            continue;
        };
        tokio::spawn(serve(stream, Arc::clone(&rooms), Arc::new(permit)));
    }
}

/// Serves one connection's requests on `stream`, counted by `counted`
/// until it closes.
pub(super) async fn serve<S>(stream: S, rooms: Arc<Rooms>, counted: Counted)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |request| {
        let (rooms, counted) = (Arc::clone(&rooms), Arc::clone(&counted));
        async move { Ok::<_, Infallible>(respond(request, rooms, counted)) }
    });
    // A connection that ends badly ends only itself.
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(REQUEST_WITHIN)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

/// The answer to `request`: one of the page's files, an upgrade that
/// joins its room, or a refusal.
fn respond(
    mut request: Request<Incoming>,
    rooms: Arc<Rooms>,
    counted: Counted,
) -> Response<Full<Bytes>> {
    if let Some(file) = super::page::file(&request) {
        return file;
    }
    let side = match request.uri().path() {
        "/session" => Side::Session,
        "/page" => Side::Page,
        _ => return status(StatusCode::NOT_FOUND),
    };
    let room = request
        .uri()
        .query()
        .and_then(|query| query.strip_prefix("room="))
        .and_then(|name| name.parse::<Room>().ok());
    let key = request.headers().get(header::SEC_WEBSOCKET_KEY).cloned();
    let upgrading = request.method() == Method::GET
        && request
            .headers()
            .get(header::UPGRADE)
            .is_some_and(|upgrade| upgrade.as_bytes().eq_ignore_ascii_case(b"websocket"));
    let (Some(room), Some(key), true) = (room, key, upgrading) else {
        return status(StatusCode::BAD_REQUEST);
    };
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if let Err(refused) = rooms.admit(room, side, token) {
        return status(match refused {
            Refused::WrongToken => StatusCode::UNAUTHORIZED,
            Refused::NoSuchRoom => StatusCode::NOT_FOUND,
            Refused::Full => StatusCode::SERVICE_UNAVAILABLE,
        });
    }
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        if let Ok(upgraded) = upgrade.await {
            let config = WebSocketConfig::default()
                .max_message_size(Some(MOST_BYTES))
                .max_frame_size(Some(MOST_BYTES));
            let socket = WebSocketStream::from_raw_socket(
                TokioIo::new(upgraded),
                Role::Server,
                Some(config),
            )
            .await;
            forward(socket, &rooms, room, side).await;
        }
        drop(counted);
    });
    let mut response = status(StatusCode::SWITCHING_PROTOCOLS);
    let headers = response.headers_mut();
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    if let Ok(accept) = HeaderValue::from_str(&derive_accept_key(key.as_bytes())) {
        headers.insert(header::SEC_WEBSOCKET_ACCEPT, accept);
    }
    response
}

fn status(code: StatusCode) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::default());
    *response.status_mut() = code;
    response
}

/// Joins `side` of `room` and passes binary messages both ways until either
/// end closes, or this one is replaced or its room ends. Reading and writing
/// run apart, so an end waiting for room at the other still writes what is
/// sent to it.
async fn forward(
    socket: WebSocketStream<TokioIo<Upgraded>>,
    rooms: &Arc<Rooms>,
    room: Room,
    side: Side,
) {
    let (to_here, mut here) = mpsc::channel(QUEUED);
    let Some(joined) = rooms.join(room, side, to_here) else {
        return;
    };
    let (mut out, mut incoming) = socket.split();
    // Either loop ending ends the other.
    let ended = joined.ended.child_token();
    let reading = async {
        while let Some(Ok(message)) = ended.run_until_cancelled(incoming.next()).await.flatten() {
            match message {
                Message::Binary(bytes) => pass(rooms, room, side, bytes, &ended).await,
                // tungstenite answers a ping by itself.
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Text(_) | Message::Close(_) | Message::Frame(_) => break,
            }
        }
        ended.cancel();
    };
    let writing = async {
        while let Some(Some(bytes)) = ended.run_until_cancelled(here.recv()).await {
            let sent = ended
                .run_until_cancelled(out.send(Message::Binary(bytes)))
                .await;
            if !matches!(sent, Some(Ok(()))) {
                break;
            }
        }
        ended.cancel();
    };
    tokio::join!(reading, writing);
    let replaced = joined.replaced.is_cancelled();
    drop(joined);
    // Closing the queue lets go of an end waiting to send here.
    drop(here);
    // A page another took the place of is told so, to say it was opened on
    // another device. A socket that takes nothing more isn't waited on to
    // close.
    let closing = async {
        if replaced {
            let frame = CloseFrame {
                code: CloseCode::from(REPLACED),
                reason: "opened on another device".into(),
            };
            out.send(Message::Close(Some(frame))).await?;
        }
        out.close().await
    };
    let _ = tokio::time::timeout(CLOSING, closing).await;
}

/// Passes `bytes` from `side` of `room` to its other end, waiting while that
/// end's queue is full, until this end ends or that one goes, which closes
/// its queue.
async fn pass(rooms: &Rooms, room: Room, side: Side, bytes: Bytes, ended: &CancellationToken) {
    if let Some(to) = rooms.other(room, side) {
        // An end that has gone takes nothing more.
        let _ = ended.run_until_cancelled(to.send(bytes)).await;
    }
}
