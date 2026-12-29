//! What quitting the app ends, and what it keeps.

#[cfg(target_os = "macos")]
mod browser_engine;
mod closed_window;
mod mid_turn;
#[cfg(unix)]
mod signals;
