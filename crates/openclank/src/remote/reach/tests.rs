use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;

use super::*;
use crate::fixture::Scratch;

const SECRET: &str = "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

/// Long enough for anything already due to have been sent.
const SETTLED: Duration = Duration::from_millis(200);

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn server() -> Relay {
    Relay::Server(url("wss://relay.example.com"))
}

/// What an offer of `page` through `relay` sends as `state` goes, its link
/// `link`.
fn offering(
    state: watch::Receiver<RemoteState>,
    page: Url,
    relay: Relay,
) -> mpsc::UnboundedReceiver<Offered> {
    let (offers, offered) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        offer(state, &page, &relay, || Ok("link".to_owned()), &offers).await;
    });
    offered
}

/// The next thing `offered` says, or `None` once it's done.
async fn next(offered: &mut mpsc::UnboundedReceiver<Offered>) -> Option<Offered> {
    tokio::time::timeout(Duration::from_secs(10), offered.recv())
        .await
        .unwrap()
}

/// Whether `offered` has said nothing more for a while.
async fn quiet(offered: &mut mpsc::UnboundedReceiver<Offered>) -> bool {
    tokio::time::timeout(SETTLED, offered.recv()).await.is_err()
}

/// A loopback port nothing serves.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// What an offer of `page` on a server that's joined says, all of it.
async fn joined(page: &str) -> Vec<Offered> {
    let (_state, watched) = watch::channel(RemoteState::Connected);
    let mut offered = offering(watched, url(page), server());
    let mut said = Vec::new();
    while let Some(next) = next(&mut offered).await {
        said.push(next);
    }
    said
}

fn link() -> Offered {
    Offered::Link("link".to_owned())
}

#[tokio::test]
async fn a_servers_code_waits_for_the_first_attempt_and_comes_with_a_relay_it_cant_reach() {
    let (state, watched) = watch::channel(RemoteState::Connecting);
    let mut offered = offering(watched, url("https://phone.example.com/"), server());
    assert!(quiet(&mut offered).await, "nothing while the attempt runs");
    state.send_replace(RemoteState::Unreachable);
    assert_eq!(next(&mut offered).await, Some(link()));
    assert_eq!(
        next(&mut offered).await,
        Some(Offered::Said(
            "Remote can't reach the relay at wss://relay.example.com/; check that it's running."
                .to_owned()
        ))
    );
    assert_eq!(next(&mut offered).await, None);
}

#[tokio::test]
async fn a_local_relay_still_starting_is_waited_for_and_then_its_page_is_tried() {
    let (state, watched) = watch::channel(RemoteState::Connecting);
    let page = url(&format!("https://127.0.0.1:{}/", free_port()));
    let mut offered = offering(watched, page.clone(), Relay::Local(7443));
    state.send_replace(RemoteState::Unreachable);
    assert_eq!(next(&mut offered).await, Some(link()));
    assert!(quiet(&mut offered).await, "a relay starting up isn't said");
    state.send_replace(RemoteState::Connecting);
    state.send_replace(RemoteState::Connected);
    assert_eq!(
        next(&mut offered).await,
        Some(Offered::Said(format!(
            "This computer couldn't open {page}: connection refused. If your phone can't either, start your tunnel."
        )))
    );
}

#[tokio::test]
async fn a_page_that_answers_says_nothing_and_one_that_answers_an_error_says_it() {
    let dir = Scratch::created("remote-reach");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    crate::relay::serve_for_tests(listener, &dir, SECRET).unwrap();

    assert_eq!(joined(&format!("http://127.0.0.1:{port}/")).await, [link()]);
    let page = format!("http://127.0.0.1:{port}/nowhere");
    assert_eq!(
        joined(&page).await,
        [
            link(),
            Offered::Said(format!(
                "This computer couldn't open {page}: it answered 404. If your phone can't either, check your relay."
            ))
        ]
    );
}

#[tokio::test]
async fn a_redirect_without_a_body_whose_connection_closes_counts_as_answered() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        // The request is read first, as a server does: one closed with
        // bytes unread is reset on Windows, and its answer lost.
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        while stream.read_line(&mut line).await.unwrap() > 2 {
            line.clear();
        }
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 308 Permanent Redirect\r\nLocation: https://elsewhere.example/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });
    assert_eq!(joined(&format!("http://127.0.0.1:{port}/")).await, [link()]);
}

#[tokio::test]
async fn a_page_that_doesnt_answer_holds_back_no_code() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (_state, watched) = watch::channel(RemoteState::Connected);
    let mut offered = offering(watched, url(&format!("http://127.0.0.1:{port}/")), server());
    assert_eq!(next(&mut offered).await, Some(link()));
    assert!(quiet(&mut offered).await, "the page is still being tried");
    drop(listener);
}

#[test]
fn a_page_at_an_ipv6_address_is_connected_to_and_its_certificate_named_by_the_address() {
    use std::net::ToSocketAddrs as _;

    let ipv6 = host(&url("https://[::1]:8443/")).unwrap();
    assert_eq!(ipv6, "::1");
    let socket: Vec<_> = (ipv6.as_str(), 8443).to_socket_addrs().unwrap().collect();
    assert_eq!(socket, ["[::1]:8443".parse().unwrap()]);
    assert!(matches!(
        ServerName::try_from(ipv6),
        Ok(ServerName::IpAddress(_))
    ));
    assert_eq!(
        host(&url("https://tunnel.example.net/")).as_deref(),
        Some("tunnel.example.net")
    );
}
