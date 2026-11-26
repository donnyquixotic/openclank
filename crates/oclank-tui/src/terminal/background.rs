//! Asks the terminal for its background with OSC 11, in raw mode, waiting
//! at most [`WAIT`] for the answer, as Codex does. The answer is read
//! straight from standard input's descriptor, so no buffer holds keys
//! typed meanwhile from the interface's own reader.

use std::time::Duration;

use crate::theme::Rgb;

/// How long the terminal has to answer.
const WAIT: Duration = Duration::from_millis(250);

/// The terminal's background, or `None` when it doesn't answer in time.
#[cfg(unix)]
pub(super) fn background() -> Option<Rgb> {
    use std::io::{self, Write as _};
    use std::time::Instant;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let mut out = io::stdout().lock();
    out.write_all(b"\x1b]11;?\x1b\\").ok()?;
    out.flush().ok()?;
    let input = io::stdin();
    let deadline = Instant::now() + WAIT;
    let mut reply = Vec::new();
    while !(reply.contains(&0x07) || reply.windows(2).any(|pair| pair == b"\x1b\\")) {
        let left = deadline.checked_duration_since(Instant::now())?;
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: i64::try_from(left.as_nanos()).ok()?,
        };
        let mut ready = [PollFd::new(&input, PollFlags::IN)];
        if poll(&mut ready, Some(&timeout)).ok()? == 0 {
            return None;
        }
        let mut chunk = [0; 64];
        let read = rustix::io::read(&input, &mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        reply.extend_from_slice(&chunk[..read]);
    }
    crate::theme::background_in(&String::from_utf8_lossy(&reply))
}

/// The console isn't asked; `auto` draws in its own colours.
#[cfg(windows)]
pub(super) fn background() -> Option<Rgb> {
    let _ = WAIT;
    None
}
