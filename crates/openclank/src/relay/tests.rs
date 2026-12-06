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
async fn a_wrong_token_and_an_empty_room_are_refused_and_failures_are_bounded_but_not_for_the_owner()
 {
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
    // Twenty failures from this address: it gets no more tries, but the
    // owner's session, with the token, joins at once.
    assert_eq!(
        connect(address, &room, Some("guess")).await.err(),
        Some(429)
    );
    assert_eq!(connect(address, &empty, None).await.err(), Some(429));
    assert!(connect(address, &room, Some(&token)).await.is_ok());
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
    // The session is told the page left, by an empty message, and is still
    // there for a page that behaves.
    assert_eq!(next(&mut desk).await.as_deref(), Some(&b""[..]));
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
    assert_eq!(
        closed_with(&mut first).await,
        Some(openclank_noise::REPLACED),
        "the first is closed, told it was replaced"
    );
    send(&mut second, b"second").await;
    assert_eq!(
        next(&mut desk).await.as_deref(),
        Some(&b"second"[..]),
        "a page replaced isn't said to have left"
    );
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

/// The code `socket` is closed with, once it is.
async fn closed_with(socket: &mut Socket) -> Option<u16> {
    loop {
        let read = tokio::time::timeout(Duration::from_secs(10), socket.next()).await;
        match read.expect("nothing came") {
            Some(Ok(Message::Close(frame))) => return frame.map(|frame| frame.code.into()),
            Some(Ok(_)) => {}
            Some(Err(_)) | None => return None,
        }
    }
}

/// The answer to a GET of `path`, with `headers`: its head, and its body.
async fn get(address: SocketAddr, path: &str, headers: &str) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).await.unwrap();
    let end = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    let head = String::from_utf8(answer[..end].to_vec())
        .unwrap()
        .to_lowercase();
    (head, answer[end + 4..].to_vec())
}

#[tokio::test]
async fn the_relay_serves_the_page_its_script_and_webassembly_gzipped_and_says_when_unchanged() {
    let dir = Scratch::created("relay-page");
    let (address, _) = relay(&dir).await;

    let (html, body) = get(address, "/", "").await;
    let (wasm, _) = get(address, "/openclank_page_bg.wasm", "").await;
    let tag = wasm
        .lines()
        .find_map(|line| line.strip_prefix("etag: "))
        .unwrap()
        .to_owned();
    let (again, unchanged) = get(
        address,
        "/openclank_page_bg.wasm",
        &format!("If-None-Match: {tag}\r\n"),
    )
    .await;

    assert!(html.starts_with("http/1.1 200"), "{html}");
    assert!(html.contains("content-type: text/html"));
    assert!(
        html.contains(
            "content-security-policy: default-src 'none'; script-src 'self' 'wasm-unsafe-eval';"
        ),
        "{html}"
    );
    assert!(String::from_utf8(body).unwrap().contains("start.js"));
    assert!(wasm.contains("content-type: application/wasm"), "{wasm}");
    assert!(wasm.contains("content-encoding: gzip"));
    assert!(again.starts_with("http/1.1 304"), "{again}");
    assert_eq!(unchanged, Vec::<u8>::new());
    let (missing, _) = get(address, "/page.html", "").await;
    assert!(missing.starts_with("http/1.1 404"), "{missing}");
}

#[tokio::test]
async fn a_browser_asks_again_for_each_file_of_the_page_before_using_a_copy_it_kept() {
    let dir = Scratch::created("relay-revalidated");
    let (address, _) = relay(&dir).await;

    for path in [
        "/",
        "/start.js",
        "/openclank_page.js",
        "/openclank_page_bg.wasm",
    ] {
        let (head, _) = get(address, path, "").await;
        assert!(head.contains("cache-control: no-cache"), "{path}: {head}");
        assert!(head.contains("etag: \""), "{path}: {head}");
    }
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

/// A room's path for side `path` and room number `number`.
fn numbered(path: &str, number: usize) -> String {
    format!("/{path}?room={number:032x}")
}

#[tokio::test]
async fn open_websockets_count_toward_the_connection_bound() {
    let dir = Scratch::created("relay-cap");
    let (address, token) = relay(&dir).await;
    let mut open = Vec::new();
    for number in 0..64 {
        open.push(
            connect(address, &numbered("session", number), Some(&token))
                .await
                .unwrap(),
        );
        open.push(
            connect(address, &numbered("page", number), None)
                .await
                .unwrap(),
        );
    }
    // The 129th connection is closed before it can say anything.
    let mut extra = TcpStream::connect(address).await.unwrap();
    extra
        .write_all(b"GET /elsewhere HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .ok();
    let mut answer = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), extra.read_to_end(&mut answer)).await;
    assert!(matches!(read, Ok(Ok(0) | Err(_))), "{answer:?}");
    drop(open);
}

