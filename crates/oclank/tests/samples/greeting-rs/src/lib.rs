//! The sample's dependency.

/// Says hello to `name`.
#[must_use]
pub fn hello(name: &str) -> String {
    format!("hello, {name}")
}
