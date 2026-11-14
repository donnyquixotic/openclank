//! The engine retains its own supervisor child through bounded release.

mod capture;
mod io;
mod launch;
mod release;
mod reports;

/// Startup refusal before a supervisor child is returned.
#[derive(Debug, thiserror::Error)]
pub(super) enum Failure {
    #[error("command stopped before supervisor creation: {0:?}")]
    Stopped(oclank_core::tools::Stopped),
    #[error("supervisor creation failed: {0:?}")]
    Spawn(std::io::ErrorKind),
    #[error("supervisor descriptor mapping failed")]
    Mapping,
    #[error(transparent)]
    Spec(super::transport::TransportError),
}
