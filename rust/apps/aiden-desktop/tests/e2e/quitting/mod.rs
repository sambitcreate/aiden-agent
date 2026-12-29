//! What quitting the app ends, and what it keeps.

#[cfg(target_os = "macos")]
mod browser_engine;
mod closed_window;
#[cfg(unix)]
mod hooks;
mod mid_turn;
#[cfg(unix)]
mod signals;
