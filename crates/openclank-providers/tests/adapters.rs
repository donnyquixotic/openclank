//! The HTTP adapters against an offline fixture server: what each sends,
//! and what each kind of response comes to.

// The crate only compiles as a test, and the attribute lets the test
// exemptions for `unwrap`, `expect` and `panic` apply to the helpers too.
#![cfg(test)]

#[path = "adapters/anthropic.rs"]
mod anthropic;
#[path = "adapters/fixture.rs"]
mod fixture;
#[path = "adapters/openai.rs"]
mod openai;
#[path = "adapters/responses.rs"]
mod responses;
