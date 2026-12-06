//! The session's connection to the relay: a WebSocket to the computer's
//! room, with the relay's token, opened again a while after it drops, until
//! remote is turned off, the relay refuses this computer, or another session
//! on this computer takes remote over. While it's open, the page at the
//! relay pairs or reconnects a phone through it, the phone's screen goes
//! out on it, and the phone and the session tell each other they're still
//! there; a phone that's cut off is told why first.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use openclank_noise::{
    Closing, Event, Frame, GONE_AFTER, HelloError, KeyPair, PublicKey, Refusal, STILL_HERE,
    STILL_HERE_EVERY, Secret, Taken, Update, VERSION,
};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::ConfigVerifierExt as _;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::{self, Message, http};
use tokio_tungstenite::{WebSocketStream, client_async};
use tokio_util::sync::CancellationToken;
use url::Url;

use openclank_tui::{Asking, PhoneScreen, RemoteState};

use super::LocalRelay;
use super::identity::{Kept, SecretError, Secrets};
use super::owner::Owner;
use super::page::{self, FromPage, Offer, Page, PageError, Paired};
use super::phones;
use crate::keys::Keychain;

/// The first wait before opening the connection again; each failure
/// doubles it, up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_secs(1);

/// The longest wait before opening the connection again.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How often a held connection looks at who has remote.
const OWNED: Duration = Duration::from_secs(1);

/// How long opening the connection may take.
const OPENING: Duration = Duration::from_secs(15);

/// The smallest screen a phone is drawn at, in columns and rows; a page
/// that reports less gets this.
const SMALLEST: (u16, u16) = (20, 8);

/// The largest, so a page can't have the session draw a screen of any size.
const LARGEST: (u16, u16) = (500, 300);

/// How long turning remote off waits for the connected phone's page to
/// close once it's told why, before the connection, and a relay on this
/// computer, go.
const TOLD: Duration = Duration::from_secs(2);

/// What the session and its connection share while remote is on.
#[derive(Debug, Default)]
pub(crate) struct Desk {
    /// The QR code's secret, until a phone uses it.
    pub(crate) offer: Option<Offer>,
    /// The phone that has paired and waits for the desk's answer.
    pub(crate) asking: Option<Asking>,
    /// Why the last phone the desk said yes to wasn't kept, or a paired
    /// phone wasn't let in, until one is.
    pub(crate) problem: Option<String>,
    /// The connected phone's screen, once its page has said its size.
    pub(crate) phone: Option<PhoneScreen>,
}

/// The desk shared at `desk`, which no panic leaves unusable.
pub(crate) fn lock(desk: &Mutex<Desk>) -> MutexGuard<'_, Desk> {
    desk.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a page pairs and reconnects with.
pub(crate) struct Pairing {
    pub(crate) keys: KeyPair,
    /// The configuration directory, whose phones file is read whenever a
    /// phone is looked up, so that one forgotten from a shell is too.
    pub(crate) dir: PathBuf,
    /// The keychain, which holds the phones' pre-shared keys when `kept`
    /// says so.
    pub(crate) keychain: Arc<dyn Keychain>,
    /// Where the remote's secrets are kept, as `[remote] secrets` records.
    pub(crate) kept: Option<Kept>,
    pub(crate) desk: Arc<Mutex<Desk>>,
    /// The desk's answers, each to the question it was given for.
    pub(crate) answers: mpsc::UnboundedReceiver<(Asking, bool)>,
    /// What goes to the phone, each for the attachment it was meant for.
    pub(crate) to_phone: mpsc::UnboundedReceiver<(u64, ToPhone)>,
    /// What the connected phone sent, but its size, with its attachment.
    pub(crate) events: mpsc::UnboundedSender<(u64, Event)>,
    /// How many times a phone has connected, so each connection's screen
    /// is told apart.
    pub(crate) attachments: u64,
}

/// What the session sends the connected phone.
#[derive(Debug)]
pub(crate) enum ToPhone {
    /// An update of its screen.
    Update(Update),
    /// The word that its prompt with this number was taken.
    Taken(u64),
}

/// Where the session joins its room, and how it proves itself.
#[derive(Clone, Debug)]
pub(crate) struct Joining {
    /// The room's address at the relay: `wss://…/session?room=…`, or `ws://`
    /// on this computer.
    pub(crate) address: String,
    /// The relay's secret, presented as a bearer token.
    pub(crate) secret: String,
}

