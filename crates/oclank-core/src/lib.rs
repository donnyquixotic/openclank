//! The OpenClank engine.
//!
//! The engine owns the session: it turns commands into events, records every
//! intended effect before the effect happens, assembles model context, runs
//! tools under the permission policy, and talks to models through the
//! provider contract. Nothing in this crate draws a terminal or speaks a
//! provider's wire protocol.

pub mod agents;
pub mod behavior;
#[expect(missing_docs, reason = "plain data: names carry the meaning")]
pub mod frontend;
pub mod hash;
pub mod hooks;
pub mod permissions;
pub mod provider;
pub mod record;
pub mod redact;
#[cfg(test)]
mod scratch;
pub mod session;
pub mod skills;
pub mod staged;
pub mod tools;
pub mod workspace;

/// The engine version, which is the workspace version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::VERSION;

    #[test]
    fn version_has_three_numeric_components() {
        let components: Vec<&str> = VERSION.split('.').collect();
        assert_eq!(components.len(), 3, "{VERSION} is not major.minor.patch");
        for component in components {
            assert!(
                component.parse::<u32>().is_ok(),
                "{component} is not a number"
            );
        }
    }
}
