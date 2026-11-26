//! The command runner: each command in its own process group on Linux and
//! macOS, its own job on Windows, with its standard output and error on one
//! pipe, read until the command ends or a stop ends it.

#[cfg(unix)]
mod group;
#[cfg(windows)]
mod job;

#[cfg(unix)]
pub(super) use group::{Launch, Reach, run};
#[cfg(windows)]
pub(super) use job::{Launch, powershell_arguments, run};