/// Why the connection couldn't be opened.
enum Failure {
    Refused,
    Unreachable,
}

/// Keeps the connection `joining` describes open, saying what it does on
/// `state`, until `stop` fires, the relay refuses it, or `owner` has moved.
/// Ownership is checked before every attempt, so a session another has
/// taken remote from never takes the room back. With `local`, the relay on
/// this computer is started again before an attempt whenever it isn't
/// running, as when the session it took remote from has just stopped its
/// own; it stops when this ends.
pub(crate) async fn run(
    joining: Joining,
    mut local: Option<LocalRelay>,
    owner: Owner,
    mut pairing: Pairing,
    state: watch::Sender<RemoteState>,
    stop: CancellationToken,
) {
    let mut wait = FIRST_WAIT;
    loop {
        if owner.moved() {
            state.send_replace(RemoteState::Moved);
            return;
        }
        state.send_replace(RemoteState::Connecting);
        let started = local.as_mut().map_or(Ok(()), LocalRelay::ensure);
        let opened = match started {
            Ok(()) => {
                stop.run_until_cancelled(tokio::time::timeout(OPENING, open(&joining)))
                    .await
            }
            Err(_) => Some(Ok(Err(Failure::Unreachable))),
        };
        match opened {
            None => return,
            Some(Ok(Ok(socket))) => {
                state.send_replace(RemoteState::Connected);
                wait = FIRST_WAIT;
                held(socket, &owner, &mut pairing, &state, &stop).await;
                let mut desk = lock(&pairing.desk);
                (desk.asking, desk.phone) = (None, None);
            }
            Some(Ok(Err(Failure::Refused))) => {
                state.send_replace(RemoteState::Refused);
                return;
            }
            Some(Ok(Err(Failure::Unreachable)) | Err(_)) => {
                state.send_replace(RemoteState::Unreachable);
            }
        }
        // A session that just lost remote stops now, not after the wait.
        if owner.moved() {
            state.send_replace(RemoteState::Moved);
            return;
        }
        if stop
            .run_until_cancelled(tokio::time::sleep(wait))
            .await
            .is_none()
        {
            return;
        }
        wait = (wait * 2).min(LONGEST_WAIT);
    }
}

/// Holds `socket` open until the relay ends it, `stop` fires, or `owner`
/// has moved, which is looked at every [`OWNED`], since a session that took
/// remote over may have joined another relay, or a message from the phone
/// is tampered with. Meanwhile the page pairs or reconnects a phone, the
/// desk's answers come in, the phone's screen goes out, and every
/// [`STILL_HERE_EVERY`] the connected phone is told the session is still
/// here, or the relay pinged when there's none, so nothing on the way takes
/// the connection for idle. A phone forgotten while connected is cut off at
/// the next look, and turning remote off cuts it off at once, each telling
/// it why first; a phone heard nothing from for [`GONE_AFTER`] is taken to
/// be gone. `state` and the desk show what the page has got to.
///
/// Once `stop` fires, what's being written and the word to the phone have
/// [`TOLD`] between them, so a stalled connection doesn't keep remote on.
/// Nothing sealed is dropped before that, which would leave the phone
/// unable to open the word.
async fn held<S: AsyncRead + AsyncWrite + Unpin>(
    socket: WebSocketStream<S>,
    owner: &Owner,
    pairing: &mut Pairing,
    state: &watch::Sender<RemoteState>,
    stop: &CancellationToken,
) {
    let deadline = async {
        stop.cancelled().await;
        tokio::time::sleep(TOLD).await;
    };
    tokio::select! {
        () = holding(socket, owner, pairing, state, stop) => {}
        () = deadline => {}
    }
}

