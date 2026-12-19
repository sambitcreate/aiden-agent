//! Studio assets startup coordination (`main/services/studio-assets/startup-core.ts`).

use std::sync::Arc;

use crate::delivery::StudioAssetGrantResolver;
use crate::request_handler::{StudioAssetRequestHandler, StudioAssetStoreReader, create_studio_asset_request_handler};
use crate::store::{StudioAssetStore, StudioAssetStoreError};

/// Install the `aiden-asset:` handler ahead of the store opening (`installStudioAssetProtocol`).
/// When `enabled` is `false`, nothing is registered and `false` is returned.
pub fn install_studio_asset_protocol(
    enabled: bool,
    store: Arc<dyn StudioAssetStoreReader>,
    grants: Arc<dyn StudioAssetGrantResolver>,
    register_protocol: impl FnOnce(StudioAssetRequestHandler),
) -> bool {
    if !enabled {
        return false;
    }
    register_protocol(create_studio_asset_request_handler(store, grants));
    true
}

/// Open the studio asset store inside the startup reconcile chain (`startStudioAssets`).
/// When `enabled` is `false`, the store is untouched and `false` is returned.
/// On failure, `on_error` is invoked and `false` is returned while the store status stays `Failed`.
pub fn start_studio_assets(
    enabled: bool,
    store: &StudioAssetStore,
    on_error: impl FnOnce(&StudioAssetStoreError),
) -> bool {
    if !enabled {
        return false;
    }
    match store.initialize() {
        Ok(()) => true,
        Err(error) => {
            on_error(&error);
            false
        }
    }
}
