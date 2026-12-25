//! Port of `renderer/shared/images/ipc-types.ts`: what the `imageWorkflows` requests take and
//! return.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::port::ImageModelOption;
use crate::ports::WorkflowGraphIssue;
use crate::run_types::{ImageMediaType, ImageRunConsentPlan, OutputRef, RunScope, RunSnapshot, RunState, RunSummary};
use crate::schema::{WorkflowDocV1, WorkflowSummary};
use crate::templates::ImageWorkflowTemplate;

/// `IMAGE_IMPORT_MAX_BYTES`: largest image the import accepts, before the store sniffs its content.
pub const IMAGE_IMPORT_MAX_BYTES: usize = 8 * 1024 * 1024;

/// `GALLERY_MAX_ITEMS`: most images one gallery response lists.
pub const GALLERY_MAX_ITEMS: usize = 2_000;

/// `SAVE_ALL_MAX_IMAGES`: most images one Save All copies into a folder.
pub const SAVE_ALL_MAX_IMAGES: usize = 200;

/// `GraphIssue` (and the planner's `PlanIssue`): a problem shown beside the node or edge it names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphIssue {
    /// The problem.
    pub code: String,
    /// User-facing text.
    pub message: String,
    /// The node it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// The connection it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_id: Option<String>,
    /// The port it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_id: Option<String>,
}

impl GraphIssue {
    /// An issue about the whole workflow.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { code: code.into(), message: message.into(), ..Self::default() }
    }

    /// An issue about one node.
    pub fn on_node(code: impl Into<String>, node_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self { node_id: Some(node_id.into()), ..Self::new(code, message) }
    }
}

impl From<WorkflowGraphIssue> for GraphIssue {
    fn from(issue: WorkflowGraphIssue) -> Self {
        Self {
            code: issue.code.as_str().to_owned(),
            message: issue.message,
            node_id: issue.node_id,
            edge_id: issue.edge_id,
            port_id: issue.port_id,
        }
    }
}

/// `ListWorkflowsResponse`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListWorkflowsResponse {
    /// Newest first.
    pub workflows: Vec<WorkflowSummary>,
    /// Distinct images per workflow, as the delete confirmation names them.
    pub image_counts: BTreeMap<String, usize>,
}

/// `CreateWorkflowRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateWorkflowRequest {
    /// Which template.
    pub template: ImageWorkflowTemplate,
    /// A title other than the template's.
    pub title: Option<String>,
}

/// `GetWorkflowResponse`.
#[derive(Debug, Clone, PartialEq)]
pub struct GetWorkflowResponse {
    /// The document.
    pub workflow: WorkflowDocV1,
    /// Each node's latest images.
    pub latest_outputs: BTreeMap<String, Vec<OutputRef>>,
    /// Nodes whose output is older than a newer upstream result.
    pub stale_node_ids: Vec<String>,
    /// Document-bound display URLs for the assets this response names.
    pub asset_urls: BTreeMap<String, String>,
}

/// `SaveWorkflowRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveWorkflowRequest {
    /// The workflow.
    pub workflow_id: String,
    /// The revision the edit started from.
    pub base_revision: u64,
    /// The new document.
    pub document: WorkflowDocV1,
}

/// Why a save was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveWorkflowFailure {
    /// The document changed elsewhere.
    Conflict,
    /// The document is invalid.
    Invalid,
    /// The workflow is gone.
    NotFound,
}

/// `SaveWorkflowResponse` (and the store's `WorkflowSaveResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveWorkflowResponse {
    /// `{ ok: true }`.
    Saved {
        /// The new revision.
        revision: u64,
    },
    /// `{ ok: false }`.
    Refused {
        /// Why.
        reason: SaveWorkflowFailure,
        /// What is wrong with the document.
        issues: Option<Vec<String>>,
    },
}

impl SaveWorkflowResponse {
    /// `response.ok`.
    pub const fn ok(&self) -> bool {
        matches!(self, Self::Saved { .. })
    }
}

/// `MutateWorkflowRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutateWorkflowRequest {
    /// Renames a workflow.
    Rename {
        /// The workflow.
        workflow_id: String,
        /// The new title.
        title: String,
    },
    /// Copies a workflow.
    Duplicate {
        /// The workflow.
        workflow_id: String,
    },
    /// Deletes a workflow and its run history.
    Delete {
        /// The workflow.
        workflow_id: String,
    },
}

/// Why a delete was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteWorkflowFailure {
    /// A run is in progress.
    Busy,
    /// The workflow is already gone.
    NotFound,
}

/// `MutateWorkflowResponse`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MutateWorkflowResponse {
    /// It happened.
    pub ok: bool,
    /// The copy's id.
    pub workflow_id: Option<String>,
    /// Why a delete was refused.
    pub reason: Option<DeleteWorkflowFailure>,
}

/// `ImportImageRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportImageRequest {
    /// Pick a file.
    Dialog,
    /// Dropped or pasted bytes.
    Bytes {
        /// Its file name.
        name: String,
        /// Its declared type.
        mime_type: String,
        /// Its bytes.
        data: Vec<u8>,
    },
}

/// `ImportImageResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportImageResponse {
    /// The stored image.
    Imported {
        /// Content address.
        asset_id: String,
        /// Its sniffed type.
        mime_type: ImageMediaType,
        /// Pixels.
        width: u32,
        /// Pixels.
        height: u32,
        /// Stored size.
        bytes: u64,
        /// Document-bound thumbnail URL.
        url: String,
    },
    /// The picker was dismissed.
    Cancelled,
}