/// [`held`]'s connection, without its deadline once `stop` fires.
async fn holding<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<S>,
    owner: &Owner,
    pairing: &mut Pairing,
    state: &watch::Sender<RemoteState>,
    stop: &CancellationToken,
) {
    let mut page = Page::Waiting;
    let mut phone = Attachment::default();
    let mut looked = tokio::time::interval(OWNED);
    let mut still_here = tokio::time::interval(STILL_HERE_EVERY);
    // When the page last sent anything, or the desk let its phone in.
    let mut heard = Instant::now();
    loop {
        let replies = tokio::select! {
            () = stop.cancelled() => {
                tell(&mut socket, &mut page, Closing::TurnedOff).await;
                return;
            }
            message = socket.next() => match message {
                // The relay's word that the phone's connection closed.
                Some(Ok(Message::Binary(bytes))) if bytes.is_empty() => {
                    page = Page::Waiting;
                    Vec::new()
                }
                Some(Ok(Message::Binary(bytes))) => {
                    heard = Instant::now();
                    let Some(pre_shared) = pairing.pre_shared(&bytes, stop).await else {
                        return;
                    };
                    match pairing.take(&mut page, &bytes, pre_shared) {
                        Ok(FromPage::Reply(reply)) => reply.into_iter().map(binary).collect(),
                        Ok(FromPage::Text(text)) => {
                            if let Some(event) = phone.take(&text) {
                                // A session that has stopped listening has no use for it.
                                let _ = pairing.events.send((pairing.attachments, event));
                            }
                            Vec::new()
                        }
                        // The page's connection ends with this one, and the
                        // page opens it again; one whose pre-shared key can't
                        // be read now so tries again by itself, still paired.
                        Err(PageError::Tampered | PageError::Secret(_)) => return,
                        // The page starts again with a hello, told why when it
                        // can do something about it.
                        Err(error) => refusal(&error)
                            .map(|refusal| binary(Frame::Refused(refusal).to_bytes()))
                            .into_iter()
                            .collect(),
                    }
                }
                Some(Ok(_)) => Vec::new(),
                Some(Err(_)) | None => return,
            },
            Some((asked, yes)) = pairing.answers.recv() => {
                heard = Instant::now();
                pairing.answer(&mut page, &asked, yes);
                Vec::new()
            }
            Some((attachment, message)) = pairing.to_phone.recv() => {
                match phone.send(&mut page, pairing.attachments, attachment, &message) {
                    Ok(sealed) => sealed.into_iter().map(binary).collect(),
                    Err(_) => return,
                }
            }
            _ = looked.tick() => {
                if owner.moved() {
                    return;
                }
                pairing.cut_off_forgotten(&mut page)
            }
            _ = still_here.tick() => match say_still_here(&mut page, heard) {
                Ok(message) => message.into_iter().collect(),
                Err(_) => return,
            },
        };
        let screen = phone.follow(&page, &mut pairing.attachments);
        state.send_replace(if page.key().is_some() {
            RemoteState::Attached
        } else {
            RemoteState::Connected
        });
        {
            let mut desk = lock(&pairing.desk);
            desk.asking = page.asking().map(asking);
            desk.phone = screen;
        }
        // A phone that stops reading without closing fills the relay's
        // queue, and then a send waits until TCP gives up; the connection
        // opens again instead, as for a phone gone quiet.
        for reply in replies {
            if !matches!(
                tokio::time::timeout(GONE_AFTER, socket.send(reply)).await,
                Ok(Ok(()))
            ) {
                return;
            }
        }
    }
}

/// What the session says every [`STILL_HERE_EVERY`]: [`STILL_HERE`] to the
/// phone connected to `page`, or a ping to the relay when there's none.
/// A phone last `heard` from [`GONE_AFTER`] ago or more is taken to be
/// gone instead, and nothing is said.
///
/// # Errors
///
/// Returns why the channel couldn't seal it.
fn say_still_here(
    page: &mut Page,
    heard: Instant,
) -> Result<Option<Message>, openclank_noise::Error> {
    if page.key().is_some() && heard.elapsed() >= GONE_AFTER {
        *page = Page::Waiting;
        return Ok(None);
    }
    Ok(Some(match page.seal(&STILL_HERE) {
        Some(sealed) => binary(sealed?),
        None => Message::Ping(Vec::new().into()),
    }))
}

/// Tells the phone connected to `page`, if one is, why its connection is
/// ending, and waits for its page to close, as the relay says it has, so
/// the word isn't lost with the connection.
async fn tell<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    page: &mut Page,
    closing: Closing,
) {
    let Some(Ok(sealed)) = page.seal(&closing.to_bytes()) else {
        return;
    };
    if socket.send(binary(sealed)).await.is_err() {
        return;
    }
    while let Some(Ok(message)) = socket.next().await {
        if matches!(message, Message::Binary(bytes) if bytes.is_empty()) {
            return;
        }
    }
}

