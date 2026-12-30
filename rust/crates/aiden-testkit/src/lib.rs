//! Headless test support shared by every crate (tests.md 3.3). Dev-only: depend on it from
//! `[dev-dependencies]` only.
//!
//! - [`TempRoot`]: an isolated temp tree with `user_data()`, `config_dir()`, `home()` and
//!   `workspace()` folders.
//! - [`FakeClock`] and [`SequentialIds`] (re-exported from `aiden-core`), [`ids`] for a seeded
//!   sequence.
//! - [`Recorder`]: a call log for hand-written fakes (no mocking framework).
//! - [`net::FakeHttp`]: a loopback HTTP server on `127.0.0.1:0`.
//! - [`git::Repo`]: a real `git` repository with a hardened, isolated environment.
//! - [`repo_file`] / [`repo_path`]: read TS sources and shared fixtures in place.
//! - [`electron_profile`]: the Local Storage a real Electron left in a profile.
//! - [`pdf`]: small PDFs, plain, locked and without words.
//! - [`platform::require`]: skip a test (one printed line) off its platform.
//! - [`assert_published`]: a tool's declaration against the one main publishes.
//! - [`assert_json_eq`], [`assert_json_text_eq`]: structured JSON comparison.

#![forbid(unsafe_code)]

pub mod electron_profile;
pub mod git;
pub mod net;
pub mod pdf;
pub mod platform;
mod published;
mod recorder;
mod repo;
mod temp;

pub use aiden_core::{Clock, FakeClock, SequentialIds, SystemClock};
pub use published::{assert_published, published_difference, published_nowhere, published_tools};
pub use recorder::Recorder;
pub use repo::{repo_file, repo_path, repo_root};
pub use temp::TempRoot;

/// A seeded id sequence (`SequentialIds::new(0, seed)`).
pub fn ids(seed: u64) -> SequentialIds {
    SequentialIds::new(0, seed)
}

/// Assert two JSON values are equal, showing a line diff of their pretty forms on failure.
#[track_caller]
pub fn assert_json_eq(actual: &aiden_json::Value, expected: &aiden_json::Value) {
    if actual != expected {
        pretty_assertions::assert_eq!(aiden_json::to_string_pretty(actual), aiden_json::to_string_pretty(expected));
        panic!("JSON values differ only in number or surrogate details: {actual:?} != {expected:?}");
    }
}

/// Assert `actual` parses to the same JSON as `expected`.
#[track_caller]
pub fn assert_json_text_eq(actual: &str, expected: &str) {
    let parse = |label: &str, text: &str| match aiden_json::parse(text) {
        Ok(v) => v,
        Err(e) => panic!("{label} is not JSON ({e}): {text}"),
    };
    assert_json_eq(&parse("actual", actual), &parse("expected", expected));
}