/// `PrepareRunRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareRunRequest {
    /// The workflow.
    pub workflow_id: String,
    /// The saved revision to run.
    pub revision: u64,
    /// What to run.
    pub scope: RunScope,
}

/// `PrepareRunResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareRunResponse {
    /// Ask the user to approve this.
    Plan(ImageRunConsentPlan),
    /// The run cannot be planned.
    Issues(Vec<GraphIssue>),
}

/// The `error` arm of `StartRunResponse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRunError {
    /// The consent is unknown, used, foreign or too old.
    Expired,
    /// The workflow no longer matches the consent.
    Stale,
    /// The model is gone.
    ModelUnavailable,
    /// Too many runs are active.
    TooManyRuns,
}

impl StartRunError {
    /// Its name in `StartRunResponse`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Stale => "stale",
            Self::ModelUnavailable => "model-unavailable",
            Self::TooManyRuns => "too-many-runs",
        }
    }
}

/// `StartRunResponse`: the run id.
pub type StartRunResponse = Result<String, StartRunError>;

/// `GetRunRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetRunRequest {
    /// One run.
    Run {
        /// Its id.
        run_id: String,
    },
    /// A workflow's newest run.
    Workflow {
        /// Its id.
        workflow_id: String,
    },
}

/// `GetRunResponse`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GetRunResponse {
    /// The run.
    pub snapshot: Option<RunSnapshot>,
    /// Display URLs for its images.
    pub asset_urls: BTreeMap<String, String>,
}

/// `ListRunsResponse`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListRunsResponse {
    /// Newest first.
    pub runs: Vec<RunSummary>,
}

/// `ListModelsResponse`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListModelsResponse {
    /// The configured models.
    pub models: Vec<ImageModelOption>,
}

/// `GalleryRequest`: one workflow's images, or every workflow's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GalleryRequest {
    /// The workflow.
    pub workflow_id: Option<String>,
}

/// `GalleryItem`: one generated image with what made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GalleryItem {
    /// Content address.
    pub asset_id: String,
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// Its type.
    pub media_type: ImageMediaType,
    /// The run that made it.
    pub run_id: String,
    /// How that run ended.
    pub run_state: RunState,
    /// The workflow.
    pub workflow_id: String,
    /// The workflow's current title; absent once it is gone.
    pub workflow_title: Option<String>,
    /// The Generate node.
    pub node_id: String,
    /// The node's current title; absent once it is gone.
    pub node_title: Option<String>,
    /// Always 0 for now.
    pub variant: u32,
    /// Position among the images the request returned.
    pub index: usize,
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// The prompt text sent with the request.
    pub prompt: Option<String>,
    /// When the request finished.
    pub created_at: i64,
    /// Aiden's auto-saved copy is on disk.
    pub saved: bool,
    /// Document-bound thumbnail URL (512 px).
    pub thumb_url: String,
}

/// `GalleryResponse`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GalleryResponse {
    /// Newest first.
    pub items: Vec<GalleryItem>,
    /// Where auto-saved images go, for display only.
    pub save_folder_label: String,
}

/// `ImageActionRequest`. Every op names images by asset id only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageActionRequest {
    /// A document-bound URL for the original.
    View {
        /// The image.
        asset_id: String,
    },
    /// A Save dialog for one image.
    SaveAs {
        /// The image.
        asset_id: String,
    },
    /// The image onto the clipboard.
    Copy {
        /// The image.
        asset_id: String,
    },
    /// Shows the auto-saved copy, saving it first if it is missing.
    Reveal {
        /// The image.
        asset_id: String,
    },
    /// A native drag of the image file.
    Drag {
        /// The image.
        asset_id: String,
    },
    /// Copies of up to [`SAVE_ALL_MAX_IMAGES`] images into a chosen folder.
    SaveAll {
        /// The images.
        asset_ids: Vec<String>,
    },
    /// Shows what a save just wrote.
    RevealSaved {
        /// The id the save returned.
        saved_id: String,
    },
    /// Opens the auto-save folder.
    RevealFolder,
}

/// Why an image action was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageActionFailure {
    /// A dialog was dismissed.
    Cancelled,
    /// The image is not one Create Images may touch.
    NotFound,
    /// Not possible here.
    Unsupported,
    /// It failed.
    Failed,
}

/// `ImageActionResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageActionResponse {
    /// `{ ok: true }`.
    Done {
        /// The original's URL, for `view`.
        url: Option<String>,
        /// Images written, for `save-all`.
        count: Option<usize>,
        /// Names what was written, for `reveal-saved`.
        saved_id: Option<String>,
    },
    /// `{ ok: false }`.
    Refused {
        /// Why.
        reason: ImageActionFailure,
        /// User-facing text.
        message: Option<String>,
        /// Set when a failed Save All still wrote some files.
        saved_id: Option<String>,
    },
}

impl ImageActionResponse {
    /// `{ ok: true }` with nothing else.
    pub const fn done() -> Self {
        Self::Done { url: None, count: None, saved_id: None }
    }

    /// A refusal without text.
    pub const fn refused(reason: ImageActionFailure) -> Self {
        Self::Refused { reason, message: None, saved_id: None }
    }
}
