use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::connection::{self, Joining, State};
use super::identity::Secrets;
use super::owner::Owner;
use super::settings::{Line, RawRemote, Relay, SettingsError};
use crate::fixture::Scratch;
use crate::keys::fake::FakeKeychain;

const SECRET: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

#[test]
fn a_relays_line_sets_your_server_and_local_sets_a_tunnels_address() {
    let line = Line::parse(&format!("https://phone.example.com {SECRET}")).unwrap();
    assert_eq!(line.settings.address.as_str(), "https://phone.example.com/");
    assert_eq!(
        line.settings.relay,
        Relay::Server("wss://phone.example.com/".parse().unwrap())
    );
    assert_eq!(line.secret.as_deref(), Some(SECRET));
    let local = Line::parse("local https://tunnel.example.net").unwrap();
    assert_eq!(local.settings.relay, Relay::Local(7443));
    assert_eq!(local.secret, None);
    for wrong in [
        "",
        "https://phone.example.com",
        "https://phone.example.com short",
        &format!("http://phone.example.com {SECRET}"),
        "local http://tunnel.example.net",
    ] {
        assert!(Line::parse(wrong).is_err(), "{wrong}");
    }
    assert_eq!(
        Relay::Local(7443).session("ab"),
        "ws://127.0.0.1:7443/session?room=ab"
    );
}

#[test]
fn remote_in_your_configuration_needs_an_https_address_and_a_wss_or_local_relay() {
    let read = |text: &str| toml::from_str::<RawRemote>(text).unwrap().settings();
    assert_eq!(read(""), Ok(None));
    let server = read("address = \"https://a.example\"\nrelay = \"wss://a.example\"").unwrap();
    assert!(matches!(server.map(|it| it.relay), Some(Relay::Server(_))));
    let local = read("address = \"https://a.example\"\nrelay = \"local\"\nport = 9000").unwrap();
    assert_eq!(local.map(|it| it.relay), Some(Relay::Local(9000)));
    assert_eq!(
        read("address = \"https://a.example\""),
        Err(SettingsError::Incomplete)
    );
    assert_eq!(
        read("address = \"https://a.example\"\nrelay = \"wss://a.example\"\nport = 9000"),
        Err(SettingsError::Port)
    );
    assert!(matches!(
        read("address = \"https://a.example\"\nrelay = \"https://a.example\""),
        Err(SettingsError::Relay(_))
    ));
}

#[test]
fn settings_written_are_read_back_from_the_configuration() {
    let dir = Scratch::created("remote-settings");
    let line = Line::parse("local https://tunnel.example.net").unwrap();
    super::settings::write(&dir, &line.settings).unwrap();
    let loaded = crate::config::load(&dir, None).unwrap().unwrap();
    assert_eq!(loaded.remote, Some(line.settings));
}

#[test]
fn the_computers_identity_is_made_once_and_kept_in_the_keychain_or_a_private_file() {
    let dir = Scratch::created("remote-identity");
    let keychain = FakeKeychain::default();
    let secrets = Secrets::new(&keychain, &dir);
    let made = secrets.identity().unwrap();
    let again = secrets.identity().unwrap();
    assert_eq!(made.keys.public(), again.keys.public());
    assert_eq!(made.room, again.room);
    assert!(keychain.held("remote.computer").is_some());
    assert!(!dir.join("keys/remote.computer").exists());

    let unreachable = FakeKeychain::unreachable();
    let secrets = Secrets::new(&unreachable, &dir);
    assert_eq!(secrets.token().unwrap(), None);
    secrets.set_token(SECRET).unwrap();
    assert_eq!(secrets.token().unwrap().as_deref(), Some(SECRET));
    assert!(dir.join("keys/remote.relay").exists());
}

#[test]
fn a_later_claim_moves_remote_to_its_session() {
    let dir = Scratch::created("remote-owner");
    let first = Owner::claim(&dir).unwrap();
    assert!(!first.moved());
    let second = Owner::claim(&dir).unwrap();
    assert!(first.moved());
    assert!(!second.moved());
}

/// A relay on a loopback port, the address of `room` at it, and its secret.
async fn relay(dir: &Scratch, room: &str) -> (String, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let secret = crate::relay::serve_for_tests(listener, dir).unwrap();
    (Relay::Local(port).session(room), secret)
}

/// Runs the connection to `address` with `secret` until it reaches a
/// state `until` takes, or ten seconds pass; returns that state and the
/// handles that keep it running.
async fn connect(
    address: String,
    secret: &str,
    owner: Owner,
    until: impl Fn(State) -> bool,
) -> (State, CancellationToken) {
    let (sender, mut state) = watch::channel(State::Connecting);
    let stop = CancellationToken::new();
    let joining = Joining {
        address,
        secret: secret.to_owned(),
    };
    tokio::spawn(connection::run(joining, owner, sender, stop.clone()));
    let reached = tokio::time::timeout(Duration::from_secs(10), state.wait_for(|now| until(*now)))
        .await
        .expect("the state never came")
        .map_or(State::Connecting, |now| *now);
    (reached, stop)
}

#[tokio::test]
async fn a_session_joins_its_room_and_a_wrong_secret_is_refused_for_good() {
    let dir = Scratch::created("remote-connect");
    let (address, secret) = relay(&dir, "00112233445566778899aabbccddeeff").await;
    let owner = || Owner::claim(&dir.join("data")).unwrap();
    let (state, stop) = connect(address.clone(), &secret, owner(), |state| {
        state != State::Connecting
    })
    .await;
    assert_eq!(state, State::Connected);
    stop.cancel();
    let (state, _) = connect(address, SECRET, owner(), |state| state != State::Connecting).await;
    assert_eq!(state, State::Refused);
}

#[tokio::test]
async fn a_relay_that_isnt_there_is_unreachable_and_tried_again() {
    let dir = Scratch::created("remote-unreachable");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let address = Relay::Local(port).session("00112233445566778899aabbccddeeff");
    let owner = Owner::claim(&dir).unwrap();
    let (state, stop) = connect(address, SECRET, owner, |state| state == State::Unreachable).await;
    assert_eq!(state, State::Unreachable);
    stop.cancel();
}

#[tokio::test]
async fn another_session_that_turns_remote_on_takes_it_over() {
    let dir = Scratch::created("remote-takeover");
    let (address, secret) = relay(&dir, "00112233445566778899aabbccddeeff").await;
    let data = dir.join("data");
    let (sender, mut first) = watch::channel(State::Connecting);
    let joining = Joining {
        address: address.clone(),
        secret: secret.clone(),
    };
    let owner = Owner::claim(&data).unwrap();
    tokio::spawn(connection::run(
        joining,
        owner,
        sender,
        CancellationToken::new(),
    ));
    let connected = first.wait_for(|now| *now == State::Connected);
    tokio::time::timeout(Duration::from_secs(10), connected)
        .await
        .unwrap()
        .unwrap();
    // A second session claims remote and joins the same room, which the
    // relay gives it.
    let owner = Owner::claim(&data).unwrap();
    let (state, _second) =
        connect(address, &secret, owner, |state| state == State::Connected).await;
    assert_eq!(state, State::Connected);
    let moved = first.wait_for(|now| *now == State::Moved);
    let moved = tokio::time::timeout(Duration::from_secs(10), moved).await;
    assert!(moved.is_ok(), "the first session was told it moved");
}
