//! Seams every Aiden crate shares (master plan 2.1 rule 4, 2.3, tests.md 3.2).
//!
//! - [`Clock`]: wall and monotonic time. [`SystemClock`] is the only real-time source in the
//!   workspace (arch-check allowlists this file); tests use [`FakeClock`].
//! - [`set_awake_timeout`]: timeouts that do not count time the computer spent asleep.
//! - [`IdSource`]: UUID v4 ids, with a seeded [`SequentialIds`] for tests.
//! - [`Platform`], [`HostCapabilities`], [`HostIntegrations`]: what this build can do (D10).
//! - [`Utf16Index`]: UTF-16 offsets (what TS stores on disk and on the wire) to byte offsets.
//! - [`run_bounded_command`], [`bounded_output`]: a short command with a deadline and an output limit.
//! - [`EnvSnapshot`]: the immutable environment values Aiden reads, built only by apps.
//! - [`loopback_ports`]: the ports Aiden's own services listen on.
//! - [`host_memory`]: whether this computer is short of memory.
//! - [`QuitFence`]: set once a quit is final, so no service starts new work during teardown.
//! - [`raise_open_file_limit`]: room for the files a long session has open, for every `main`.
//! - [`Opener`]: every external open (URL, reveal) goes through it, so tests record instead.

#![forbid(unsafe_code)]

mod awake_timer;
mod bounded_command;
mod capabilities;
mod clock;
mod env;
pub mod host_memory;
mod ids;
pub mod loopback_ports;
mod open_files;
mod opener;
mod platform;
mod quit_fence;
pub mod spawn_lock;
mod utf16;
pub mod warmth;

pub use awake_timer::{
    AwakeBudget, AwakeTimeSource, AwakeTimeout, AwakeTimeoutOptions, AwakeTimerHandle, AwakeTimerScheduler,
    DEFAULT_AWAKE_TIMER_OVERRUN_THRESHOLD_MS, DEFAULT_AWAKE_TIMER_SLICE_MS, detect_timer_overrun, is_timer_overrun,
    set_awake_timeout,
};
pub use bounded_command::{BoundedCommandError, BoundedOutput, bounded_output, run_bounded_command};
pub use capabilities::{HostCapabilities, HostIntegrations};
pub use clock::{Clock, FakeClock, SystemClock};
pub use env::EnvSnapshot;
pub use ids::{IdSource, RandomIds, SequentialIds};
pub use open_files::raise_open_file_limit;
pub use opener::{OpenRequest, Opener, RecordingOpener};
pub use platform::Platform;
pub use quit_fence::QuitFence;
pub use utf16::{Utf16Index, utf16_len, utf16_prefix};
pub use warmth::{
    COLD_TIMEOUT_MS, IDLE_TIMEOUT_MS, MAX_EVICT_PER_SWEEP, PING_PONG_COOLDOWN_INITIAL_MS, PING_PONG_COOLDOWN_MAX_MS,
    SWEEP_CADENCE_MS, SweepOutcome, SweepPhase, Warmth, WarmthConfig, WarmthTracker,
};
