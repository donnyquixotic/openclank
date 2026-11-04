//! Permission-policy building blocks. File access decisions combine fixed
//! secret-name exclusions with configured restrictions and confined access.

mod secret_exclusions;
mod secret_names;
mod secret_pattern;

pub use secret_exclusions::{SecretExclusionSourceError, SecretExclusions};
pub use secret_names::matches_builtin_secret_name;
pub use secret_pattern::{MAX_SECRET_PATTERN_BYTES, SecretPattern, SecretPatternError};
