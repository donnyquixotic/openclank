use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use url::Url;

use openclank_tui::RemoteState as State;

use super::connection::{self, Desk, Joining, Pairing};
use super::host;
use super::identity::{Kept, SecretError, Secrets};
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
    let mut settings = Line::parse("local https://tunnel.example.net")
        .unwrap()
        .settings;
    settings.kept = Some(Kept::File);
    super::settings::write(&dir, &settings).unwrap();
    let loaded = crate::config::load(&dir, None).unwrap().unwrap();
    assert_eq!(loaded.remote, Some(settings));
}

#[test]
fn the_first_secret_kept_chooses_the_keychain_and_the_identity_is_made_once() {
    let dir = Scratch::created("remote-identity");
    let keychain = FakeKeychain::default();
    let secrets = Secrets::new(&keychain, &dir, None);
    let made = secrets.identity().unwrap();
    assert_eq!(secrets.kept_in(), Some(Kept::Keychain));
    assert!(keychain.held("remote.computer").is_some());
    assert!(!dir.join("keys/remote.computer").exists());
    let again = Secrets::new(&keychain, &dir, Some(Kept::Keychain))
        .identity()
        .unwrap();
    assert_eq!(made.keys.public(), again.keys.public());
    assert_eq!(made.room, again.room);
}

#[test]
fn without_a_keychain_the_first_secret_chooses_the_file_and_the_file_is_read_after() {
    let dir = Scratch::created("remote-file");
    let none = FakeKeychain::unreachable();
    let secrets = Secrets::new(&none, &dir, None);
    secrets.set_token(SECRET).unwrap();
    assert_eq!(secrets.kept_in(), Some(Kept::File));
    // A keychain that has come back, holding something else, isn't asked.
    let back = FakeKeychain::with("remote.relay", &"11".repeat(32));
    let secrets = Secrets::new(&back, &dir, Some(Kept::File));
    assert_eq!(secrets.token().unwrap().as_deref(), Some(SECRET));
    let identity = secrets.identity().unwrap();
    assert!(dir.join("keys/remote.computer").exists());
    assert_eq!(
        Secrets::new(&back, &dir, Some(Kept::File))
            .identity()
            .unwrap()
            .room,
        identity.room
    );
}

#[test]
fn a_keychain_that_holds_the_secrets_and_fails_is_an_error_and_nothing_is_made_again() {
    let dir = Scratch::created("remote-locked");
    for failing in [FakeKeychain::locked(), FakeKeychain::unreachable()] {
        let secrets = Secrets::new(&failing, &dir, Some(Kept::Keychain));
        assert!(matches!(secrets.identity(), Err(SecretError::Keychain(_))));
        assert!(matches!(secrets.token(), Err(SecretError::Keychain(_))));
    }
    assert!(
        !dir.join("keys").exists(),
        "no identity or secret is made in the file"
    );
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

const ROOM: &str = "00112233445566778899aabbccddeeff";

/// The secret of the relays the tests run.
const RELAYS: &str = "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

/// Serves a relay whose secret is [`RELAYS`] on `port`, or on a free one,
/// and returns the room's address at it.
async fn relay(port: u16, dir: &Scratch) -> String {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    crate::relay::serve_for_tests(listener, dir, RELAYS).unwrap();
    Relay::Local(port).session(ROOM)
}

/// A loopback port nothing serves yet, and the room's address at it.
fn free_port() -> (u16, String) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    (port, Relay::Local(port).session(ROOM))
}

/// Starts the connection to `address` with `secret`, and hands back what
/// it says and its task.
fn start(address: &str, secret: &str, owner: Owner) -> (watch::Receiver<State>, JoinHandle<()>) {
    let dir = Scratch::created("remote-desk");
    let kept = (FakeKeychain::default(), Kept::Keychain);
    let (state, _, task) = start_pairing(address, secret, owner, dir, kept);
    (state, task)
}

