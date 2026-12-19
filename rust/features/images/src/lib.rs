//! Rune UI for Create Images (`renderer/images/**`): the workflow home, the image library and
//! viewer, and the workflow editor.
//!
//! [`state::ImagesUi`] holds what the pages show and decides what happens next; it does no I/O.
//! Requests, navigation and toasts leave through [`host::ImagesEffect`], and the host answers with
//! [`state::ImagesUi::deliver`] and [`state::ImagesUi::run_changed`].

#![forbid(unsafe_code)]

pub mod core;
pub mod host;
pub mod state;
pub mod views;
