//! The dedicated Linux supervisor owns only its command tree; containment proves that tree empty.

mod contain;
mod entry;
mod error;
mod escalation;
mod io;
mod launch;
mod owner;

mod runner;

/// Routes the private four-descriptor entry before application initialization.
pub(crate) fn dispatch() -> Option<std::process::ExitCode> {
    entry::dispatch()
}
