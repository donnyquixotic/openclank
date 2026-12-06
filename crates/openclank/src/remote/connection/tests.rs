use openclank_noise::{Channel, Frame, Handshake, Hello, Side};

use tokio_tungstenite::tungstenite::protocol::Role;

use super::*;
use crate::fixture::Scratch;

/// A page with a paired phone connected, and the phone's end of its
/// channel.
fn connected() -> (Page, Channel) {
    let (computer, phone) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
    let hello = Hello::Reconnecting(*phone.public()).to_bytes();
    let pre_shared = Secret::from_bytes([6; 32]);
    let mut handshake =
        Handshake::reconnecting(Side::Phone, &phone, computer.public(), &pre_shared, &hello)
            .unwrap();
    let mut page = Page::Waiting;
    let known = |key: &PublicKey| Ok((key == phone.public()).then(|| pre_shared.clone()));
    let mut take = |bytes: Vec<u8>| page.take(&bytes, &computer, &mut None, known).unwrap();
    take(Frame::Hello(hello).to_bytes());
    let FromPage::Reply(Some(reply)) =
        take(Frame::Handshake(handshake.write(b"").unwrap()).to_bytes())
    else {
        panic!("no reply")
    };
    let Ok(Frame::Handshake(reply)) = Frame::from_bytes(&reply) else {
        panic!("not a handshake")
    };
    handshake.read(&reply).unwrap();
    assert!(page.key().is_some());
    (page, handshake.finish().unwrap())
}

#[test]
fn a_connected_phone_is_told_the_session_is_still_here_and_none_means_a_ping() {
    let (mut page, mut phone) = connected();
    let Ok(Some(Message::Binary(bytes))) = say_still_here(&mut page, Instant::now()) else {
        panic!("nothing sent to the phone")
    };
    let Ok(Frame::Sealed(sealed)) = Frame::from_bytes(&bytes) else {
        panic!("not sealed")
    };
    assert_eq!(phone.open(&sealed).unwrap(), STILL_HERE);
    assert!(page.key().is_some());

    let mut none = Page::Waiting;
    let said = say_still_here(&mut none, Instant::now());
    assert!(matches!(said, Ok(Some(Message::Ping(_)))), "{said:?}");
}

#[test]
fn a_phone_heard_nothing_from_for_thirty_seconds_is_taken_to_be_gone() {
    let (mut page, _phone) = connected();
    let silent = Instant::now().checked_sub(GONE_AFTER).unwrap();
    let just_in_time = silent + Duration::from_secs(1);
    assert!(say_still_here(&mut page, just_in_time).unwrap().is_some());
    assert!(page.key().is_some());
    assert!(say_still_here(&mut page, silent).unwrap().is_none());
    assert!(page.key().is_none(), "the phone is gone");
}

/// A WebSocket whose writes never finish once one byte is waiting, as on
/// a network that has gone; the other end is kept, unread.
async fn stalled() -> (
    WebSocketStream<tokio::io::DuplexStream>,
    tokio::io::DuplexStream,
) {
    let (here, there) = tokio::io::duplex(1);
    let socket = WebSocketStream::from_raw_socket(here, Role::Client, None).await;
    (socket, there)
}

#[tokio::test(start_paused = true)]
async fn a_connection_whose_writes_have_stalled_ends_once_the_phone_would_be_gone() {
    let dir = Scratch::created("remote-stalled-alone");
    let owner = Owner::claim(&dir.join("data")).unwrap();
    let (_answers, answered) = mpsc::unbounded_channel();
    let (_to_phone, for_phone) = mpsc::unbounded_channel();
    let (sent, _events) = mpsc::unbounded_channel();
    let mut pairing = Pairing {
        keys: KeyPair::generate().unwrap(),
        dir: dir.to_path_buf(),
        keychain: Arc::new(crate::keys::fake::FakeKeychain::default()),
        kept: Some(Kept::Keychain),
        desk: Arc::default(),
        answers: answered,
        to_phone: for_phone,
        events: sent,
        attachments: 0,
    };
    let (state, _watched) = watch::channel(RemoteState::Connected);
    let (socket, _there) = stalled().await;
    // Nothing turns remote off: the send itself gives up.
    let stop = CancellationToken::new();
    let holding = held(socket, &owner, &mut pairing, &state, &stop);
    let within = tokio::time::timeout(GONE_AFTER + Duration::from_secs(1), holding);
    assert!(within.await.is_ok(), "ended once the phone would be gone");
}

#[tokio::test]
async fn turning_off_ends_a_connection_whose_writes_have_stalled() {
    let dir = Scratch::created("remote-stalled");
    let owner = Owner::claim(&dir.join("data")).unwrap();
    let (_answers, answered) = mpsc::unbounded_channel();
    let (_to_phone, for_phone) = mpsc::unbounded_channel();
    let (sent, _events) = mpsc::unbounded_channel();
    let mut pairing = Pairing {
        keys: KeyPair::generate().unwrap(),
        dir: dir.to_path_buf(),
        keychain: Arc::new(crate::keys::fake::FakeKeychain::default()),
        kept: Some(Kept::Keychain),
        desk: Arc::default(),
        answers: answered,
        to_phone: for_phone,
        events: sent,
        attachments: 0,
    };
    let (state, _watched) = watch::channel(RemoteState::Connected);
    let stop = CancellationToken::new();
    let (socket, _there) = stalled().await;
    // The first ping, at once, is more than the transport holds.
    let holding = held(socket, &owner, &mut pairing, &state, &stop);
    let stopping = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        stop.cancel();
    };
    let both = async { tokio::join!(holding, stopping) };
    let within = tokio::time::timeout(TOLD + Duration::from_secs(1), both);
    assert!(
        within.await.is_ok(),
        "ended within its wait after turning off"
    );
}
