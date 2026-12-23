//! The terminal user interface for OpenClank.
//!
//! The interface renders engine events full-screen or in an inline
//! viewport, collects input and approvals, and decides no policy: every
//! action it offers is a command the engine answers, or a setting `/config`
//! hands the program to save.

mod app;
mod command;
mod filter;
mod input;
mod mark;
mod markdown;
mod menu;
mod picker;
mod prompt;
mod qr;
mod remote;
mod resume;
mod row;
mod screen;
#[expect(
    missing_docs,
    reason = "plain data whose names are the documentation: the settings and their values"
)]
pub mod settings;
mod status;
mod terminal;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod theme;
mod transcript;

pub use app::{App, McpStart, ModelDetails, Next, PathEntries, SandboxCheck, SkillMenu, Start};
pub use command::{COMMANDS, MCP_USAGE};
pub use mark::{use_no_color, use_plain_forms, use_plain_selector};
pub use remote::{Asking, Offered, PhoneScreen, Remote, RemoteState};
pub use resume::{Resumable, Sessions};
pub use row::{inert, is_hidden};
pub use status::Price;
pub use terminal::{Questions, Restore, ask_trust, clipboard_status, restore, run};

#[cfg(test)]
mod testing;
