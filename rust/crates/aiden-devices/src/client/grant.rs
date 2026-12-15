//! Stream grant reuse. Port of `renderer/lib/device-grant.ts`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use crate::shared::DeviceStreamGrant;

const RENEW_BEFORE_MS: i64 = 5_000;

/// Proxy grants live for a minute. The accessibility overlay polls and the event log may open long
/// after the stream did, so they draw grants from here. Clones share one grant.
#[derive(Debug, Clone, Default)]
pub struct DeviceGrantCache {
    cached: Arc<Mutex<Option<DeviceStreamGrant>>>,
}

impl DeviceGrantCache {
    /// The cached grant while it has a few seconds left, otherwise a newly minted one. Callers that
    /// arrive while one is being minted wait for it. A failed mint is not remembered.
    pub fn get_or_mint<F>(&self, now_ms: i64, mint: F) -> Result<DeviceStreamGrant, String>
    where
        F: FnOnce() -> Result<DeviceStreamGrant, String>,
    {
        let mut cached = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(grant) = cached.as_ref().filter(|grant| grant.expires_at - now_ms > RENEW_BEFORE_MS) {
            return Ok(grant.clone());
        }
        let fresh = mint()?;
        *cached = Some(fresh.clone());
        Ok(fresh)
    }

    /// Forgets the cached grant after the proxy refused it.
    pub fn invalidate(&self) {
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

pub type GrantCallback = Box<dyn FnOnce(Result<DeviceStreamGrant, String>)>;

struct GrantSourceState {
    cached: Option<DeviceStreamGrant>,
    pending: Vec<GrantCallback>,
    minting: bool,
    mint: Rc<dyn Fn(GrantCallback)>,
    now: Rc<dyn Fn() -> i64>,
}

/// `createDeviceGrantSource`: async grant source that coalesces concurrent mint requests. The
/// stream client opens Duo display feeds long after the parent connected, so each call checks
/// expiry against the clock and mints on demand.
#[derive(Clone)]
pub struct DeviceGrantSource {
    inner: Rc<RefCell<GrantSourceState>>,
}

impl DeviceGrantSource {
    pub fn new(mint: impl Fn(GrantCallback) + 'static, now: impl Fn() -> i64 + 'static) -> Self {
        Self {
            inner: Rc::new(RefCell::new(GrantSourceState {
                cached: None,
                pending: Vec::new(),
                minting: false,
                mint: Rc::new(mint),
                now: Rc::new(now),
            })),
        }
    }

    pub fn get(&self, callback: GrantCallback) {
        let mint = {
            let mut state = self.inner.borrow_mut();
            let now = (state.now)();
            if let Some(cached) = state.cached.as_ref().filter(|grant| grant.expires_at - now > RENEW_BEFORE_MS) {
                let grant = cached.clone();
                drop(state);
                callback(Ok(grant));
                return;
            }
            state.pending.push(callback);
            if state.minting {
                return;
            }
            state.minting = true;
            state.mint.clone()
        };
        let weak = Rc::downgrade(&self.inner);
        mint(Box::new(move |result| {
            let Some(inner) = weak.upgrade() else { return };
            let callbacks = {
                let mut state = inner.borrow_mut();
                state.minting = false;
                if let Ok(grant) = &result {
                    state.cached = Some(grant.clone());
                }
                std::mem::take(&mut state.pending)
            };
            for callback in callbacks {
                callback(result.clone());
            }
        }));
    }

    /// Forgets the cached grant after the proxy refused it.
    pub fn invalidate(&self) {
        self.inner.borrow_mut().cached = None;
    }
}
