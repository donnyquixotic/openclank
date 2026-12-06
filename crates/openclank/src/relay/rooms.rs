//! The relay's rooms: each holds one session and at most one page, and
//! hands each the way to the other. A session takes a room with the token;
//! a page joins one only while its session is there. A newcomer on either
//! side replaces the one before, whose connection then ends, and a room ends
//! with its session. A page that leaves, rather than being replaced, is
//! said to its session by an empty message.
//! Failed joins are bounded per minute, and rooms in all.

use std::collections::HashMap;
use std::net::IpAddr;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::token::Token;

/// The most rooms at once.
const MOST_ROOMS: usize = 64;

/// The most joins a minute that may fail, by a wrong token or a room no
/// session holds, before every join is refused until the minute ends.
const MOST_FAILURES: u32 = 20;

/// The window [`MOST_FAILURES`] counts in.
const FAILURE_WINDOW: Duration = Duration::from_mins(1);

/// A room's name: 128 bits, written as 32 hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Room([u8; 16]);

impl FromStr for Room {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        if text.len() != 32 {
            return Err(());
        }
        let mut name = [0; 16];
        for (byte, pair) in name.iter_mut().zip(text.as_bytes().chunks(2)) {
            let pair = std::str::from_utf8(pair).map_err(drop)?;
            *byte = u8::from_str_radix(pair, 16).map_err(drop)?;
        }
        Ok(Self(name))
    }
}

/// Which end of a room a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Session,
    Page,
}

/// Why a join was refused.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// Too many joins failed this minute.
    TooManyFailures,
    WrongToken,
    NoSuchRoom,
    Full,
}

/// One end of a room, by the connection it is.
struct Link {
    /// Which connection holds it, so a replaced one leaves nothing behind.
    id: u64,
    to: mpsc::Sender<Bytes>,
    /// Ends the connection: replaced, or its room gone.
    ended: CancellationToken,
    /// Fires before `ended` when another connection takes its place.
    replaced: CancellationToken,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.ended.cancel();
    }
}

#[derive(Default)]
struct Peers {
    session: Option<Link>,
    page: Option<Link>,
}

impl Peers {
    const fn end(&mut self, side: Side) -> &mut Option<Link> {
        match side {
            Side::Session => &mut self.session,
            Side::Page => &mut self.page,
        }
    }
}

#[derive(Default)]
struct State {
    rooms: HashMap<Room, Peers>,
    /// Each address's failed joins, and when the window they count in
    /// began; an address leaves once its window has passed.
    failures: HashMap<IpAddr, (Instant, u32)>,
    next_id: u64,
}

/// The relay's rooms.
pub(super) struct Rooms {
    token: Token,
    state: Mutex<State>,
}

/// A connection's place in its room, which it leaves when dropped.
pub(super) struct Joined {
    rooms: Arc<Rooms>,
    room: Room,
    side: Side,
    id: u64,
    /// Fires when the connection is to end.
    pub(super) ended: CancellationToken,
    /// Fires when it ends because another connection took its place.
    pub(super) replaced: CancellationToken,
}

impl Rooms {
    pub(super) fn new(token: Token) -> Self {
        Self {
            token,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // The state holds no invariant a panic halfway could break.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `side` may join `room`, a session presenting `token`;
    /// counts a failure.
    pub(super) fn admit(
        &self,
        room: Room,
        side: Side,
        token: Option<&str>,
        from: IpAddr,
    ) -> Result<(), Refused> {
        let mut state = self.state();
        let now = Instant::now();
        state
            .failures
            .retain(|_, (since, _)| now - *since < FAILURE_WINDOW);
        let owner = side == Side::Session && token.is_some_and(|token| self.token.matches(token));
        // The bound guards against a flood from one address; the owner's
        // session, with the token, is never kept out by another's.
        if !owner
            && state
                .failures
                .get(&from)
                .is_some_and(|(_, failures)| *failures >= MOST_FAILURES)
        {
            return Err(Refused::TooManyFailures);
        }
        let refused = match side {
            Side::Session if !owner => Refused::WrongToken,
            Side::Session
                if !state.rooms.contains_key(&room) && state.rooms.len() >= MOST_ROOMS =>
            {
                return Err(Refused::Full);
            }
            Side::Page
                if state
                    .rooms
                    .get(&room)
                    .is_none_or(|peers| peers.session.is_none()) =>
            {
                Refused::NoSuchRoom
            }
            Side::Session | Side::Page => return Ok(()),
        };
        state.failures.entry(from).or_insert((now, 0)).1 += 1;
        Err(refused)
    }

    /// Puts the connection that receives on `to` at `side` of `room`,
    /// replacing any before it; `None` for a page whose room has gone, or a
    /// new room past the bound, which [`Rooms::admit`] can't hold for it.
    pub(super) fn join(
        self: &Arc<Self>,
        room: Room,
        side: Side,
        to: mpsc::Sender<Bytes>,
    ) -> Option<Joined> {
        let mut state = self.state();
        let id = state.next_id;
        state.next_id += 1;
        let full = state.rooms.len() >= MOST_ROOMS;
        let peers = match side {
            Side::Session if full && !state.rooms.contains_key(&room) => return None,
            Side::Session => state.rooms.entry(room).or_default(),
            Side::Page => state.rooms.get_mut(&room)?,
        };
        let (ended, replaced) = (CancellationToken::new(), CancellationToken::new());
        let link = Link {
            id,
            to,
            ended: ended.clone(),
            replaced: replaced.clone(),
        };
        // The one before ends as its link drops.
        if let Some(before) = peers.end(side).replace(link) {
            before.replaced.cancel();
        }
        Some(Joined {
            rooms: Arc::clone(self),
            room,
            side,
            id,
            ended,
            replaced,
        })
    }

    /// The way to the other end of `room` from `side`, while there is one;
    /// it closes when that end goes.
    pub(super) fn other(&self, room: Room, side: Side) -> Option<mpsc::Sender<Bytes>> {
        let other = match side {
            Side::Session => Side::Page,
            Side::Page => Side::Session,
        };
        let mut state = self.state();
        let link = state.rooms.get_mut(&room)?.end(other).as_ref()?;
        Some(link.to.clone())
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        let mut state = self.rooms.state();
        let Some(peers) = state.rooms.get_mut(&self.room) else {
            return;
        };
        let end = peers.end(self.side);
        if end.as_ref().is_none_or(|link| link.id != self.id) {
            return;
        }
        *end = None;
        match self.side {
            // The page goes with its session.
            Side::Session => {
                state.rooms.remove(&self.room);
            }
            // The session is told the phone's connection closed by an empty
            // message, which no Noise frame is. One with no room for it is
            // ended instead, and joins again with no page.
            Side::Page => {
                if let Some(session) = &peers.session
                    && session.to.try_send(Bytes::new()).is_err()
                {
                    session.ended.cancel();
                }
            }
        }
    }
}
