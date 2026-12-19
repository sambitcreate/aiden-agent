//! The provider half of `renderer/lib/queries.ts`: what the window knows about ChatGPT's sign-in
//! and the provider list, and how a sign-out corrects both.
//!
//! A read takes a ticket before it is sent. Cancelling a cache's reads voids every ticket out, so
//! an answer from before a sign-in or sign-out can never overwrite what came after it.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_json::Value;
use aiden_provider_prefs::types::Provider;

use crate::auth_flow::RemoveListener;

const OPENAI_CODEX_PROVIDER_ID: &str = "openai-codex";
const INVALID_STATUS: &str = "Provider sign-out returned an invalid status.";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A read under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadTicket(u64);

struct Cached<T> {
    data: Option<T>,
    epoch: u64,
    reader: Option<Arc<dyn Fn(ReadTicket) + Send + Sync>>,
}

/// One cached answer.
pub struct CachedRead<T>(Mutex<Cached<T>>);

impl<T> Default for CachedRead<T> {
    fn default() -> Self {
        Self(Mutex::new(Cached { data: None, epoch: 0, reader: None }))
    }
}

impl<T> std::fmt::Debug for CachedRead<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedRead").field("epoch", &lock(&self.0).epoch).finish_non_exhaustive()
    }
}

impl<T: Clone> CachedRead<T> {
    /// What is known now.
    pub fn get(&self) -> Option<T> {
        lock(&self.0).data.clone()
    }
    /// Records an authoritative answer.
    pub fn set(&self, data: T) {
        lock(&self.0).data = Some(data);
    }
    /// Starts a read.
    pub fn begin(&self) -> ReadTicket {
        ReadTicket(lock(&self.0).epoch)
    }
    /// Records a read's answer, unless the read was cancelled meanwhile. Whether it was recorded.
    pub fn finish(&self, ticket: ReadTicket, data: T) -> bool {
        let mut cached = lock(&self.0);
        let current = cached.epoch == ticket.0;
        if current {
            cached.data = Some(data);
        }
        current
    }
    /// Voids every read under way.
    pub fn cancel(&self) {
        lock(&self.0).epoch += 1;
    }
    /// Says how to read again while something shows this, and reads once. `read` answers with
    /// [`Self::finish`].
    pub fn observe(&self, read: Arc<dyn Fn(ReadTicket) + Send + Sync>) {
        lock(&self.0).reader = Some(read);
        self.invalidate();
    }
    /// Reads again, when something shows this.
    pub fn invalidate(&self) {
        let (reader, ticket) = {
            let cached = lock(&self.0);
            (cached.reader.clone(), ReadTicket(cached.epoch))
        };
        if let Some(read) = reader {
            read(ticket);
        }
    }
    fn update(&self, change: impl FnOnce(&mut T)) {
        if let Some(data) = &mut lock(&self.0).data {
            change(data);
        }
    }
}

/// `CodexProviderSnapshot`'s cache and the provider list's.
#[derive(Debug, Default)]
pub struct ProviderCache {
    /// `queryKeys.codexProviderStatus`.
    pub codex_status: CachedRead<Value>,
    /// `queryKeys.providers`.
    pub providers: CachedRead<Vec<Provider>>,
}

impl ProviderCache {
    fn cancel_codex_reads(&self) {
        self.codex_status.cancel();
        self.providers.cancel();
    }

    /// `refreshCodexProviderState`: drops reads from before the change, then reads again.
    pub fn refresh_codex(&self) {
        self.cancel_codex_reads();
        self.codex_status.invalidate();
        self.providers.invalidate();
    }

    /// `logoutCodexProvider`. `logout` answers with ChatGPT's status afterwards.
    ///
    /// # Errors
    /// When the sign-out failed; the caches are then left as they were.
    pub fn logout_codex(&self, logout: impl FnOnce(&str) -> Result<Value, String>) -> Result<Value, String> {
        self.cancel_codex_reads();
        let next = logout(OPENAI_CODEX_PROVIDER_ID)?;
        self.cancel_codex_reads();
        self.codex_status.set(next.clone());
        self.signed_out(OPENAI_CODEX_PROVIDER_ID, Some(false));
        self.providers.invalidate();
        Ok(next)
    }

    /// `logoutBuiltinProvider`: whether the provider can still be used afterwards (a key in the
    /// environment, say), or `None` when that could not be read.
    ///
    /// # Errors
    /// When the sign-out failed or answered with something else than the provider's status.
    pub fn logout_builtin(
        &self,
        provider_id: &str,
        logout: impl FnOnce(&str) -> Result<Value, String>,
    ) -> Result<Option<bool>, String> {
        if provider_id == OPENAI_CODEX_PROVIDER_ID {
            let next = self.logout_codex(logout)?;
            return Ok(next.get("configured").and_then(Value::as_bool));
        }
        self.providers.cancel();
        let remaining = signed_out_status(&logout(provider_id)?, provider_id).ok_or(INVALID_STATUS)?;
        self.providers.cancel();
        self.signed_out(provider_id, remaining);
        self.providers.invalidate();
        Ok(remaining)
    }

    /// `has_key` of `None` is unknown, which keeps what the list says.
    fn signed_out(&self, provider_id: &str, has_key: Option<bool>) {
        self.providers.update(|list| {
            for provider in list.iter_mut().filter(|provider| provider.id == provider_id) {
                provider.has_key = has_key.unwrap_or(provider.has_key);
                provider.can_logout = Some(false);
            }
        });
    }
}

/// `{ id, hasKey, canLogout: false }`'s `hasKey`; the outer `None` is any other shape.
fn signed_out_status(status: &Value, provider_id: &str) -> Option<Option<bool>> {
    let matches = status.get("id").and_then(Value::as_str) == Some(provider_id)
        && status.get("canLogout").and_then(Value::as_bool) == Some(false);
    match status.get("hasKey") {
        Some(Value::Null) if matches => Some(None),
        Some(Value::Bool(has_key)) if matches => Some(Some(*has_key)),
        _ => None,
    }
}

/// `CodexProviderStatusChanged`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderStatusChanged {
    /// The provider.
    pub provider_id: String,
    /// It has to be signed in to again.
    pub needs_attention: bool,
}

/// `subscribeCodexProviderState`: any request may discover that ChatGPT's sign-in broke; both
/// caches then follow. `refresh` is [`ProviderCache::refresh_codex`] in the app.
pub fn subscribe_codex_provider_state(
    subscribe: impl FnOnce(Box<dyn Fn(&ProviderStatusChanged) + Send + Sync>) -> RemoveListener,
    refresh: impl Fn() + Send + Sync + 'static,
) -> RemoveListener {
    subscribe(Box::new(move |event| {
        if event.provider_id == OPENAI_CODEX_PROVIDER_ID {
            refresh();
        }
    }))
}
