use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{WebSocketStream, client_async};

use super::*;
use crate::fixture::Scratch;

const ROOM: &str = "00112233445566778899aabbccddeeff";

type Socket = WebSocketStream<TcpStream>;

/// A relay on a loopback port, and its token.
async fn relay(dir: &Scratch) -> (SocketAddr, String) {
    let (token, secret) = Token::make(&dir.join(token::FILE)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(http::serve_plain(listener, Arc::new(Rooms::new(token))));
    (address, secret)
}

/// Connects to `path` with `token` as the bearer, or says what status
/// refused it.
async fn connect(address: SocketAddr, path: &str, token: Option<&str>) -> Result<Socket, u16> {
    let mut request = format!("ws://{address}{path}")
        .into_client_request()
        .unwrap();
    if let Some(token) = token {
        let value = format!("Bearer {token}").parse().unwrap();
        request.headers_mut().insert("authorization", value);
    }
    let stream = TcpStream::connect(address).await.unwrap();
    match client_async(request, stream).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
        Err(other) => panic!("{other}"),
    }
}

async fn session(address: SocketAddr, token: &str) -> Socket {
    connect(address, &format!("/session?room={ROOM}"), Some(token))
        .await
        .unwrap()
}

async fn page(address: SocketAddr) -> Socket {
    connect(address, &format!("/page?room={ROOM}"), None)
        .await
        .unwrap()
}

/// The next binary message on `socket`, or `None` once it has ended.
async fn next(socket: &mut Socket) -> Option<Vec<u8>> {
    let read = tokio::time::timeout(Duration::from_secs(10), socket.next()).await;
    match read.expect("nothing came") {
        Some(Ok(Message::Binary(bytes))) => Some(bytes.to_vec()),
        _ => None,
    }
}

async fn send(socket: &mut Socket, bytes: &[u8]) {
    socket
        .send(Message::Binary(bytes.to_vec().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_session_and_its_page_pass_messages_both_ways() {
    let dir = Scratch::created("relay-pass");
    let (address, token) = relay(&dir).await;
    let mut desk = session(address, &token).await;
    let mut phone = page(address).await;
    send(&mut phone, b"hello").await;
    assert_eq!(next(&mut desk).await.as_deref(), Some(&b"hello"[..]));
    send(&mut desk, b"frame").await;
    assert_eq!(next(&mut phone).await.as_deref(), Some(&b"frame"[..]));
}

#[tokio::test]
async fn a_wrong_token_and_an_empty_room_are_refused_and_failures_are_bounded() {
    let dir = Scratch::created("relay-refuse");
    let (address, token) = relay(&dir).await;
    let room = format!("/session?room={ROOM}");
    assert_eq!(
        connect(address, &room, Some("guess")).await.err(),
        Some(401)
    );
    assert_eq!(connect(address, &room, None).await.err(), Some(401));
    let empty = format!("/page?room={ROOM}");
    assert_eq!(connect(address, &empty, None).await.err(), Some(404));
    for _ in 3..20 {
        assert!(connect(address, &room, Some("guess")).await.is_err());
    }
    assert_eq!(connect(address, &room, Some(&token)).await.err(), Some(429));
    assert_eq!(
        connect(address, "/session?room=short", Some(&token))
            .await
            .err(),
        Some(400)
    );
}

#[tokio::test]
async fn a_message_past_the_bound_ends_its_connection_unforwarded() {
    let dir = Scratch::created("relay-bound");
    let (address, token) = relay(&dir).await;
    let mut desk = session(address, &token).await;
    let mut phone = page(address).await;
    send(&mut phone, &vec![0; http::MOST_BYTES + 1]).await;
    assert_eq!(next(&mut phone).await, None);
    // The session is still there for a page that behaves.
    let mut again = page(address).await;
    send(&mut again, b"fits").await;
    assert_eq!(next(&mut desk).await.as_deref(), Some(&b"fits"[..]));
}

#[tokio::test]
async fn a_second_page_replaces_the_first_and_a_room_ends_with_its_session() {
    let dir = Scratch::created("relay-replace");
    let (address, token) = relay(&dir).await;
    let mut desk = session(address, &token).await;
    let mut first = page(address).await;
    let mut second = page(address).await;
    assert_eq!(next(&mut first).await, None, "the first is closed");
    send(&mut desk, b"to the second").await;
    assert_eq!(
        next(&mut second).await.as_deref(),
        Some(&b"to the second"[..])
    );
    desk.close(None).await.unwrap();
    assert_eq!(
        next(&mut second).await,
        None,
        "the page goes with the session"
    );
    let gone = format!("/page?room={ROOM}");
    assert_eq!(connect(address, &gone, None).await.err(), Some(404));
}

#[tokio::test]
async fn anything_but_the_two_upgrades_is_refused() {
    let dir = Scratch::created("relay-other");
    let (address, _) = relay(&dir).await;
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(
            b"GET /session?room=00112233445566778899aabbccddeeff HTTP/1.1\r\nHost: x\r\n\r\n",
        )
        .await
        .unwrap();
    let mut answer = [0; 12];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 400");
    let mut stream = TcpStream::connect(address).await.unwrap();
    stream
        .write_all(b"GET /elsewhere HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"HTTP/1.1 404");
}

#[test]
fn the_token_is_kept_as_its_hash_and_matches_only_itself() {
    let dir = Scratch::created("relay-token");
    let path = dir.join(token::FILE);
    assert!(Token::read(&path).unwrap().is_none());
    let (_, secret) = Token::make(&path).unwrap();
    assert_eq!(secret.len(), 64);
    assert!(!std::fs::read_to_string(&path).unwrap().contains(&secret));
    let read = Token::read(&path).unwrap().unwrap();
    assert!(read.matches(&secret));
    assert!(!read.matches("guess"));
}

#[test]
fn a_domain_is_a_host_name_and_nothing_more() {
    assert_eq!(checked("phone.example.com").ok(), Some("phone.example.com"));
    for refused in [
        "https://phone.example.com",
        "phone.example.com/x",
        "a b",
        "",
    ] {
        assert!(checked(refused).is_err(), "{refused}");
    }
}
