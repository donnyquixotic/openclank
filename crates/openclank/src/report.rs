//! How a command that failed says so: one line on standard error, redacted
//! by the redactor that holds every key read before the failure.

use std::fmt::Display;
use std::io::{self, Write};

use openclank_core::redact::Redactor;

/// The line `error` is reported as: `openclank: <error>`, redacted by
/// `redactor`.
pub(crate) fn failure_line(error: &dyn Display, redactor: &Redactor) -> String {
    format!("{}\n", redactor.redact(&format!("openclank: {error}")))
}

/// Writes [`failure_line`] to standard error. It is best effort: stderr may
/// be closed, and the exit code says it anyway.
pub(crate) fn failure(error: &dyn Display, redactor: &Redactor) {
    let line = failure_line(error, redactor);
    let _ = io::stderr().lock().write_all(line.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_is_one_redacted_line() {
        let mut redactor = Redactor::new();
        assert_eq!(redactor.add_key("abcdefgh-1234"), Ok(()));
        assert_eq!(
            failure_line(&"saw abcdefgh-1234", &redactor),
            "openclank: saw [REDACTED:credential]\n"
        );
    }
}
