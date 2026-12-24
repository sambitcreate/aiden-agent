//! The two stores a turn stages visuals in, as chat operations see them (`StagedArtifactStore`).

use super::{AppResult, StagedArtifactStore};
use crate::display_image_store::{DisplayImageArtifactStore, DisplayImageAvailability};
use crate::generative_ui_store::{GenerativeUiArtifactStore, StoreAvailability};

impl StagedArtifactStore for GenerativeUiArtifactStore {
    fn availability(&self) -> Result<(), String> {
        match GenerativeUiArtifactStore::availability(self) {
            Ok(StoreAvailability::Available) => Ok(()),
            Ok(StoreAvailability::Unavailable { reason }) => Err(reason),
            Err(error) => Err(error.to_string()),
        }
    }

    fn has_pending(&self, chat_id: &str) -> AppResult<bool> {
        GenerativeUiArtifactStore::has_pending(self, chat_id).map_err(|error| error.to_string())
    }

    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        GenerativeUiArtifactStore::delete_chat(self, chat_id).map_err(|error| error.to_string())
    }
}

impl StagedArtifactStore for DisplayImageArtifactStore {
    fn availability(&self) -> Result<(), String> {
        match DisplayImageArtifactStore::availability(self) {
            Ok(DisplayImageAvailability::Available) => Ok(()),
            Ok(_) => Err("Visual artifact staging is unavailable.".to_owned()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn has_pending(&self, chat_id: &str) -> AppResult<bool> {
        DisplayImageArtifactStore::has_pending(self, chat_id).map_err(|error| error.to_string())
    }

    fn delete_chat(&self, chat_id: &str) -> AppResult<()> {
        DisplayImageArtifactStore::delete_chat(self, chat_id).map_err(|error| error.to_string())
    }
}
