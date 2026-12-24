//! What the person approved, held until the call runs.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

/// More approvals than one app has open at a time.
const MAX_PINS: usize = 256;

/// Approved work by tool call.
pub struct Pins<T>(Mutex<VecDeque<(String, T)>>);

impl<T> Default for Pins<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Pins<T> {
    /// Keeps `pin` for `call_id`, in place of an earlier one.
    pub fn hold(&self, call_id: &str, pin: T) {
        let mut pins = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pins.retain(|(id, _)| id != call_id);
        if pins.len() == MAX_PINS {
            pins.pop_front();
        }
        pins.push_back((call_id.to_owned(), pin));
    }

    /// Takes `call_id`'s pin: an approval is good for one run.
    pub fn take(&self, call_id: &str) -> Option<T> {
        let mut pins = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let at = pins.iter().position(|(id, _)| id == call_id)?;
        pins.remove(at).map(|(_, pin)| pin)
    }
}
