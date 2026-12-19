//! Headless Studio assets store, image validation, delivery, startup, and request handling.
//!
//! Port of `main/services/studio-assets/` (`contract.ts`, `delivery-core.ts`,
//! `image-validation-core.ts`, `protocol.ts`, `request-handler.ts`, `startup-core.ts`,
//! `store.ts`, `thumbnailer-main.ts`).

#![forbid(unsafe_code)]

pub mod contract;
pub mod delivery;
pub mod image_validation;
pub mod protocol;
pub mod request_handler;
pub mod startup;
pub mod store;
pub mod thumbnailer;

pub use contract::{
    MAX_DISPLAY_IMAGE_DIMENSION, MAX_DISPLAY_IMAGE_PIXELS, STUDIO_ASSET_HOLDER_KINDS, STUDIO_ASSET_LIMITS,
    STUDIO_ASSET_MEDIA_TYPES, STUDIO_ASSET_SCHEME, StudioAssetError, StudioAssetErrorCode, StudioAssetHolder,
    StudioAssetHolderKind, StudioAssetLimits, StudioAssetMediaType, StudioAssetRecord, StudioAssetRendition,
    StudioAssetThumbnailEdge, holder_key, holder_key_parts, is_studio_asset_id, is_studio_asset_media_type,
    parse_holder_key,
};
pub use delivery::{
    InvalidationUnsubscribe, ResolvedStudioAssetGrant, StudioAssetGrantOwner, StudioAssetGrantResolver,
    StudioAssetGrants, StudioAssetGrantsOptions, studio_asset_grant_token,
};
pub use image_validation::{
    ImageDimensions, StudioImageDimensionLimits, ValidatedStudioImage, display_image_dimensions,
    sniff_studio_image_type, validate_studio_image,
};
pub use protocol::StudioAssetProtocolRegistry;
pub use request_handler::{
    StudioAssetRequest, StudioAssetRequestHandler, StudioAssetResponse, StudioAssetStoreReader, StudioAssetStoredBody,
    create_studio_asset_request_handler,
};
pub use startup::{install_studio_asset_protocol, start_studio_assets};
pub use store::{
    PutStudioAssetInput, RealStudioAssetIo, STUDIO_ASSET_GC_INTERVAL_MS, StdStudioTimers, StoreErrorCallback,
    StoreWarningCallback, StudioAssetGcResult, StudioAssetReadOutput, StudioAssetStore, StudioAssetStoreError,
    StudioAssetStoreIo, StudioAssetStoreOptions, StudioAssetStoreStatus, StudioAssetStoreTimers,
    StudioAssetThumbnailBody, StudioAssetUsage, StudioDirEntry, TimerHandle,
};
pub use thumbnailer::{
    NativeStudioThumbnailer, StudioAssetThumbnailInput, StudioAssetThumbnailOutput, StudioAssetThumbnailer,
};
