//! Shells that outlive an app restart.
//!
//! A small program, `aiden-pty`, owns the terminals. The app starts it with the first shell, owns
//! it through one open connection, and hands it to the next app when it restarts for an update.
//! See `docs/state-machines/physical-teardown.md`.

pub mod client;
pub mod daemon;
mod private;
pub mod protocol;
pub mod session;
mod shell;

pub use client::{Adoption, Config, HELPER_BINARY, HandedSession, HelperError, PtyHelper, Trust, verify_binary};
pub use session::{DetachedSession, HelperSession, Sink, Start, Typist};
