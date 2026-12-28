//! What the person approved on a turn's cards, held until the calls run.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The work a turn's cards named, by tool call; `None` once it ran.
pub struct Pins<T>(Mutex<HashMap<String, Option<T>>>);

/// What the cards say about a call that is about to run.
#[derive(Debug, PartialEq, Eq)]
pub enum Pinned<T> {
    /// No card asked about it.
    NotAsked,
    /// The work its card named.
    Work(T),
    /// A card asked, and what it named is gone: an approval is good for one run.
    Spent,
}

impl<T> Default for Pins<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Pins<T> {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Option<T>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `pin` for `call_id`, in place of an earlier one.
    pub fn hold(&self, call_id: &str, pin: T) {
        self.lock().insert(call_id.to_owned(), Some(pin));
    }

    /// Drops what an earlier call with the same id left behind, a declined card's work included:
    /// some providers use the same ids again in every reply.
    pub fn forget(&self, call_id: &str) {
        self.lock().remove(call_id);
    }

    /// `call_id`'s pin, which stays: one browser call can reach its page more than once.
    pub fn get(&self, call_id: &str) -> Option<T>
    where
        T: Clone,
    {
        self.lock().get(call_id).cloned().flatten()
    }

    /// Takes `call_id`'s pin.
    pub fn take(&self, call_id: &str) -> Pinned<T> {
        match self.lock().get_mut(call_id) {
            None => Pinned::NotAsked,
            Some(pin) => pin.take().map_or(Pinned::Spent, Pinned::Work),
        }
    }
}
