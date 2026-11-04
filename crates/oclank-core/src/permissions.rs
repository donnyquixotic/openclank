//! Permission-policy building blocks. File access decisions combine fixed
//! secret-name exclusions with configured restrictions and confined access.

mod secret_names;

pub use secret_names::matches_builtin_secret_name;
