//! The terminal user interface for OpenClank.
//!
//! The interface renders engine events in an inline viewport, collects input
//! and approvals, and decides no policy: every action it offers is a command
//! the engine answers.

mod markdown;
mod row;
mod transcript;

pub use row::Row;
pub use transcript::Transcript;

#[cfg(test)]
mod testing;