#[test]
fn the_last_room_goes_to_one_of_two_joins_for_it() {
    let dir = Scratch::created("relay-rooms");
    let (token, _) = Token::make(&dir.join(token::FILE)).unwrap();
    let rooms = Arc::new(Rooms::new(token));
    let held: Vec<_> = (0..64)
        .map(|number| {
            let room = format!("{number:032x}").parse().unwrap();
            let (to, _) = tokio::sync::mpsc::channel(1);
            rooms.join(room, rooms::Side::Session, to).unwrap()
        })
        .collect();
    let (to, _) = tokio::sync::mpsc::channel(1);
    let one_more = format!("{:032x}", 64).parse().unwrap();
    assert!(rooms.join(one_more, rooms::Side::Session, to).is_none());
    drop(held);
}

#[tokio::test]
async fn a_page_that_stops_reading_holds_nothing_up_once_another_replaces_it() {
    let dir = Scratch::created("relay-stalled");
    let (address, token) = relay(&dir).await;
    let mut desk = session(address, &token).await;
    let stalled = page(address).await;
    // The session waits for the stalled page, so it floods on its own task.
    let flood = tokio::spawn(async move {
        let big = vec![7; 60_000];
        for _ in 0..200 {
            send(&mut desk, &big).await;
        }
        send(&mut desk, b"after").await;
        desk
    });
    // Long enough for the stalled page's buffers to fill and the session to
    // wait on it.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut next_page = page(address).await;
    loop {
        let got = next(&mut next_page).await.expect("the new page was closed");
        if got == b"after" {
            break;
        }
    }
    flood.await.unwrap();
    drop(stalled);
}

#[tokio::test]
async fn a_burst_reaches_a_page_that_reads_whole_and_in_order() {
    let dir = Scratch::created("relay-burst");
    let (address, token) = relay(&dir).await;
    let mut desk = session(address, &token).await;
    let mut phone = page(address).await;
    for number in 0..50_u8 {
        desk.feed(Message::Binary(vec![number].into()))
            .await
            .unwrap();
    }
    desk.flush().await.unwrap();
    for number in 0..50_u8 {
        assert_eq!(next(&mut phone).await, Some(vec![number]));
    }
}

#[tokio::test]
async fn the_public_listener_takes_ipv4_too() {
    let listener = dual_stack(SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))).unwrap();
    let port = listener.local_addr().unwrap().port();
    let connecting = tokio::spawn(TcpStream::connect((Ipv4Addr::LOCALHOST, port)));
    let accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
    assert!(matches!(accepted, Ok(Ok(_))), "{accepted:?}");
    connecting.await.unwrap().unwrap();
}

#[test]
fn failures_count_for_their_own_address_alone() {
    let dir = Scratch::created("relay-addresses");
    let (token, _) = Token::make(&dir.join(token::FILE)).unwrap();
    let rooms = Rooms::new(token);
    let room = ROOM.parse().unwrap();
    let (flooding, other) = ("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap());
    for _ in 0..20 {
        assert!(
            rooms
                .admit(room, rooms::Side::Page, None, flooding)
                .is_err()
        );
    }
    assert!(matches!(
        rooms.admit(room, rooms::Side::Page, None, flooding),
        Err(rooms::Refused::TooManyFailures)
    ));
    assert!(matches!(
        rooms.admit(room, rooms::Side::Page, None, other),
        Err(rooms::Refused::NoSuchRoom)
    ));
}

#[test]
fn a_session_with_no_room_to_hear_its_page_left_is_ended() {
    let dir = Scratch::created("relay-full");
    let (token, _) = Token::make(&dir.join(token::FILE)).unwrap();
    let rooms = Arc::new(Rooms::new(token));
    let room: rooms::Room = "00112233445566778899aabbccddeeff".parse().unwrap();
    let (to_session, _unread) = tokio::sync::mpsc::channel(1);
    let session = rooms.join(room, rooms::Side::Session, to_session).unwrap();
    to_session_fill(&rooms, room);
    let (to_page, _) = tokio::sync::mpsc::channel(1);
    let page = rooms.join(room, rooms::Side::Page, to_page).unwrap();
    drop(page);
    assert!(
        session.ended.is_cancelled(),
        "ended, not left believing a phone is there"
    );
}

/// Fills the session's queue in `room` as a page's messages would.
fn to_session_fill(rooms: &Rooms, room: rooms::Room) {
    let to = rooms.other(room, rooms::Side::Page).unwrap();
    to.try_send(bytes::Bytes::from_static(b"queued")).unwrap();
}
