//! Stores as chat operations see them: the two a turn stages visuals in (`StagedArtifactStore`)
//! and the two that hold a chat's Inbox state (`ChatInboxStateStore`).

use super::{AppResult, ChatInboxStateStore, StagedArtifactStore};
use crate::display_image_store::{DisplayImageArtifactStore, DisplayImageAvailability};
use crate::generative_ui_store::{GenerativeUiArtifactStore, StoreAvailability};
use crate::read_markers::ChatReadMarkerStore;
use crate::triage::ChatTriageStore;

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

impl ChatInboxStateStore for ChatTriageStore {
    fn remove(&self, chat_id: &str) -> AppResult<()> {
        ChatTriageStore::remove(self, chat_id).map_err(|e| e.to_string())
    }
}

impl ChatInboxStateStore for ChatReadMarkerStore {
    fn remove(&self, chat_id: &str) -> AppResult<()> {
        ChatReadMarkerStore::remove(self, chat_id).map_err(|e| e.to_string())
    }
}
