use std::pin::pin;

use tokio::net::TcpListener;

use super::*;
use crate::fixture::Scratch;

const SECRET: &str = "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

/// A loopback port nothing serves.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn a_relay_that_cant_be_reached_is_said_once_the_attempt_fails_and_not_before() {
    let (state, watched) = watch::channel(RemoteState::Connecting);
    let relay = Relay::Server(url("wss://relay.example.com"));
    let page = url("https://phone.example.com/");
    let mut said = pin!(unreached(watched, &page, &relay));
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut said)
            .await
            .is_err(),
        "nothing is said while the attempt runs"
    );
    state.send_replace(RemoteState::Unreachable);
    assert_eq!(
        said.await.as_deref(),
        Some("Remote can't reach the relay at wss://relay.example.com/; check that it's running.")
    );
}

#[tokio::test]
async fn a_page_that_refuses_the_connection_is_said_with_its_address_and_what_to_do() {
    let (_state, watched) = watch::channel(RemoteState::Connected);
    let page = url(&format!("https://127.0.0.1:{}/", free_port()));
    let said = unreached(watched, &page, &Relay::Local(7443)).await;
    assert_eq!(
        said,
        Some(format!(
            "This computer couldn't open {page}: connection refused. If your phone can't either, start your tunnel."
        ))
    );
}

#[tokio::test]
async fn a_page_that_answers_says_nothing_and_one_that_answers_an_error_says_it() {
    let dir = Scratch::created("remote-reach");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    crate::relay::serve_for_tests(listener, &dir, SECRET).unwrap();
    let relay = Relay::Server(url("wss://relay.example.com"));
    let (_state, watched) = watch::channel(RemoteState::Connected);

    let page = url(&format!("http://127.0.0.1:{port}/"));
    assert_eq!(unreached(watched.clone(), &page, &relay).await, None);

    let page = url(&format!("http://127.0.0.1:{port}/nowhere"));
    assert_eq!(
        unreached(watched, &page, &relay).await,
        Some(format!(
            "This computer couldn't open {page}: it answered 404. If your phone can't either, check your relay."
        ))
    );
}
