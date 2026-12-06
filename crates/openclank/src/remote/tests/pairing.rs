//! A phone pairing and reconnecting through a relay, as its page does: the
//! desk's question, the phones file and the pre-shared keys, forgetting, a
//! tampered message, and the phone's screen sent to the connection it was
//! drawn for.

use futures_util::{SinkExt as _, StreamExt as _};
use openclank_noise::{
    Channel, Closing, Event, Frame, Handshake, Hello, KeyPair, Link, PublicKey, Refusal,
    STILL_HERE, Secret, Side, Taken, Update, introduction,
};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{WebSocketStream, client_async};

use openclank_page::phone::{Heard, Paired, Phone as PagePhone};
use openclank_tui::{Asking, PhoneScreen};

use super::*;
use crate::remote::connection::{ToPhone, lock};
use crate::remote::page::Offer;
use crate::remote::phones::{self, Forget};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;

/// The pre-shared key the phones these tests pair make.
const PRE_SHARED: Secret = Secret::from_bytes([6; 32]);

/// A page at the relay serving the room at `address`, the session's.
async fn page(address: &str) -> WebSocketStream<TcpStream> {
    let address = address.replace("/session?", "/page?");
    let port = url::Url::parse(&address).unwrap().port().unwrap();
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client_async(address.as_str(), tcp).await.unwrap().0
}

/// Sends `frame` to the session.
async fn send(page: &mut WebSocketStream<TcpStream>, frame: Frame) {
    page.send(Message::Binary(frame.to_bytes().into()))
        .await
        .unwrap();
}

/// The session's next frame, if one comes within half a second.
async fn reply(page: &mut WebSocketStream<TcpStream>) -> Option<Frame> {
    let next = tokio::time::timeout(Duration::from_millis(500), page.next());
    match next.await {
        Ok(Some(Ok(Message::Binary(bytes)))) => Some(Frame::from_bytes(&bytes).unwrap()),
        _ => None,
    }
}

/// A session joined to a relay, with its phones in its own directory and
/// their pre-shared keys in a keychain.
async fn joined(label: &str) -> (watch::Receiver<State>, Desked, String) {
    joined_keeping(label, (Arc::default(), Kept::Keychain)).await
}

/// As [`joined`], with the pre-shared keys in `keychain` or the private
/// files, as `kept` says.
async fn joined_keeping(
    label: &str,
    kept: (Arc<FakeKeychain>, Kept),
) -> (watch::Receiver<State>, Desked, String) {
    let dir = Scratch::created(label);
    let address = relay(0, &dir).await;
    let owner = Owner::claim(&dir.join("data")).unwrap();
    let (mut state, desked, _task) = start_pairing(&address, RELAYS, owner, dir, kept);
    assert!(reaches(&mut state, State::Connected).await);
    (state, desked, address)
}

/// Pairs `phone` as `name`, with [`PRE_SHARED`], as the desk's yes does.
fn paired(desked: &Desked, name: &str, phone: &KeyPair) {
    phones::add(
        &desked.dir,
        &desked.secrets(),
        name,
        phone.public(),
        &PRE_SHARED,
    )
    .unwrap();
}

/// A new offer at the desk, and its secret.
fn offered(desked: &Desked) -> Secret {
    let offer = Offer::new().unwrap();
    let secret = offer.secret.clone();
    lock(&desked.desk).offer = Some(offer);
    secret
}

/// Pairs `phone` as "Pixel 9" with `secret` through a new page, up to the
/// desk's question; the page and the channel, or `None` when the session
/// didn't answer the handshake.
async fn pair(
    address: &str,
    phone: &KeyPair,
    secret: &Secret,
) -> Option<(WebSocketStream<TcpStream>, Channel)> {
    let mut page = page(address).await;
    let hello = Hello::Pairing.to_bytes();
    let mut handshake = Handshake::pairing(Side::Phone, phone, secret, &hello).unwrap();
    send(&mut page, Frame::Hello(hello)).await;
    send(&mut page, Frame::Handshake(handshake.write(b"").unwrap())).await;
    let Some(Frame::Handshake(answer)) = reply(&mut page).await else {
        return None;
    };
    handshake.read(&answer).unwrap();
    let intro = introduction(&PRE_SHARED, "Pixel 9");
    send(
        &mut page,
        Frame::Handshake(handshake.write(&intro).unwrap()),
    )
    .await;
    Some((page, handshake.finish().unwrap()))
}