/// What a test keeps of a connection's pairing: the computer's keys, the
/// desk, the ways to answer it, to send the phone its screen and to hear
/// what it sent, and where its secrets and phones are kept.
struct Desked {
    computer: openclank_noise::KeyPair,
    desk: Arc<std::sync::Mutex<Desk>>,
    answers: tokio::sync::mpsc::UnboundedSender<(openclank_tui::Asking, bool)>,
    to_phone: tokio::sync::mpsc::UnboundedSender<(u64, connection::ToPhone)>,
    events: tokio::sync::mpsc::UnboundedReceiver<(u64, openclank_noise::Event)>,
    /// Turns remote off.
    stop: CancellationToken,
    keychain: FakeKeychain,
    kept: Kept,
    dir: Scratch,
}

impl Desked {
    /// The secrets the desk keeps, the phones' pre-shared keys among them.
    fn secrets(&self) -> Secrets<'_> {
        Secrets::new(&self.keychain, &self.dir, Some(self.kept))
    }

    /// Your answer at the desk, as `/remote`'s question takes it.
    fn answer(&self, asking: &openclank_tui::Asking, yes: bool) {
        connection::answer(
            &self.desk,
            &self.answers,
            &self.secrets(),
            &self.dir,
            asking,
            yes,
        );
    }
}

/// As [`start`], with the phones in `dir` and their pre-shared keys in
/// `keychain` or the files there, as `kept` says, and what pairs with it.
fn start_pairing(
    address: &str,
    secret: &str,
    owner: Owner,
    dir: Scratch,
    (keychain, kept): (FakeKeychain, Kept),
) -> (watch::Receiver<State>, Desked, JoinHandle<()>) {
    let (sender, state) = watch::channel(State::Connecting);
    let joining = Joining {
        address: address.to_owned(),
        secret: secret.to_owned(),
    };
    let computer = openclank_noise::KeyPair::generate().unwrap();
    let desk = Arc::default();
    let (answers, answered) = tokio::sync::mpsc::unbounded_channel();
    let (to_phone, for_phone) = tokio::sync::mpsc::unbounded_channel();
    let (sent, events) = tokio::sync::mpsc::unbounded_channel();
    let pairing = Pairing {
        keys: computer.clone(),
        dir: dir.to_path_buf(),
        desk: Arc::clone(&desk),
        answers: answered,
        to_phone: for_phone,
        events: sent,
        attachments: 0,
    };
    let stop = CancellationToken::new();
    let task = tokio::spawn(connection::run(
        joining,
        None,
        owner,
        pairing,
        sender,
        stop.clone(),
    ));
    let desked = Desked {
        computer,
        desk,
        answers,
        to_phone,
        events,
        stop,
        keychain,
        kept,
        dir,
    };
    (state, desked, task)
}

/// Whether `state` comes to `wanted` within ten seconds.
async fn reaches(state: &mut watch::Receiver<State>, wanted: State) -> bool {
    let reached = state.wait_for(|now| *now == wanted);
    // A connection that ended without reaching it closes the channel.
    matches!(
        tokio::time::timeout(Duration::from_secs(10), reached).await,
        Ok(Ok(_))
    )
}

#[tokio::test]
async fn a_session_joins_its_room_and_a_wrong_secret_is_refused_for_good() {
    let dir = Scratch::created("remote-connect");
    let address = relay(0, &dir).await;
    let owner = || Owner::claim(&dir.join("data")).unwrap();
    let (mut joined, _task) = start(&address, RELAYS, owner());
    assert!(reaches(&mut joined, State::Connected).await);
    let (mut refused, task) = start(&address, SECRET, owner());
    assert!(reaches(&mut refused, State::Refused).await);
    let ended = tokio::time::timeout(Duration::from_secs(2), task).await;
    assert!(
        matches!(ended, Ok(Ok(()))),
        "nothing is tried after a refusal"
    );
}

