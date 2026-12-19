//! Frame token sets and `DESIGN.md` note formatting (`renderer/design/app-tokens.ts`).
//!
//! Re-exports the canonical [`crate::frame_helpers::app_tokens`] controller, cache, and state
//! types so `invalidate_design_system_reads(app_root)` automatically refreshes Inspect's token
//! notes and sources line.

pub use crate::frame_helpers::app_tokens::{
    AppTokensTiming, DesignMdRefreshId, DesignSystemReply, FrameTokenCache, FrameTokenConfig, FrameTokenController,
    FrameTokenDesignSystemRequest, FrameTokenReady, FrameTokenState, TokenScheme, design_md_note, design_md_tokens_of,
};

/// Compatibility alias for [`FrameTokenReady`].
pub type ReadyFrameTokens = FrameTokenReady;

/// Timing constants from `APP_TOKENS_TIMING`.
pub const TOKENS_READ_TIMEOUT_MS: f64 = AppTokensTiming::TOKENS_MS as f64;
/// Timeout for a frequency-scale page scan.
pub const TOKENS_SCAN_TIMEOUT_MS: f64 = AppTokensTiming::SCAN_MS as f64;
/// Delay after HMR before re-reading tokens.
pub const TOKENS_HMR_DELAY_MS: f64 = AppTokensTiming::HMR_DELAY_MS as f64;
