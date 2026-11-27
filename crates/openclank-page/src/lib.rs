//! The remote's page on the phone, compiled to WebAssembly: it pairs the
//! phone from the QR code's link or reconnects it with the keys it kept,
//! paints the session's screen from its updates of cells, and sends its key
//! row, taps, scrolls and text box to the session. The grid and the phone's
//! side of the protocol build natively too, so they're tested there.

#[expect(
    missing_docs,
    reason = "a slot's and a run's fields are named for what they hold"
)]
pub mod grid;
#[cfg(target_arch = "wasm32")]
pub mod page;
#[cfg(target_arch = "wasm32")]
mod paint;
pub mod phone;
