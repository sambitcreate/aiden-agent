//! Save, copy and reveal for generated images, each followed by one toast
//! (`viewer/use-image-actions.ts`). Every action names images by asset id; dialogs and paths stay
//! with the host.

use aiden_create_images::ipc_types::{ImageActionRequest, ImageActionResponse, SAVE_ALL_MAX_IMAGES};

use super::{ImagesUi, Outbox, Pending};
use crate::core::viewer::{ImageActionOp, action_outcome, thrown_outcome};
use crate::host::{ImagesEffect, ImagesRequest};

impl Outbox {
    fn image_action(&mut self, op: ImageActionOp, request: ImageActionRequest) {
        self.send(Pending::Action(op), ImagesRequest::Action(request));
    }
}

impl ImagesUi {
    /// Reads the images again, after a failure.
    pub fn refresh_gallery(&mut self) {
        if let Some(home) = &mut self.home {
            home.gallery.refresh(&mut self.out);
        }
        if let Some(editor) = &mut self.editor {
            editor.gallery.refresh(&mut self.out);
        }
    }

    pub fn save_as(&mut self, asset_id: &str) {
        self.out.image_action(ImageActionOp::SaveAs, ImageActionRequest::SaveAs { asset_id: asset_id.to_owned() });
    }

    pub fn copy(&mut self, asset_id: &str) {
        self.out.image_action(ImageActionOp::Copy, ImageActionRequest::Copy { asset_id: asset_id.to_owned() });
    }

    pub fn reveal(&mut self, asset_id: &str) {
        self.out.image_action(ImageActionOp::Reveal, ImageActionRequest::Reveal { asset_id: asset_id.to_owned() });
    }

    pub fn reveal_folder(&mut self) {
        self.out.image_action(ImageActionOp::RevealFolder, ImageActionRequest::RevealFolder);
    }

    /// A saved file's toast action.
    pub fn reveal_saved(&mut self, saved_id: &str) {
        let request = ImageActionRequest::RevealSaved { saved_id: saved_id.to_owned() };
        self.out.image_action(ImageActionOp::RevealSaved, request);
    }

    pub fn save_all(&mut self, mut asset_ids: Vec<String>) {
        asset_ids.truncate(SAVE_ALL_MAX_IMAGES);
        self.out.image_action(ImageActionOp::SaveAll, ImageActionRequest::SaveAll { asset_ids });
    }

    pub(super) fn action_answered(&mut self, op: ImageActionOp, answer: Result<ImageActionResponse, String>) {
        let response = answer.ok();
        let outcome = match &response {
            Some(response) => action_outcome(op, response),
            None => Some(thrown_outcome(op)),
        };
        if let Some(outcome) = outcome {
            self.out.effect(ImagesEffect::Toast {
                error: outcome.error,
                text: outcome.text,
                saved_id: outcome.saved_id,
            });
        }
        // Reveal saves a missing auto-saved copy first, so the saved state may have changed.
        if op == ImageActionOp::Reveal && matches!(response, Some(ImageActionResponse::Done { .. })) {
            self.refresh_gallery();
        }
    }
}
