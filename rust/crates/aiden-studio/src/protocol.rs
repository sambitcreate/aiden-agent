//! Once-only protocol registration for `aiden-asset:` (`main/services/studio-assets/protocol.ts`).

use std::sync::Mutex;

use crate::contract::STUDIO_ASSET_SCHEME;
use crate::request_handler::StudioAssetRequestHandler;

/// Tracks single-installation registration of the `aiden-asset:` scheme handler.
#[derive(Default)]
pub struct StudioAssetProtocolRegistry {
    handler: Mutex<Option<StudioAssetRequestHandler>>,
}

impl StudioAssetProtocolRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Install the `aiden-asset:` handler once (`registerStudioAssetProtocol`).
    /// Returns `true` if this call installed the handler, `false` if already installed.
    pub fn register(
        &self,
        handler: StudioAssetRequestHandler,
        attach: impl FnOnce(&str, StudioAssetRequestHandler),
    ) -> bool {
        let mut guard = self.handler.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_some() {
            return false;
        }
        *guard = Some(handler.clone());
        drop(guard);
        attach(STUDIO_ASSET_SCHEME, handler);
        true
    }

    /// Return the registered handler, if installed.
    pub fn handler(&self) -> Option<StudioAssetRequestHandler> {
        self.handler.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::request_handler::StudioAssetResponse;

    #[test]
    fn protocol_registry_installs_once_under_aiden_asset_scheme() {
        let registry = StudioAssetProtocolRegistry::new();
        let installs = AtomicUsize::new(0);
        let handler: StudioAssetRequestHandler =
            Arc::new(|_| StudioAssetResponse { status: 404, headers: BTreeMap::new(), body: Vec::new() });
        assert!(registry.register(Arc::clone(&handler), |scheme, _| {
            assert_eq!(scheme, STUDIO_ASSET_SCHEME);
            installs.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(!registry.register(handler, |_, _| {
            installs.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(installs.load(Ordering::SeqCst), 1);
        assert!(registry.handler().is_some());
    }
}
