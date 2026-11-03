//! How a command that failed says so: one line on standard error, screened
//! whole by the redactor that holds every value read before the failure, or
//! the bare withheld marker when the failure is that a value could not be
//! withheld, since then nothing about it may be quoted.

use std::fmt::Display;
use std::io::{self, Write};

use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};

/// The line `error` is reported as: `oclank: <error>` screened by
/// `redactor`, or [`WITHHELD_MESSAGE`] alone when `unscreenable`.
pub(crate) fn failure_line(error: &dyn Display, unscreenable: bool, redactor: &Redactor) -> String {
    if unscreenable {
        format!("{WITHHELD_MESSAGE}\n")
    } else {
        redactor.screen_line(&format!("oclank: {error}"))
    }
}

/// Writes [`failure_line`] to standard error. It is best effort: stderr may
/// be closed, and the exit code says it anyway.
pub(crate) fn failure(error: &dyn Display, unscreenable: bool, redactor: &Redactor) {
    let line = failure_line(error, unscreenable, redactor);
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_one_screened_line_or_the_marker_alone() {
        let mut redactor = Redactor::new();
        assert_eq!(redactor.add_known_value("abcdefgh-1234"), Ok(()));
        assert_eq!(
            failure_line(&"saw abcdefgh-1234", false, &redactor),
            "oclank: saw [REDACTED:credential]\n"
        );
        assert_eq!(failure_line(&"saw abcdefgh-1234", true, &redactor), "[!]\n");
    }
}
