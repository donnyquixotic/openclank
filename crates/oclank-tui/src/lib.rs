//! The terminal user interface for OpenClank.
//!
//! The interface renders engine events in an inline viewport, collects input
//! and approvals, and decides no policy: every action it offers is a command
//! the engine answers.

mod app;
mod command;
mod input;
mod markdown;
mod picker;
mod prompt;
mod row;
mod screen;
mod status;
mod terminal;
#[cfg(feature = "test-support")]
pub mod test_support;
mod transcript;

pub use app::App;
pub use command::COMMANDS;
pub use row::inert;
pub use terminal::{restore, run};

#[cfg(test)]
mod testing;
