//! The relay's HTTP: `GET /session?room=…` with the relay's token as a
//! bearer, and `GET /page?room=…`, each upgraded to a WebSocket whose binary
//! messages, at most [`MOST_BYTES`] each, are forwarded to the room's other
//! end. Anything else is refused. Connections are bounded in all.

use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use http_body_util::Empty;
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Message, Role, WebSocketConfig};

use super::rooms::{Refused, Room, Rooms, Side};

/// The largest message forwarded, a Noise message's limit.
pub(super) const MOST_BYTES: usize = 65_535;

/// The most connections open at once, two for each room.
const MOST_CONNECTIONS: usize = 128;

/// How many messages may wait for a slow end before its sender waits too.
const QUEUED: usize = 16;

/// Bounds the connections `serve_plain` and the TLS listener take.
pub(super) fn connections() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(MOST_CONNECTIONS))
}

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
        let rooms = Arc::clone(&rooms);
        tokio::spawn(async move {
            serve(stream, rooms).await;
            drop(permit);
        });
    }
}

/// Serves one connection's requests on `stream`.
pub(super) async fn serve<S>(stream: S, rooms: Arc<Rooms>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |request| {
        let rooms = Arc::clone(&rooms);
        async move { Ok::<_, Infallible>(respond(request, rooms)) }
    });
    // A connection that ends badly ends only itself.
    let _ = http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

/// The answer to `request`: an upgrade that joins its room, or a refusal.
fn respond(mut request: Request<Incoming>, rooms: Arc<Rooms>) -> Response<Empty<Bytes>> {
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
            Refused::TooManyFailures => StatusCode::TOO_MANY_REQUESTS,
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

fn status(code: StatusCode) -> Response<Empty<Bytes>> {
    let mut response = Response::new(Empty::new());
    *response.status_mut() = code;
    response
}

/// Joins `side` of `room` and passes binary messages both ways until either
/// end closes, this one is replaced, or the room ends.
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
    loop {
        tokio::select! {
            message = incoming.next() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if let Some(other) = rooms.other(room, side) {
                        // An end that has gone takes nothing more.
                        let _ = other.send(bytes).await;
                    }
                }
                // tungstenite answers a ping by itself.
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Text(_) | Message::Close(_) | Message::Frame(_)) | Err(_)) | None => break,
            },
            sent = here.recv() => match sent {
                Some(bytes) => {
                    if out.send(Message::Binary(bytes)).await.is_err() {
                        break;
                    }
                }
                // Replaced, or the room ended.
                None => break,
            },
        }
    }
    drop(joined);
    let _ = out.close().await;
}
