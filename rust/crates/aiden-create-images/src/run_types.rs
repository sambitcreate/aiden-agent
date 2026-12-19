//! Port of `renderer/shared/images/run-types.ts`: run history and consent types.

use serde::{Deserialize, Serialize};

/// `ImageMediaType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ImageMediaType {
    /// `image/png`.
    #[serde(rename = "image/png")]
    Png,
    /// `image/jpeg`.
    #[serde(rename = "image/jpeg")]
    Jpeg,
    /// `image/webp`.
    #[serde(rename = "image/webp")]
    Webp,
}

impl ImageMediaType {
    /// The MIME type.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    /// The type named by the MIME type `value`.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Png, Self::Jpeg, Self::Webp].into_iter().find(|kind| kind.as_str() == value)
    }
}

/// `OutputRef`: one stored image.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputRef {
    /// Content address in the studio asset store.
    pub asset_id: String,
    /// Pixels.
    pub width: u32,
    /// Pixels.
    pub height: u32,
    /// Its type.
    pub media_type: ImageMediaType,
}

/// `RunScope`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RunScope {
    /// The whole workflow.
    All,
    /// A node and what follows it.
    FromNode {
        /// The node.
        #[serde(rename = "nodeId")]
        node_id: String,
    },
    /// One node alone.
    NodeOnly {
        /// The node.
        #[serde(rename = "nodeId")]
        node_id: String,
    },
}

impl RunScope {
    /// `scope.kind`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::FromNode { .. } => "from-node",
            Self::NodeOnly { .. } => "node-only",
        }
    }

    /// `scope.nodeId`.
    pub fn node_id(&self) -> Option<&str> {
        match self {
            Self::All => None,
            Self::FromNode { node_id } | Self::NodeOnly { node_id } => Some(node_id),
        }
    }
}

macro_rules! wire_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident = $wire:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$variant_meta])* #[serde(rename = $wire)] $variant,)+
        }

        impl $name {
            /// The wire string.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $wire,)+ }
            }

            /// The value named `value`.
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($wire => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

wire_enum! {
    /// `RunState`: lifecycle of a whole run.
    RunState {
        /// In progress.
        Running = "running",
        /// Every step succeeded.
        Succeeded = "succeeded",
        /// Some Generate step succeeded.
        Partial = "partial",
        /// Nothing was generated.
        Failed = "failed",
        /// Stopped.
        Cancelled = "cancelled",
        /// Aiden quit first.
        Interrupted = "interrupted",
    }
}

wire_enum! {
    /// `AttemptState`: lifecycle of one node attempt.
    AttemptState {
        /// Not started.
        Queued = "queued",
        /// Claimed and sent.
        Running = "running",
        /// Finished with a value.
        Succeeded = "succeeded",
        /// Failed.
        Failed = "failed",
        /// An earlier step failed.
        Skipped = "skipped",
        /// Stopped.
        Cancelled = "cancelled",
        /// Aiden quit first.
        Interrupted = "interrupted",
    }
}

wire_enum! {
    /// `AttemptCostStatus`: whether the provider reported a cost.
    AttemptCostStatus {
        /// It did.
        Reported = "reported",
        /// It did not.
        Unavailable = "unavailable",
    }
}

/// `RunSummary`: one run without its attempts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    /// Run id.
    pub run_id: String,
    /// Its workflow.
    pub workflow_id: String,
    /// The document revision it ran.
    pub workflow_revision: u64,
    /// What it covered.
    pub scope: RunScope,
    /// Where it is.
    pub state: RunState,
    /// Requests the consent approved.
    pub request_limit: u32,
    /// Requests claimed so far.
    pub requests_sent: u32,
    /// Epoch ms.
    pub created_at: i64,
    /// Epoch ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// Why it ended early.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
}

/// `AttemptSnapshot`: one node attempt, including whether a paid request may have left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptSnapshot {
    /// The node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// Where it is.
    pub state: AttemptState,
    /// Provider id of a Generate attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model id of a Generate attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// When the paid request was claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<i64>,
    /// When it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// Failure code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Failure text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Stop was pressed while it was live.
    pub cancel_requested: bool,
    /// Some returned images were not kept.
    pub truncated: bool,
    /// Provider-reported cost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// Whether a cost was reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_status: Option<AttemptCostStatus>,
    /// Its images.
    pub output: Vec<OutputRef>,
    /// Sent, and ended without a result.
    pub may_have_been_billed: bool,
    /// The prompt text sent with the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// `RunSnapshot`: a run with its attempts and a monotonic version for change detection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSnapshot {
    /// Bumped by every published change.
    pub version: u64,
    /// The run.
    pub run: RunSummary,
    /// Its attempts in plan order.
    pub attempts: Vec<AttemptSnapshot>,
}

/// `ImageRunConsentRequest`: one provider request the user is asked to approve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRunConsentRequest {
    /// The Generate node.
    pub node_id: String,
    /// Always 0 for now.
    pub variant: u32,
    /// Provider id.
    pub provider: String,
    /// Provider name.
    pub provider_label: String,
    /// Model id.
    pub model: String,
    /// Model name, with its id when they differ.
    pub model_label: String,
    /// Known references plus the worst case from earlier steps in this run.
    pub reference_count: usize,
    /// Bytes of the known references only.
    pub reference_bytes: u64,
    /// The most images earlier Generate steps in this run can supply.
    pub pending_reference_count: usize,
    /// How many earlier Generate steps in this run supply references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_reference_steps: Option<usize>,
}

/// `ImageRunConsentPlan.estimate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RunCostEstimate {
    /// Aiden never guesses a price.
    #[default]
    Unknown,
}

/// `ImageRunConsentPlan`: the exact requests a consent sheet shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRunConsentPlan {
    /// Single-use id.
    pub consent_id: String,
    /// The workflow.
    pub workflow_id: String,
    /// The revision it was planned from.
    pub workflow_revision: u64,
    /// What will run.
    pub scope: RunScope,
    /// Every paid request.
    pub requests: Vec<ImageRunConsentRequest>,
    /// `requests.len()`.
    pub total_requests: usize,
    /// Always unknown.
    pub estimate: RunCostEstimate,
    /// Epoch ms.
    pub created_at: i64,
    /// Epoch ms.
    pub expires_at: i64,
}
