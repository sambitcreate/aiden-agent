//! The slice of the studio asset store Create Images uses, so tests can inject failures around the
//! real store.

use std::sync::Arc;

use aiden_studio::{
    PutStudioAssetInput, StudioAssetGcResult, StudioAssetHolder, StudioAssetHolderKind, StudioAssetReadOutput,
    StudioAssetRecord, StudioAssetStore, StudioAssetStoreError, StudioAssetStoreStatus, StudioAssetUsage,
};

/// What every [`ImageAssets`] operation fails with.
pub type AssetResult<T> = Result<T, StudioAssetStoreError>;

/// Receives non-fatal failures: a message, and what went wrong. Never prompt text.
pub type ReportIssue = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// `CreateImagesAssets`.
pub trait ImageAssets: Send + Sync {
    /// Whether the store is open.
    fn status(&self) -> StudioAssetStoreStatus;
    /// One asset's metadata.
    fn get(&self, asset_id: &str) -> AssetResult<Option<StudioAssetRecord>>;
    /// Stored assets and bytes.
    fn usage(&self) -> AssetResult<StudioAssetUsage>;
    /// One asset's bytes.
    fn read(&self, asset_id: &str) -> AssetResult<StudioAssetReadOutput>;
    /// Validates and stores bytes.
    fn put(&self, bytes: &[u8], declared_mime_type: Option<&str>) -> AssetResult<StudioAssetRecord>;
    /// Adds holds; a missing asset refuses them all.
    fn retain(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()>;
    /// Drops holds.
    fn release(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()>;
    /// Drops every hold of one holder.
    fn release_all_for_holder(&self, holder: &StudioAssetHolder) -> AssetResult<()>;
    /// Makes a holder hold exactly these assets.
    fn replace_holder(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()>;
    /// Who holds one asset.
    fn holders(&self, asset_id: &str) -> AssetResult<Vec<StudioAssetHolder>>;
    /// Every holder id of one kind, or `None` when the store cannot list them: then only holders of
    /// assets Create Images still references can be found.
    fn holder_ids(&self, _kind: StudioAssetHolderKind) -> AssetResult<Option<Vec<String>>> {
        Ok(None)
    }
    /// Deletes unheld assets past their grace.
    fn collect_garbage(&self) -> AssetResult<StudioAssetGcResult>;
}

impl ImageAssets for StudioAssetStore {
    fn status(&self) -> StudioAssetStoreStatus {
        Self::status(self)
    }

    fn get(&self, asset_id: &str) -> AssetResult<Option<StudioAssetRecord>> {
        Self::get(self, asset_id)
    }

    fn usage(&self) -> AssetResult<StudioAssetUsage> {
        Self::usage(self)
    }

    fn read(&self, asset_id: &str) -> AssetResult<StudioAssetReadOutput> {
        Self::read(self, asset_id)
    }

    fn put(&self, bytes: &[u8], declared_mime_type: Option<&str>) -> AssetResult<StudioAssetRecord> {
        Self::put(self, PutStudioAssetInput { bytes, declared_mime_type })
    }

    fn retain(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()> {
        Self::retain(self, holder, asset_ids)
    }

    fn release(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()> {
        Self::release(self, holder, asset_ids)
    }

    fn release_all_for_holder(&self, holder: &StudioAssetHolder) -> AssetResult<()> {
        Self::release_all_for_holder(self, holder).map(|_| ())
    }

    fn replace_holder(&self, holder: &StudioAssetHolder, asset_ids: &[String]) -> AssetResult<()> {
        Self::replace_holder(self, holder, asset_ids)
    }

    fn holders(&self, asset_id: &str) -> AssetResult<Vec<StudioAssetHolder>> {
        Self::holders(self, asset_id)
    }

    fn holder_ids(&self, kind: StudioAssetHolderKind) -> AssetResult<Option<Vec<String>>> {
        Self::holder_ids(self, kind).map(Some)
    }

    fn collect_garbage(&self) -> AssetResult<StudioAssetGcResult> {
        Self::collect_garbage(self)
    }
}

/// The holder of a run's generated images.
pub(crate) fn run_holder(run_id: &str) -> StudioAssetHolder {
    StudioAssetHolder::new(StudioAssetHolderKind::ImagesRun, run_id)
}

/// The holder of a workflow's Image Input assets.
pub(crate) fn workflow_holder(workflow_id: &str) -> StudioAssetHolder {
    StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, workflow_id)
}

/// Disk work off the async threads. `None` only when the work panicked or the runtime is gone.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}
