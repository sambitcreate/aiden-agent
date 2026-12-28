//! Pi's `auth/oauth/device-code.js`: waiting for a person to enter a code on another page.

use std::time::Duration;

use super::shared::{LOGIN_CANCELLED, Pause};
use crate::auth_flow::AuthFailure;
use crate::pi_remote_catalog::CancelToken;

const MINIMUM_INTERVAL_MS: i64 = 1_000;
const DEFAULT_POLL_INTERVAL_SECONDS: f64 = 5.0;
const SLOW_DOWN_INTERVAL_INCREMENT_MS: i64 = 5_000;

/// One answer of the token server.
pub(crate) enum Poll<T> {
    Complete(T),
    Pending,
    /// Ask less often: every so many seconds when the server says, else five seconds more.
    SlowDown(Option<f64>),
}

pub(crate) struct DevicePolling<'a> {
    pub now_ms: &'a (dyn Fn() -> i64 + Send + Sync),
    pub pause: &'a Pause,
    pub interval_seconds: Option<f64>,
    /// `None` polls until the sign-in itself ends.
    pub expires_in_seconds: Option<f64>,
    pub wait_before_first_poll: bool,
}

fn interval_ms(seconds: f64) -> i64 {
    MINIMUM_INTERVAL_MS.max((seconds * 1_000.0).floor() as i64)
}

/// `pollOAuthDeviceCodeFlow`.
pub(crate) fn poll_device_code<T>(
    polling: &DevicePolling<'_>,
    signal: &CancelToken,
    mut poll: impl FnMut() -> Result<Poll<T>, AuthFailure>,
) -> Result<T, AuthFailure> {
    let now = || (polling.now_ms)();
    let deadline =
        polling.expires_in_seconds.map_or(i64::MAX, |seconds| now().saturating_add((seconds * 1_000.0) as i64));
    let wait = |interval: i64, remaining: i64| {
        (polling.pause)(Duration::from_millis(interval.min(remaining).unsigned_abs()), signal);
    };
    let mut interval = interval_ms(polling.interval_seconds.unwrap_or(DEFAULT_POLL_INTERVAL_SECONDS));
    let mut slowed_down = false;
    if polling.wait_before_first_poll && deadline > now() {
        wait(interval, deadline.saturating_sub(now()));
    }
    while now() < deadline {
        if signal.is_aborted() {
            return Err(AuthFailure::new(LOGIN_CANCELLED));
        }
        match poll()? {
            Poll::Complete(value) => return Ok(value),
            Poll::Pending => {}
            Poll::SlowDown(seconds) => {
                slowed_down = true;
                interval = match seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0) {
                    Some(seconds) => interval_ms(seconds),
                    None => interval + SLOW_DOWN_INTERVAL_INCREMENT_MS,
                };
            }
        }
        let remaining = deadline.saturating_sub(now());
        if remaining <= 0 {
            break;
        }
        wait(interval, remaining);
    }
    Err(AuthFailure::new(if signal.is_aborted() {
        LOGIN_CANCELLED
    } else if slowed_down {
        "Device flow timed out after one or more slow_down responses. This is often caused by clock drift in WSL or VM environments. Please sync or restart the VM clock and try again."
    } else {
        "Device flow timed out"
    }))
}