/// The desk's question about "Pixel 9" with `code`, if it comes to ask it
/// within five seconds.
async fn asked(desked: &Desked, code: &str) -> Option<Asking> {
    for _ in 0..50 {
        let asking = lock(&desked.desk).asking.clone();
        if let Some(asking) = asking.filter(|asking| asking.code == code) {
            return (asking.phone == "Pixel 9").then_some(asking);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

#[tokio::test]
async fn a_phone_pairs_once_the_desk_says_yes_and_its_code_pairs_no_other() {
    let (mut state, desked, address) = joined("remote-pair").await;
    let secret = offered(&desked);
    let phone = KeyPair::generate().unwrap();
    let (_page, channel) = pair(&address, &phone, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    assert!(
        phones::read(&desked.dir).unwrap().is_empty(),
        "not before yes"
    );
    desked.answers.send((question, true)).unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    let paired = phones::read(&desked.dir).unwrap();
    assert_eq!(paired.len(), 1);
    assert_eq!(paired[0].name, "Pixel 9");
    assert_eq!(paired[0].key().as_ref(), Some(phone.public()));
    assert!(lock(&desked.desk).asking.is_none());
    // The code was used: another phone that has it gets no answer.
    let other = KeyPair::generate().unwrap();
    assert!(pair(&address, &other, &secret).await.is_none());
    assert_eq!(phones::read(&desked.dir).unwrap().len(), 1);
}

#[tokio::test]
async fn a_no_at_the_desk_pairs_nothing_and_an_unpaired_phone_cant_reconnect() {
    let (mut state, desked, address) = joined("remote-no").await;
    let secret = offered(&desked);
    let phone = KeyPair::generate().unwrap();
    let (_page, channel) = pair(&address, &phone, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    desked.answers.send((question, false)).unwrap();
    assert!(reconnect(&address, &phone, &desked).await.is_none());
    assert_eq!(phones::read(&desked.dir).unwrap(), Vec::new());
    assert_eq!(*state.borrow_and_update(), State::Connected);
}

/// Reconnects `phone` with [`PRE_SHARED`] through a new page; the page and
/// the channel, or `None` when the session didn't answer.
async fn reconnect(
    address: &str,
    phone: &KeyPair,
    desked: &Desked,
) -> Option<(WebSocketStream<TcpStream>, Channel)> {
    let computer = desked.computer.public();
    let (mut page, mut handshake) = reconnecting(address, phone, computer, &PRE_SHARED).await;
    let Some(Frame::Handshake(answer)) = reply(&mut page).await else {
        return None;
    };
    handshake.read(&answer).unwrap();
    Some((page, handshake.finish().unwrap()))
}

/// Starts reconnecting `phone` to `computer` with `secret` through a new
/// page: its hello and first message sent, the page and the handshake.
async fn reconnecting(
    address: &str,
    phone: &KeyPair,
    computer: &PublicKey,
    secret: &Secret,
) -> (WebSocketStream<TcpStream>, Handshake) {
    let mut page = page(address).await;
    let hello = Hello::Reconnecting(*phone.public()).to_bytes();
    let mut handshake =
        Handshake::reconnecting(Side::Phone, phone, computer, secret, &hello).unwrap();
    send(&mut page, Frame::Hello(hello)).await;
    send(&mut page, Frame::Handshake(handshake.write(b"").unwrap())).await;
    (page, handshake)
}

#[tokio::test]
async fn a_paired_phone_reconnects_and_forgetting_it_from_a_shell_cuts_it_off() {
    let (mut state, desked, address) = joined("remote-forget").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut page, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    phones::forget(&desked.dir, &desked.secrets(), Forget::Named("Pixel 9")).unwrap();
    // The held connection looks at the file once a second.
    let cut_off = state.wait_for(|now| *now == State::Connected);
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_secs(2), cut_off).await,
            Ok(Ok(_))
        ),
        "cut off within its look, a second, with room for a slow machine"
    );
    assert_eq!(
        said(&mut page, &mut channel).await,
        Some(Closing::Forgotten.to_bytes().to_vec()),
        "told why first"
    );
    assert!(reconnect(&address, &phone, &desked).await.is_none());
}

/// What the session next says on `channel` but that it's still here, if
/// it says anything within half a second.
async fn said(page: &mut WebSocketStream<TcpStream>, channel: &mut Channel) -> Option<Vec<u8>> {
    loop {
        let Some(Frame::Sealed(sealed)) = reply(page).await else {
            return None;
        };
        let text = channel.open(&sealed).unwrap();
        if text != STILL_HERE {
            return Some(text);
        }
    }
}

#[tokio::test]
async fn turning_remote_off_tells_the_connected_phone_and_ends_once_its_page_closes() {
    let (mut state, desked, address) = joined("remote-off").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut page, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    desked.stop.cancel();
    assert_eq!(
        said(&mut page, &mut channel).await,
        Some(Closing::TurnedOff.to_bytes().to_vec())
    );
    // The connection waits for the page, which closes as the word asks; it
    // ends, dropping the state's sender, sooner than it would wait for a
    // page that stays.
    let held = tokio::time::timeout(Duration::from_millis(300), state.wait_for(|_| false));
    assert!(held.await.is_err(), "still held");
    page.close(None).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(1), state.wait_for(|_| false));
    assert!(matches!(ended.await, Ok(Err(_))), "ended");
}

#[tokio::test]
async fn turning_off_while_the_screen_goes_out_tells_the_phone_in_a_word_it_can_open() {
    // Turning off and an update are ready at once, and either may be taken
    // first, so it's tried a few times.
    for round in 0..6 {
        let (mut state, desked, address) = joined(&format!("remote-off-busy-{round}")).await;
        let phone = KeyPair::generate().unwrap();
        paired(&desked, "Pixel 9", &phone);
        let (mut page, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
        assert!(reaches(&mut state, State::Attached).await);
        desked
            .to_phone
            .send((1, ToPhone::Update(update("ls"))))
            .unwrap();
        desked.stop.cancel();
        let closing = Closing::TurnedOff.to_bytes().to_vec();
        let mut last = None;
        // Each message opens in turn, or `said` fails.
        while let Some(text) = said(&mut page, &mut channel).await {
            let done = text == closing;
            last = Some(text);
            if done {
                break;
            }
        }
        assert_eq!(last, Some(closing), "round {round}");
    }
}

#[tokio::test]
async fn a_tampered_message_from_the_phone_ends_the_connection() {
    let (mut state, desked, address) = joined("remote-tampered").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut page, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    let mut altered = channel.seal(b"ls").unwrap();
    altered[0] ^= 1;
    send(&mut page, Frame::Sealed(altered)).await;
    assert!(reaches(&mut state, State::Connecting).await, "closed");
    assert!(
        reaches(&mut state, State::Connected).await,
        "and opened again"
    );
}

#[tokio::test]
async fn the_phones_page_closing_drops_its_connection_and_its_question() {
    let (mut state, desked, address) = joined("remote-left").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut page, _channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    page.close(None).await.unwrap();
    // Sooner than reconnecting could: the session's own connection stays.
    let gone = state.wait_for(|now| *now == State::Connected);
    assert!(
        matches!(
            tokio::time::timeout(Duration::from_millis(800), gone).await,
            Ok(Ok(_))
        ),
        "phone gone, connection kept"
    );
    let secret = offered(&desked);
    let other = KeyPair::generate().unwrap();
    let (mut page, channel) = pair(&address, &other, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    page.close(None).await.unwrap();
    for _ in 0..20 {
        if lock(&desked.desk).asking.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        lock(&desked.desk).asking.is_none(),
        "no question for a phone that left"
    );
    desked.answers.send((question, true)).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        phones::read(&desked.dir).unwrap().len(),
        1,
        "nothing paired"
    );
}

#[tokio::test]
async fn a_phone_that_cant_be_kept_isnt_connected_and_the_desk_says_why() {
    let (mut state, desked, address) = joined("remote-unkept").await;
    // A folder where the phones file goes can't be read or replaced.
    std::fs::create_dir_all(desked.dir.join("phones.toml")).unwrap();
    let secret = offered(&desked);
    let phone = KeyPair::generate().unwrap();
    let (_page, channel) = pair(&address, &phone, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    desked.answers.send((question, true)).unwrap();
    for _ in 0..20 {
        if lock(&desked.desk).problem.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let problem = lock(&desked.desk).problem.clone().unwrap_or_default();
    assert!(
        problem.starts_with("Remote: Pixel 9 wasn't paired: "),
        "{problem}"
    );
    assert!(problem.contains("phones.toml"), "{problem}");
    assert_eq!(
        *state.borrow_and_update(),
        State::Connected,
        "not connected"
    );
}

#[tokio::test]
async fn a_malformed_frame_on_an_open_channel_ends_the_connection() {
    let (mut state, desked, address) = joined("remote-malformed").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut page, _channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    page.send(Message::Binary(vec![9, 1, 2].into()))
        .await
        .unwrap();
    assert!(reaches(&mut state, State::Connecting).await, "closed");
}

#[tokio::test]
async fn a_second_paired_phone_replaces_the_first_whose_page_is_closed() {
    let (mut state, desked, address) = joined("remote-second").await;
    let (first, second) = (KeyPair::generate().unwrap(), KeyPair::generate().unwrap());
    paired(&desked, "Pixel 9", &first);
    paired(&desked, "iPad", &second);
    let (mut first_page, _first) = reconnect(&address, &first, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    let (_second_page, _second) = reconnect(&address, &second, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(Ok(message)) = first_page.next().await {
            if message.is_close() {
                break;
            }
        }
    });
    assert!(ended.await.is_ok(), "the first phone's page is closed");
}

#[tokio::test]
async fn an_answer_for_a_phone_that_was_replaced_pairs_no_other() {
    let (mut state, desked, address) = joined("remote-replaced").await;
    let first = KeyPair::generate().unwrap();
    let first_secret = offered(&desked);
    let (_first_page, first_channel) = pair(&address, &first, &first_secret).await.unwrap();
    let shown = asked(&desked, &first_channel.code().to_string())
        .await
        .unwrap();
    // A second code, in someone else's hands, and a phone of the same name.
    let second = KeyPair::generate().unwrap();
    let second_secret = offered(&desked);
    let (_second_page, second_channel) = pair(&address, &second, &second_secret).await.unwrap();
    let replacing = asked(&desked, &second_channel.code().to_string())
        .await
        .unwrap();
    desked.answers.send((shown, true)).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        phones::read(&desked.dir).unwrap(),
        Vec::new(),
        "nothing paired"
    );
    assert_ne!(*state.borrow_and_update(), State::Attached);
    assert_eq!(
        lock(&desked.desk).asking.as_ref(),
        Some(&replacing),
        "still asking"
    );
    desked.answers.send((replacing, true)).unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    let paired = phones::read(&desked.dir).unwrap();
    assert_eq!(paired.len(), 1);
    assert_eq!(paired[0].key().as_ref(), Some(second.public()));
}

/// Tells the session the phone's page is `width` by `height`.
async fn resize(
    page: &mut WebSocketStream<TcpStream>,
    channel: &mut Channel,
    width: u16,
    height: u16,
) {
    let event = Event::Resize { width, height }.to_bytes();
    send(page, Frame::Sealed(channel.seal(&event).unwrap())).await;
}

/// The desk's phone screen once it's the connection `attachment`'s, if it
/// comes to be within five seconds.
async fn screen(desked: &Desked, attachment: u64) -> Option<PhoneScreen> {
    for _ in 0..50 {
        let phone = lock(&desked.desk).phone;
        if let Some(phone) = phone.filter(|phone| phone.attachment == attachment) {
            return Some(phone);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

/// A whole screen of one cell, drawn for `attachment`.
fn update(text: &str) -> Update {
    Update {
        number: 1,
        whole: true,
        width: 48,
        height: 40,
        cursor: None,
        cells: vec![openclank_noise::Cell {
            x: 0,
            y: 0,
            symbol: text.to_owned(),
            style: openclank_noise::Style::default(),
            wide: false,
        }],
    }
}

/// The update the session sent next, if one comes within half a second.
async fn shown(page: &mut WebSocketStream<TcpStream>, channel: &mut Channel) -> Option<Update> {
    let Some(Frame::Sealed(sealed)) = reply(page).await else {
        return None;
    };
    Some(Update::from_bytes(&channel.open(&sealed).unwrap()).unwrap())
}

#[tokio::test]
async fn a_phone_that_says_its_size_while_the_desk_is_asked_is_shown_its_screen_after_yes() {
    let (mut state, desked, address) = joined("remote-screen").await;
    let secret = offered(&desked);
    let phone = KeyPair::generate().unwrap();
    let (mut page, mut channel) = pair(&address, &phone, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    resize(&mut page, &mut channel, 48, 40).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lock(&desked.desk).phone, None, "not before yes");
    assert_eq!(
        lock(&desked.desk).asking.as_ref(),
        Some(&question),
        "still asked"
    );

    desked.answers.send((question, true)).unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    let shown_at = screen(&desked, 1).await.unwrap();
    desked
        .to_phone
        .send((1, ToPhone::Update(update("a"))))
        .unwrap();

    assert_eq!((shown_at.width, shown_at.height), (48, 40));
    assert_eq!(shown(&mut page, &mut channel).await, Some(update("a")));
}

#[tokio::test]
async fn a_screen_drawn_for_an_earlier_connection_isnt_sent_to_the_next() {
    let (mut state, desked, address) = joined("remote-stale").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut first, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lock(&desked.desk).phone, None, "no size, no screen");
    resize(&mut first, &mut channel, 48, 40).await;
    assert!(screen(&desked, 1).await.is_some());

    let (mut page, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
    resize(&mut page, &mut channel, 30, 20).await;
    let again = screen(&desked, 2).await.unwrap();
    desked
        .to_phone
        .send((1, ToPhone::Update(update("old"))))
        .unwrap();
    desked
        .to_phone
        .send((2, ToPhone::Update(update("new"))))
        .unwrap();

    assert_eq!((again.width, again.height), (30, 20));
    assert_eq!(shown(&mut page, &mut channel).await, Some(update("new")));
}

#[tokio::test]
async fn a_page_reporting_a_huge_or_tiny_size_is_drawn_at_the_largest_or_smallest() {
    let (mut state, desked, address) = joined("remote-clamped").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let (mut page, mut channel) = reconnect(&address, &phone, &desked).await.unwrap();
    assert!(reaches(&mut state, State::Attached).await);

    resize(&mut page, &mut channel, 60_000, 60_000).await;
    let huge = screen(&desked, 1).await.unwrap();
    resize(&mut page, &mut channel, 1, 1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let tiny = lock(&desked.desk).phone.unwrap();

    assert_eq!((huge.width, huge.height), (500, 300));
    assert_eq!((tiny.width, tiny.height), (20, 8));
}

/// The next event the session heard from the phone, if one comes within
/// half a second.
async fn heard(desked: &mut Desked) -> Option<(u64, Event)> {
    tokio::time::timeout(Duration::from_millis(500), desked.events.recv())
        .await
        .ok()
        .flatten()
}

#[tokio::test]
async fn a_phones_events_reach_the_session_only_once_its_paired_and_its_prompt_is_said_taken() {
    let (mut state, mut desked, address) = joined("remote-events").await;
    let secret = offered(&desked);
    let phone = KeyPair::generate().unwrap();
    let (mut page, mut channel) = pair(&address, &phone, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    let prompt = Event::Prompt {
        number: 1,
        text: "ls".to_owned(),
    };
    send(
        &mut page,
        Frame::Sealed(channel.seal(&prompt.to_bytes()).unwrap()),
    )
    .await;
    assert_eq!(heard(&mut desked).await, None, "nothing before yes");

    desked.answers.send((question, true)).unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    send(
        &mut page,
        Frame::Sealed(channel.seal(&prompt.to_bytes()).unwrap()),
    )
    .await;
    let event = heard(&mut desked).await;
    desked.to_phone.send((1, ToPhone::Taken(1))).unwrap();
    let Some(Frame::Sealed(sealed)) = reply(&mut page).await else {
        panic!("nothing sent")
    };

    assert_eq!(event, Some((1, prompt)));
    assert_eq!(
        Taken::from_bytes(&channel.open(&sealed).unwrap()),
        Ok(Taken(1))
    );
}

/// The session's refusal of what `frames` start, if it refuses.
async fn refused(address: &str, frames: &[Frame]) -> Option<Refusal> {
    let mut page = page(address).await;
    for frame in frames {
        send(&mut page, frame.clone()).await;
    }
    match reply(&mut page).await {
        Some(Frame::Refused(refusal)) => Some(refusal),
        _ => None,
    }
}

#[tokio::test]
async fn a_page_of_another_version_an_expired_code_or_an_unpaired_phone_is_told_why() {
    let (_state, desked, address) = joined("remote-refused").await;
    let other_version = Frame::Hello(vec![openclank_noise::VERSION + 1, 0]);
    let phone = KeyPair::generate().unwrap();
    // A phone paired before pre-shared keys says hello in version 1.
    let first_version = Frame::Hello([&[1, 1][..], phone.public()].concat());
    let unpaired = Frame::Hello(Hello::Reconnecting(*phone.public()).to_bytes());

    for older_or_newer in [other_version, first_version] {
        assert_eq!(
            refused(&address, &[older_or_newer]).await,
            Some(Refusal::Version(openclank_noise::VERSION))
        );
    }
    assert_eq!(
        refused(&address, &[unpaired]).await,
        Some(Refusal::NotPaired)
    );
    assert_eq!(
        refused(&address, &[Frame::Hello(Hello::Pairing.to_bytes())]).await,
        Some(Refusal::Expired),
        "no code offered"
    );
    drop(desked);
}

/// What the page's phone hears next from `page`, answering the handshake
/// as the page does, until it hears something else.
async fn hear(page: &mut WebSocketStream<TcpStream>, phone: &mut PagePhone) -> Vec<Heard> {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(5), page.next()).await;
        let Ok(Some(Ok(Message::Binary(bytes)))) = next else {
            return Vec::new();
        };
        let mut others = Vec::new();
        for heard in phone.take(&bytes).unwrap() {
            match heard {
                Heard::Reply(reply) => page.send(Message::Binary(reply.into())).await.unwrap(),
                heard => others.push(heard),
            }
        }
        if !others.is_empty() {
            return others;
        }
    }
}

/// Sends `event` from the page's phone.
async fn tell(page: &mut WebSocketStream<TcpStream>, phone: &mut PagePhone, event: &Event) {
    let message = phone.send(event).unwrap().unwrap();
    page.send(Message::Binary(message.into())).await.unwrap();
}

#[tokio::test]
async fn the_pages_own_code_pairs_is_shown_its_screen_has_its_prompt_taken_and_reconnects() {
    let (mut state, mut desked, address) = joined("remote-page").await;
    let secret = offered(&desked);
    let room = address.split("room=").nth(1).unwrap();
    let link = Link {
        room: openclank_noise::unhex(room).unwrap(),
        computer: *desked.computer.public(),
        secret,
    };
    let (mut phone, first) = PagePhone::pair(&link, "Pixel 9").unwrap();
    let mut page = page(&address).await;
    for message in first {
        page.send(Message::Binary(message.into())).await.unwrap();
    }

    let [Heard::Code(code)] = &hear(&mut page, &mut phone).await[..] else {
        panic!("no code")
    };
    let question = asked(&desked, code).await.unwrap();
    tell(
        &mut page,
        &mut phone,
        &Event::Resize {
            width: 48,
            height: 40,
        },
    )
    .await;
    desked.answers.send((question, true)).unwrap();
    assert!(reaches(&mut state, State::Attached).await);
    assert!(screen(&desked, 1).await.is_some());
    desked
        .to_phone
        .send((1, ToPhone::Update(update("a"))))
        .unwrap();
    let shown = hear(&mut page, &mut phone).await;
    let prompt = Event::Prompt {
        number: 1,
        text: "ls".to_owned(),
    };
    tell(&mut page, &mut phone, &prompt).await;
    let sent = heard(&mut desked).await;
    desked.to_phone.send((1, ToPhone::Taken(1))).unwrap();

    assert_eq!(shown, [Heard::Connected, Heard::Update(update("a"))]);
    assert_eq!(sent, Some((1, prompt)));
    assert_eq!(hear(&mut page, &mut phone).await, [Heard::Taken(Taken(1))]);
    assert_eq!(
        phones::read(&desked.dir).unwrap()[0].key().as_ref(),
        Some(phone.paired().keys.public())
    );

    // Its page closes, and opens again with what it kept.
    page.close(None).await.unwrap();
    let kept = Paired::from_text(&phone.paired().to_text()).unwrap();
    let (mut phone, first) = PagePhone::reconnect(kept).unwrap();
    let mut page = self::page(&address).await;
    for message in first {
        page.send(Message::Binary(message.into())).await.unwrap();
    }
    assert_eq!(hear(&mut page, &mut phone).await, [Heard::Connected]);
}

#[tokio::test]
async fn a_pre_shared_key_is_kept_where_remote_secrets_says_and_forgetting_the_phone_removes_both()
{
    for kept in [Kept::Keychain, Kept::File] {
        let label = format!("remote-kept-{}", kept.name());
        let (mut state, desked, address) = joined_keeping(&label, (Arc::default(), kept)).await;
        let mut settings = Line::parse("local https://tunnel.example.net")
            .unwrap()
            .settings;
        settings.kept = Some(kept);
        crate::remote::settings::write(&desked.dir, &settings).unwrap();
        let secret = offered(&desked);
        let phone = KeyPair::generate().unwrap();
        let (_page, channel) = pair(&address, &phone, &secret).await.unwrap();
        let question = asked(&desked, &channel.code().to_string()).await.unwrap();
        desked.answers.send((question, true)).unwrap();
        assert!(reaches(&mut state, State::Attached).await);

        let listed = std::fs::read_to_string(desked.dir.join("phones.toml")).unwrap();
        for written in [
            STANDARD_NO_PAD.encode(PRE_SHARED.bytes()),
            openclank_noise::hex(PRE_SHARED.bytes()),
        ] {
            assert!(!listed.contains(&written[..8]), "{listed}");
        }
        let account = format!("remote.phone.{}", openclank_noise::hex(phone.public()));
        let file = desked.dir.join("keys").join(&account);
        assert_eq!(
            desked.keychain.held(&account).is_some(),
            kept == Kept::Keychain
        );
        assert_eq!(file.exists(), kept == Kept::File);
        assert_eq!(
            desked.secrets().phone(phone.public()).unwrap(),
            Some(PRE_SHARED)
        );

        let gone = crate::remote::forget(
            desked.keychain.as_ref(),
            &desked.dir,
            Forget::Named("Pixel 9"),
        )
        .unwrap();
        assert_eq!(gone.len(), 1);
        assert_eq!(phones::read(&desked.dir).unwrap(), Vec::new());
        assert_eq!(desked.keychain.held(&account), None);
        assert!(!file.exists());
        assert!(reconnect(&address, &phone, &desked).await.is_none());
    }
}

#[tokio::test]
async fn a_phone_with_another_pre_shared_key_gets_no_answer_and_one_whose_key_is_gone_isnt_paired()
{
    let (mut state, mut desked, address) = joined("remote-other-key").await;
    let phone = KeyPair::generate().unwrap();
    paired(&desked, "Pixel 9", &phone);
    let other = Secret::from_bytes([8; 32]);
    let computer = desked.computer.public();

    let (mut page, _) = reconnecting(&address, &phone, computer, &other).await;
    assert_eq!(reply(&mut page).await, None, "its first message failed");
    // Without a channel, nothing it sends reaches the session.
    let key = Event::Key {
        key: openclank_noise::event::Key {
            code: openclank_noise::event::Code::Enter,
            modifiers: 0,
        },
        seen: 0,
    };
    send(&mut page, Frame::Sealed(key.to_bytes())).await;
    assert_eq!(heard(&mut desked).await, None);
    assert_ne!(*state.borrow_and_update(), State::Attached);

    desked.secrets().forget_phone(phone.public()).unwrap();
    let hello = Frame::Hello(Hello::Reconnecting(*phone.public()).to_bytes());
    assert_eq!(
        refused(&address, &[hello]).await,
        Some(Refusal::NotPaired),
        "listed, but without its key"
    );
}

#[tokio::test]
async fn a_keychain_that_fails_pairs_no_phone_writes_no_file_and_never_says_a_phone_isnt_paired() {
    let keychain = Arc::new(FakeKeychain::default());
    let kept = (Arc::clone(&keychain), Kept::Keychain);
    let (mut state, desked, address) = joined_keeping("remote-locked", kept).await;
    let listed = KeyPair::generate().unwrap();
    paired(&desked, "iPad", &listed);
    keychain.set_locked(true);

    let secret = offered(&desked);
    let phone = KeyPair::generate().unwrap();
    let (_page, channel) = pair(&address, &phone, &secret).await.unwrap();
    let question = asked(&desked, &channel.code().to_string()).await.unwrap();
    desked.answers.send((question, true)).unwrap();
    let unpaired = problem(&desked, "Remote: Pixel 9 wasn't paired: ").await;
    assert!(unpaired.contains("keychain"), "{unpaired}");
    assert_eq!(phones::read(&desked.dir).unwrap().len(), 1, "only the iPad");
    assert!(
        !desked.dir.join("keys").exists(),
        "nothing falls back to a file"
    );
    assert_ne!(*state.borrow_and_update(), State::Attached);

    let computer = desked.computer.public();
    let (mut page, _) = reconnecting(&address, &listed, computer, &PRE_SHARED).await;
    assert!(
        ended_without_a_word(&mut page).await,
        "not let in, not told why, and its page opens the connection again"
    );
    let locked = problem(&desked, "Remote: a paired phone can't connect: ").await;
    assert!(locked.contains("keychain"), "{locked}");

    keychain.set_locked(false);
    // The session joins its room again, and the page, still paired, gets in.
    assert!(reaches(&mut state, State::Connecting).await);
    assert!(reaches(&mut state, State::Connected).await);
    assert!(reconnect(&address, &listed, &desked).await.is_some());
    assert!(reaches(&mut state, State::Attached).await);
    assert_eq!(
        lock(&desked.desk).problem,
        None,
        "said until a phone is let in"
    );
}

/// Whether `page`'s connection ends within five seconds with nothing said
/// on it, which has the phone's page open it again.
async fn ended_without_a_word(page: &mut WebSocketStream<TcpStream>) -> bool {
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match page.next().await {
                Some(Ok(Message::Binary(_))) => return false,
                Some(Ok(Message::Close(_)) | Err(_)) | None => return true,
                Some(Ok(_)) => {}
            }
        }
    });
    ended.await.unwrap_or(false)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_keychain_waiting_to_be_unlocked_holds_up_neither_the_desk_nor_turning_remote_off() {
    let (keychain, release) = FakeKeychain::waiting();
    let kept = (Arc::new(keychain), Kept::Keychain);
    let (state, desked, address) = joined_keeping("remote-waiting", kept).await;
    let phone = KeyPair::generate().unwrap();
    let elsewhere = FakeKeychain::default();
    let secrets = Secrets::new(&elsewhere, &desked.dir, Some(Kept::Keychain));
    phones::add(
        &desked.dir,
        &secrets,
        "Pixel 9",
        phone.public(),
        &PRE_SHARED,
    )
    .unwrap();

    let computer = desked.computer.public();
    let _page = reconnecting(&address, &phone, computer, &PRE_SHARED).await;
    // A task blocked on the keychain would stall the runtime's timers too,
    // so the waits here are the thread's own: long enough for the session
    // to be waiting on the keychain, and then for it to stop.
    std::thread::sleep(Duration::from_millis(300));
    let desk_free = desked.desk.try_lock().is_ok();
    desked.stop.cancel();
    let stopped = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        state.has_changed().is_err()
    });
    drop(release);
    assert!(desk_free, "the desk isn't held");
    assert!(stopped, "turned off at once");
}

/// What the desk says once a phone wasn't paired or let in, starting with
/// `start`, if it comes to say it within two seconds.
async fn problem(desked: &Desked, start: &str) -> String {
    for _ in 0..20 {
        let problem = lock(&desked.desk).problem.clone();
        if let Some(problem) = problem.filter(|problem| problem.starts_with(start)) {
            return problem;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the desk didn't say `{start}`")
}
