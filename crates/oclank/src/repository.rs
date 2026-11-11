//! Discovery fixes a session's source scope; native file access is constructed separately under its policy.

use std::path::Path;
use std::sync::Arc;

use oclank_core::permissions::SecretExclusions;
use oclank_core::tools::{ReadBackend, WriteBackend};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod request;
mod scope;
#[cfg(target_os = "linux")]
mod text;
pub(crate) use scope::{ScopeError, Selection, Unavailable};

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

/// Opens native backends with the initial policy's exclusions and no source/binding lock.
pub(crate) fn open(selection: &Selection, data: &Path, exclusions: &SecretExclusions) -> Opened {
    match selection {
        Selection::Unbound { reason, .. } => {
            Opened::unavailable(Unavailable::Native(reason.to_string()))
        }
        Selection::Plain(root) if Path::new(root.recorded_path()).parent().is_none() => {
            Opened::unavailable(Unavailable::Root)
        }
        Selection::Repository(_) | Selection::Plain(_) => match std::fs::metadata(data) {
            Ok(_) => native(selection, data, exclusions),
            Err(error) => Opened::unavailable(if error.kind() == std::io::ErrorKind::NotFound {
                Unavailable::DataMissing
            } else {
                Unavailable::Native(error.to_string())
            }),
        },
    }
}

#[cfg(target_os = "linux")]
fn native(selection: &Selection, data: &Path, exclusions: &SecretExclusions) -> Opened {
    linux::open(selection, data, exclusions)
}

#[cfg(not(target_os = "linux"))]
fn native(_selection: &Selection, _data: &Path, _exclusions: &SecretExclusions) -> Opened {
    Opened::unavailable(Unavailable::Native(
        "native file access is unsupported on this platform".to_owned(),
    ))
}
