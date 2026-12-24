//! Keep the computer awake while Aiden works (`docs/plans/proactive-aiden-plan.md`, C1).
//!
//! The Rust port of `main/services/keep-awake/` and `renderer/shared/keep-awake.ts`. The
//! controller is pure: inputs, the power-save blocker, the idle clock and timers are all injected,
//! so tests drive it with a fake clock. Each input reports what is holding the computer awake
//! right now (and, optionally, when its answer will change by itself). The controller holds one
//! blocker while any input has a reason, keeps it for a short grace after the last one ends so
//! back-to-back runs share one hold, and lets go when nobody has used the computer for 4 hours,
//! until they come back; a check-back or wake-up that is due soon keeps it anyway, since keeping
//! an unattended computer awake for it is the point.
//!
//! The desktop's real blocker is `PowerBlocker` (macOS `caffeinate -i -w <pid>`, Linux
//! `systemd-inhibit`), and every host reads idle time and the power source through `host`.

#![forbid(unsafe_code)]

pub mod blocker;
pub mod controller;
pub mod host;
pub mod inputs;
pub mod runtime;
pub mod status;

pub use blocker::{FileBlocker, PowerBlocker};
pub use controller::{
    IdleSeconds, KEEP_AWAKE_GRACE_MS, KEEP_AWAKE_IDLE_CAP_SECONDS, KEEP_AWAKE_IDLE_POLL_MS, KeepAwakeBlocker,
    KeepAwakeClock, KeepAwakeController, KeepAwakeInput, KeepAwakeInputHandle, KeepAwakeOptions, KeepAwakeReading,
    KeepAwakeReason, KeepAwakeReasonKind, OnError, OnStatus,
};
pub use host::{OnBattery, system_idle_seconds, system_on_battery};
pub use inputs::{
    KEEP_AWAKE_DUE_SOON_WINDOW_MS, KEEP_AWAKE_POWER_RECHECK_MS, KEEP_AWAKE_USAGE_LIMIT_WINDOW_MS, KeepAwakeCheck,
    KeepAwakeDue, KeepAwakeJob, KeepAwakeRun, KeepAwakeUsageLimitWait, background_job_keep_awake_input,
    done_when_keep_awake_input, due_soon_keep_awake_input, goal_look_keep_awake_input, host_run_keep_awake_input,
    usage_limit_keep_awake_input,
};
pub use runtime::TimerClock;
pub use status::{
    KEEP_AWAKE_REASON_KINDS, KeepAwakeStatus, keep_awake_status_line, keep_awake_unsupported, parse_keep_awake_status,
};