#[tokio::test]
async fn a_relay_that_isnt_there_is_tried_again_until_it_is() {
    let dir = Scratch::created("remote-unreachable");
    let (port, address) = free_port();
    let (mut state, _task) = start(&address, RELAYS, Owner::claim(&dir).unwrap());
    assert!(reaches(&mut state, State::Unreachable).await);
    relay(port, &dir).await;
    assert!(
        reaches(&mut state, State::Connected).await,
        "the same session joins"
    );
}

#[tokio::test]
async fn a_session_whose_remote_was_taken_while_it_waited_doesnt_take_the_room_back() {
    let dir = Scratch::created("remote-backoff");
    let (port, address) = free_port();
    // The relay isn't there yet, so the first session waits to try again.
    let (mut first, _task) = start(&address, RELAYS, Owner::claim(&dir).unwrap());
    assert!(reaches(&mut first, State::Unreachable).await);
    let _second = Owner::claim(&dir).unwrap();
    relay(port, &dir).await;
    assert!(
        reaches(&mut first, State::Moved).await,
        "it stops before trying"
    );
}

#[tokio::test]
async fn another_session_that_turns_remote_on_takes_it_over() {
    let dir = Scratch::created("remote-takeover");
    let address = relay(0, &dir).await;
    let data = dir.join("data");
    let (mut first, _first) = start(&address, RELAYS, Owner::claim(&data).unwrap());
    assert!(reaches(&mut first, State::Connected).await);
    // A second session claims remote and joins the same room, which the
    // relay gives it.
    let (mut second, _second) = start(&address, RELAYS, Owner::claim(&data).unwrap());
    assert!(reaches(&mut second, State::Connected).await);
    assert!(
        reaches(&mut first, State::Moved).await,
        "the first session was told it moved"
    );
}

#[tokio::test]
async fn a_session_that_takes_remote_to_another_relay_ends_the_first_ones_connection() {
    let dir = Scratch::created("remote-two-relays");
    let (first_relay, second_relay) = (relay(0, &dir).await, relay(0, &dir).await);
    let data = dir.join("data");
    let (mut first, _first) = start(&first_relay, RELAYS, Owner::claim(&data).unwrap());
    assert!(reaches(&mut first, State::Connected).await);
    let (mut second, _second) = start(&second_relay, RELAYS, Owner::claim(&data).unwrap());
    assert!(reaches(&mut second, State::Connected).await);
    assert!(
        reaches(&mut first, State::Moved).await,
        "the first session leaves its relay though nothing ended its socket"
    );
}

#[tokio::test]
async fn a_line_that_isnt_one_leaves_a_working_remote_on() {
    use openclank_tui::Remote as _;

    let dir = Scratch::created("remote-mistyped");
    let mut runner = super::Runner::new(
        dir.join("config"),
        dir.join("data"),
        Box::new(FakeKeychain::default()),
        tokio::runtime::Handle::current(),
    );
    // Nothing listens on port 9 here, so the relay is only unreachable.
    runner
        .turn_on(Some(&format!("https://127.0.0.1:9 {SECRET}")))
        .unwrap();
    assert_ne!(runner.state(), State::Off);
    assert!(runner.turn_on(Some("https://127.0.0.1:9")).is_err());
    assert_ne!(runner.state(), State::Off, "still on");
}

