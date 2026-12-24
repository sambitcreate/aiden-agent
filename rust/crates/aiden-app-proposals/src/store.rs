//! `proposalStore`: `<userData>/app-proposals.json`, private, bounded and never holding a secret.

use std::path::Path;
use std::sync::Arc;

use aiden_fs::{DataStore, DataStoreOptions};
use aiden_json::Value;

use crate::kinds::ProposalKind;
use crate::service::StoredAppProposal;

/// The store's file name.
pub const APP_PROPOSALS_FILE: &str = "app-proposals.json";
/// Cards kept at most.
pub const MAX_STORED_PROPOSALS: usize = 500;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Where cards live between launches.
pub trait ProposalStore: Send + Sync {
    /// Every stored card, oldest first.
    fn load(&self) -> Result<Vec<StoredAppProposal>, String>;
    /// Replaces the stored cards.
    fn save(&self, items: &[StoredAppProposal]) -> Result<(), String>;
}

/// `isValidStoredList`.
fn is_valid_stored_list(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        items.len() <= MAX_STORED_PROPOSALS
            && items.iter().all(|item| {
                let text = |name: &str| item.get(name).and_then(Value::as_str);
                item.get("version").and_then(Value::as_f64) == Some(1.0)
                    && text("id").is_some()
                    && text("chatId").is_some()
                    && text("digest").is_some()
                    && text("kind").and_then(ProposalKind::parse).is_some()
            })
    })
}

/// The file store. A damaged file, or one this build cannot read, is never written over.
pub struct FileProposalStore(DataStore<Vec<StoredAppProposal>>);

impl FileProposalStore {
    /// The store under `user_data`.
    pub fn open(user_data: &Path) -> Self {
        Self(DataStore::at(
            APP_PROPOSALS_FILE,
            Vec::new(),
            user_data,
            DataStoreOptions {
                max_bytes: Some(MAX_FILE_BYTES),
                file_mode: Some(0o600),
                compact: true,
                preserve_corrupt_file: true,
                reject_corrupt_write: true,
                reject_unsafe_write: true,
                is_safe: Some(Arc::new(is_valid_stored_list)),
                ..DataStoreOptions::default()
            },
        ))
    }
}

impl std::fmt::Debug for FileProposalStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileProposalStore").finish_non_exhaustive()
    }
}

impl ProposalStore for FileProposalStore {
    fn load(&self) -> Result<Vec<StoredAppProposal>, String> {
        self.0.load().map_err(|error| error.to_string())
    }

    fn save(&self, items: &[StoredAppProposal]) -> Result<(), String> {
        self.0.save(items.to_vec(), &|| true).map_err(|error| error.to_string())
    }
}