/// What the page is told when `error` ends its hello or handshake: that it
/// speaks another version, its code has expired, or its phone isn't
/// paired. Anything else it isn't told.
const fn refusal(error: &PageError) -> Option<Refusal> {
    match error {
        PageError::Hello(HelloError::Version(_)) => Some(Refusal::Version(VERSION)),
        PageError::NoOffer => Some(Refusal::Expired),
        PageError::NotPaired => Some(Refusal::NotPaired),
        PageError::Hello(HelloError::Malformed)
        | PageError::Secret(_)
        | PageError::Noise(_)
        | PageError::Unexpected
        | PageError::Tampered => None,
    }
}

/// `bytes` as a WebSocket message.
fn binary(bytes: Vec<u8>) -> Message {
    Message::Binary(bytes.into())
}

/// What the session knows of the phone on a page's channel.
#[derive(Default)]
struct Attachment {
    /// Whether it's connected, not only asked about.
    connected: bool,
    /// Its page's size, once it has said.
    size: Option<(u16, u16)>,
}

impl Attachment {
    /// Takes in `text`, what the phone sent on the channel: its page's
    /// size, held between [`SMALLEST`] and [`LARGEST`], or an event for the
    /// session once the phone is connected. Anything else is dropped.
    fn take(&mut self, text: &[u8]) -> Option<Event> {
        match Event::from_bytes(text).ok()? {
            Event::Resize { width, height } => {
                self.size = Some((
                    width.clamp(SMALLEST.0, LARGEST.0),
                    height.clamp(SMALLEST.1, LARGEST.1),
                ));
                None
            }
            event => self.connected.then_some(event),
        }
    }

    /// Follows `page` after a message: a phone that has just connected is
    /// counted in `attachments`, a page without a channel has no size,
    /// and the screen the desk draws, if any, is returned.
    fn follow(&mut self, page: &Page, attachments: &mut u64) -> Option<PhoneScreen> {
        let connected = page.key().is_some();
        if connected && !self.connected {
            *attachments += 1;
        }
        self.connected = connected;
        if !connected && page.asking().is_none() {
            self.size = None;
        }
        let (width, height) = self.size.filter(|_| connected)?;
        Some(PhoneScreen {
            attachment: *attachments,
            width,
            height,
        })
    }

    /// `message`, meant for `attachment`, sealed for the phone connected
    /// to `page` as the frames to send; none once another phone, or
    /// another connection of it, is `current`.
    ///
    /// # Errors
    ///
    /// Returns why the channel couldn't seal it.
    fn send(
        &self,
        page: &mut Page,
        current: u64,
        attachment: u64,
        message: &ToPhone,
    ) -> Result<Vec<Vec<u8>>, openclank_noise::Error> {
        if !self.connected || attachment != current {
            return Ok(Vec::new());
        }
        let texts = match message {
            ToPhone::Update(update) => update.to_messages(),
            ToPhone::Taken(number) => vec![Taken(*number).to_bytes()],
        };
        texts.iter().filter_map(|text| page.seal(text)).collect()
    }
}

/// The desk's question about `paired`, which its answer names.
fn asking(paired: &Paired) -> Asking {
    Asking {
        phone: paired.name.clone(),
        code: paired.code.to_string(),
        key: paired.key,
    }
}

impl Pairing {
    /// Takes the page's message `bytes` into `page`, with the desk's offer
    /// and `pre_shared`, as [`Self::pre_shared`] looked it up; the reply to
    /// send, or what the phone sent. A paired phone whose pre-shared key
    /// can't be read isn't let in, and the desk says why until a phone is.
    fn take(
        &self,
        page: &mut Page,
        bytes: &[u8],
        pre_shared: Result<Option<Secret>, SecretError>,
    ) -> Result<FromPage, PageError> {
        let mut desk = lock(&self.desk);
        let taken = page.take(bytes, &self.keys, &mut desk.offer, |_| pre_shared);
        match &taken {
            Err(PageError::Secret(error)) => {
                desk.problem = Some(format!("Remote: a paired phone can't connect: {error}"));
            }
            Ok(FromPage::Reply(Some(_))) if page.key().is_some() => desk.problem = None,
            _ => {}
        }
        taken
    }

