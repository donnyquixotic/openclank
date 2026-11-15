//! Discovery fixes a session's source scope; native file access is constructed separately under its policy.

use std::path::Path;
use std::sync::Arc;

use oclank_core::tools::{ReadBackend, WriteBackend};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod request;
mod scope;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod text;
pub(crate) use scope::{Binding, ScopeError, Selection, Unavailable};

/// Tool availability never changes the sources a selected scope loads.
pub(crate) struct Opened {
    pub(crate) reads: Option<Arc<dyn ReadBackend>>,
    pub(crate) writes: Option<Arc<dyn WriteBackend>>,
    pub(crate) unavailable: Option<Unavailable>,
}

impl Opened {
    fn unavailable(reason: Unavailable) -> Self {
        Self {
            reads: None,
            writes: None,
            unavailable: Some(reason),
        }
    }
}

/// Opens native backends from fixed roots without a source or binding lock.
pub(crate) fn open(selection: &Selection, data: &Path) -> Opened {
    match selection {
        Selection::Unbound { reason, .. } => {
            Opened::unavailable(Unavailable::Native(reason.to_string()))
        }
        Selection::Plain(root) if Path::new(root.recorded_path()).parent().is_none() => {
            Opened::unavailable(Unavailable::Root)
        }
        Selection::Repository(_) | Selection::Plain(_) => match std::fs::metadata(data) {
            Ok(_) => native(selection, data),
            Err(error) => Opened::unavailable(if error.kind() == std::io::ErrorKind::NotFound {
                Unavailable::DataMissing
            } else {
                Unavailable::Native(error.to_string())
            }),
        },
    }
}

#[cfg(target_os = "linux")]
fn native(selection: &Selection, data: &Path) -> Opened {
    linux::open(selection, data)
}

#[cfg(not(target_os = "linux"))]
fn native(_selection: &Selection, _data: &Path) -> Opened {
    Opened::unavailable(Unavailable::Native(
        "native file access is unsupported on this platform".to_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oclank_core::redact::{Redactor, WITHHELD_MESSAGE};

    #[test]
    fn unavailable_notices_escape_controls_without_hiding_known_credentials() {
        let mut redactor = Redactor::new();
        for reason in [
            Unavailable::Bare("path-\u{1b}[31m\u{9b}next".into()),
            Unavailable::Native("failure\r\n\u{1b}]0;title\u{7}".into()),
        ] {
            let notice = reason.notice(&redactor);
            assert!(!notice.chars().any(char::is_control), "{notice:?}");
        }
        let key = "fixture-credential\u{1b}[31m";
        redactor.add_known_value(key).unwrap();
        let reason = Unavailable::Native(format!("failure: {key}"));
        assert_eq!(reason.notice(&redactor), WITHHELD_MESSAGE);
    }
}
