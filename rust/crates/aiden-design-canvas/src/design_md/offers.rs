//! The `DESIGN.md` draft offer, made at most once per workspace and app root (R6)
//! (`main/services/design-canvas/design-md/offers.ts`).

use std::path::Path;

use crate::design_md::status::design_md_offer_sentence;
use crate::design_md::support::{OfferLog, OfferLogOptions, is_safe_workspace_relative_path, resolve_path_lexical};

/// An offer made: its sentence, and the HMAC key its turn settles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignMdOffer {
    /// Draft offer sentence for the status note.
    pub sentence: String,
    /// Opaque HMAC key settled at turn end.
    pub key: String,
}

/// Per-workspace + app-root one-time `DESIGN.md` draft offer tracker.
pub struct DesignMdOffers {
    log: OfferLog,
}

impl DesignMdOffers {
    /// Construct a new [`DesignMdOffers`] backed by an [`OfferLog`].
    pub fn new(options: OfferLogOptions) -> Self {
        Self { log: OfferLog::new(options) }
    }

    /// The offer for this workspace and app root, or `None` when unsafe, already logged, or in-flight.
    pub async fn offer_for(&self, workspace_root: &Path, app_root: &str) -> Option<DesignMdOffer> {
        if !is_safe_workspace_relative_path(app_root, None) {
            return None;
        }
        let resolved = resolve_path_lexical(workspace_root);
        let resolved_str = resolved.to_string_lossy();
        let key = self.log.key_for(&[resolved_str.as_ref(), app_root]).await;
        if !self.log.claim(&key).await {
            return None;
        }
        Some(DesignMdOffer { sentence: design_md_offer_sentence(app_root), key })
    }

    /// Settle a claimed offer key: `delivered = true` persists it; `false` releases it for a later turn.
    pub async fn settle(&self, key: &str, delivered: bool) {
        self.log.settle(key, delivered).await;
    }
}