    /// The secrets the remote keeps, the phones' pre-shared keys among
    /// them.
    fn secrets(&self) -> Secrets<'_> {
        Secrets::new(self.keychain.as_ref(), &self.dir, self.kept)
    }

    /// The desk's answer, `yes` or no, to `asked`, applied only while
    /// `page` asks exactly that: an answer to a phone since replaced or
    /// gone neither pairs nor dismisses the one asking now. A phone is
    /// connected only once it's kept, with its pre-shared key; one that
    /// can't be is not, and the desk says why.
    fn answer(&self, page: &mut Page, asked: &Asking, yes: bool) {
        let Some(paired) = page.asking().filter(|paired| asking(paired) == *asked) else {
            return;
        };
        let kept = yes
            && match phones::add(
                &self.dir,
                &self.secrets(),
                &paired.name,
                &paired.key,
                &paired.secret,
            ) {
                Ok(()) => {
                    lock(&self.desk).problem = None;
                    true
                }
                Err(error) => {
                    lock(&self.desk).problem =
                        Some(format!("Remote: {} wasn't paired: {error}", paired.name));
                    false
                }
            };
        page.answer(kept);
    }

    /// Drops the phone connected to `page` once it isn't listed any more,
    /// as forgetting it ends with; the word that tells it so, to send.
    fn cut_off_forgotten(&self, page: &mut Page) -> Vec<Message> {
        if page.key().is_none_or(|key| listed(&self.dir, key)) {
            return Vec::new();
        }
        let told = page.seal(&Closing::Forgotten.to_bytes());
        *page = Page::Waiting;
        told.and_then(Result::ok).map(binary).into_iter().collect()
    }

    /// The pre-shared key to take the page's message `bytes` with: when
    /// they're a reconnecting phone's hello, that phone's, none unless it's
    /// paired, listed in the phones file, which is read first, and its key
    /// kept. A keychain can wait for you to unlock it, so the key is looked
    /// up on a thread of its own, and neither the desk nor turning remote
    /// off waits for it. `None` once remote is turned off meanwhile, or the
    /// lookup's thread failed.
    async fn pre_shared(
        &self,
        bytes: &[u8],
        stop: &CancellationToken,
    ) -> Option<Result<Option<Secret>, SecretError>> {
        let Some(phone) = page::reconnecting(bytes) else {
            return Some(Ok(None));
        };
        let (keychain, dir, kept) = (Arc::clone(&self.keychain), self.dir.clone(), self.kept);
        let lookup = tokio::task::spawn_blocking(move || {
            if !listed(&dir, &phone) {
                return Ok(None);
            }
            Secrets::new(keychain.as_ref(), &dir, kept).phone(&phone)
        });
        stop.run_until_cancelled(lookup).await?.ok()
    }
}

/// Whether the phone with `key` is in the phones file in `dir`; a phones
/// file that can't be read lists none.
fn listed(dir: &Path, key: &PublicKey) -> bool {
    phones::read(dir)
        .is_ok_and(|phones| phones.iter().any(|phone| phone.key().as_ref() == Some(key)))
}

/// The socket a WebSocket to `joining`'s address opens: over TLS for a
/// `wss` address, verified as the system verifies certificates.
async fn open(
    joining: &Joining,
) -> Result<WebSocketStream<impl AsyncRead + AsyncWrite + Unpin>, Failure> {
    let url = Url::parse(&joining.address).map_err(|_| Failure::Unreachable)?;
    let host = url.host_str().ok_or(Failure::Unreachable)?.to_owned();
    let port = url.port_or_known_default().ok_or(Failure::Unreachable)?;
    let mut request = joining
        .address
        .as_str()
        .into_client_request()
        .map_err(|_| Failure::Unreachable)?;
    let bearer = http::HeaderValue::from_str(&format!("Bearer {}", joining.secret))
        .map_err(|_| Failure::Refused)?;
    request
        .headers_mut()
        .insert(http::header::AUTHORIZATION, bearer);
    let tcp = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|_| Failure::Unreachable)?;
    let stream = if url.scheme() == "wss" {
        let config = ClientConfig::with_platform_verifier().map_err(|_| Failure::Unreachable)?;
        let name = ServerName::try_from(host).map_err(|_| Failure::Unreachable)?;
        let tls = TlsConnector::from(Arc::new(config))
            .connect(name, tcp)
            .await
            .map_err(|_| Failure::Unreachable)?;
        tokio_util::either::Either::Left(tls)
    } else {
        tokio_util::either::Either::Right(tcp)
    };
    match client_async(request, stream).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(response))
            if response.status() == StatusCode::UNAUTHORIZED =>
        {
            Err(Failure::Refused)
        }
        Err(_) => Err(Failure::Unreachable),
    }
}

#[cfg(test)]
mod tests;