#[tokio::test]
async fn a_code_whose_relay_cant_be_reached_comes_with_that_said() {
    use openclank_tui::Remote as _;

    let dir = Scratch::created("remote-down");
    let mut runner = super::Runner::new(
        dir.join("config"),
        dir.join("data"),
        Box::new(FakeKeychain::default()),
        tokio::runtime::Handle::current(),
    );
    // Nothing listens on port 9 here, so the relay is only unreachable.
    runner
        .turn_on(Some(&format!("https://127.0.0.1:9 {SECRET}")))
        .unwrap();
    runner.offer().unwrap();
    let mut offered = Vec::new();
    while offered.len() < 2 {
        offered.extend(runner.offered());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let [openclank_tui::Offered::Link(link), said] = &offered[..] else {
        panic!("{offered:?}");
    };
    assert!(link.starts_with("https://127.0.0.1:9/#"), "{link}");
    assert_eq!(
        *said,
        openclank_tui::Offered::Said(
            "Remote can't reach the relay at wss://127.0.0.1:9/; check that it's running."
                .to_owned()
        )
    );
}

#[tokio::test]
async fn a_keychain_that_refuses_a_paired_phones_key_keeps_remote_off_and_writes_no_file() {
    use openclank_tui::Remote as _;

    let dir = Scratch::created("remote-refused-phone");
    let config = dir.join("config");
    let before = FakeKeychain::default();
    let secrets = Secrets::new(&before, &config, None);
    secrets.identity().unwrap();
    let phone = openclank_noise::KeyPair::generate().unwrap();
    let pre_shared = openclank_noise::Secret::from_bytes([6; 32]);
    super::phones::add(&config, &secrets, "Pixel 9", phone.public(), &pre_shared).unwrap();
    let mut settings = Line::parse("local https://tunnel.example.net")
        .unwrap()
        .settings;
    settings.kept = secrets.kept_in();
    super::settings::write(&config, &settings).unwrap();
    let computer = before.held("remote.computer").unwrap();
    let account = format!("remote.phone.{}", openclank_noise::hex(phone.public()));
    let keychain = FakeKeychain::with("remote.computer", &computer).refusing(&account);

    let mut runner = super::Runner::new(
        config.clone(),
        dir.join("data"),
        Box::new(keychain),
        tokio::runtime::Handle::current(),
    );
    let refused = runner.turn_on(None).unwrap_err();

    assert!(refused.contains("keychain"), "{refused}");
    assert_eq!(runner.state(), State::Off);
    assert!(
        !config.join("keys").exists(),
        "nothing falls back to a file"
    );
}

#[tokio::test]
async fn turning_on_reads_each_paired_phones_key_and_forgetting_one_lets_it_go() {
    use openclank_tui::Remote as _;

    let dir = Scratch::created("remote-loaded");
    let config = dir.join("config");
    let none = FakeKeychain::unreachable();
    let secrets = Secrets::new(&none, &config, None);
    secrets.set_token(SECRET).unwrap();
    let phone = openclank_noise::KeyPair::generate().unwrap();
    let pre_shared = openclank_noise::Secret::from_bytes([6; 32]);
    super::phones::add(&config, &secrets, "Pixel 9", phone.public(), &pre_shared).unwrap();
    // Nothing listens on port 9 here, so the relay is only unreachable.
    let mut settings = Line::parse(&format!("https://127.0.0.1:9 {SECRET}"))
        .unwrap()
        .settings;
    settings.kept = secrets.kept_in();
    super::settings::write(&config, &settings).unwrap();
    let mut runner = super::Runner::new(
        config,
        dir.join("data"),
        Box::new(FakeKeychain::unreachable()),
        tokio::runtime::Handle::current(),
    );
    runner.turn_on(None).unwrap();
    let desk = Arc::clone(&runner.on.as_ref().unwrap().desk);
    let paired = || connection::lock(&desk).paired.clone();
    assert_eq!(paired().get(phone.public()), Some(&pre_shared));

    runner.forget("Pixel 9").unwrap();

    assert!(paired().is_empty());
}

#[test]
fn an_ipv6_host_is_connected_to_and_its_certificate_named_without_its_brackets() {
    use std::net::ToSocketAddrs as _;

    let ipv6 = host(&Url::parse("wss://[::1]:8443/").unwrap()).unwrap();
    assert_eq!(ipv6, "::1");
    let socket: Vec<_> = (ipv6.as_str(), 8443).to_socket_addrs().unwrap().collect();
    assert_eq!(socket, ["[::1]:8443".parse().unwrap()]);
    assert!(matches!(
        rustls::pki_types::ServerName::try_from(ipv6),
        Ok(rustls::pki_types::ServerName::IpAddress(_))
    ));
    assert_eq!(
        host(&Url::parse("https://tunnel.example.net/").unwrap()).as_deref(),
        Some("tunnel.example.net")
    );
}

mod pairing;
