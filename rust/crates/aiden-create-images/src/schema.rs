//! Port of `renderer/shared/images/schema.ts`: the Create Images workflow document, schema v1.
//! Types and limits only; the strict parser is [`crate::workflow_schema`].

use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Serialize, Serializer};

/// `IMAGE_WORKFLOW_SCHEMA_VERSION`.
pub const IMAGE_WORKFLOW_SCHEMA_VERSION: u32 = 1;

/// `IMAGE_WORKFLOW_LIMITS`'s type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageWorkflowLimits {
    /// Most nodes in one document.
    pub max_nodes: usize,
    /// Most connections in one document.
    pub max_edges: usize,
    /// Matches the chat `generate_image` prompt bound.
    pub max_prompt_bytes: usize,
    /// Longest workflow or node title, in UTF-16 units.
    pub max_title_length: usize,
    /// Longest label, in UTF-16 units.
    pub max_label_length: usize,
    /// Largest serialized document.
    pub max_document_bytes: usize,
    /// Largest absolute position.
    pub position_limit: f64,
    /// Smallest viewport zoom.
    pub min_zoom: f64,
    /// Largest viewport zoom.
    pub max_zoom: f64,
    /// Smallest node side.
    pub min_node_size: f64,
    /// Largest node side.
    pub max_node_size: f64,
    /// Fewest requests at once.
    pub min_concurrency: u32,
    /// Most requests at once.
    pub max_concurrency: u32,
    /// Requests at once in a new workflow.
    pub default_concurrency: u32,
    /// Pi's reference-image bound for one image request.
    pub max_references: usize,
    /// Owner cap for one run.
    pub max_requests_per_run: usize,
    /// Longest provider id, in UTF-16 units.
    pub max_provider_id_length: usize,
    /// Longest model id, in UTF-16 units.
    pub max_model_id_length: usize,
}

/// `IMAGE_WORKFLOW_LIMITS`.
pub const IMAGE_WORKFLOW_LIMITS: ImageWorkflowLimits = ImageWorkflowLimits {
    max_nodes: 500,
    max_edges: 2_000,
    max_prompt_bytes: 16 * 1024,
    max_title_length: 120,
    max_label_length: 120,
    max_document_bytes: 2 * 1024 * 1024,
    position_limit: 1_000_000.0,
    min_zoom: 0.1,
    max_zoom: 4.0,
    min_node_size: 120.0,
    max_node_size: 1_600.0,
    min_concurrency: 1,
    max_concurrency: 4,
    default_concurrency: 2,
    max_references: 4,
    max_requests_per_run: 4,
    max_provider_id_length: 128,
    max_model_id_length: 256,
};

/// `ImageNodeType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImageNodeType {
    /// Text for a Generate node.
    Prompt,
    /// An imported image.
    ImageInput,
    /// One paid provider request.
    GenerateImage,
    /// Shows generated images.
    Output,
}

/// `IMAGE_NODE_TYPES`.
pub const IMAGE_NODE_TYPES: [ImageNodeType; 4] =
    [ImageNodeType::Prompt, ImageNodeType::ImageInput, ImageNodeType::GenerateImage, ImageNodeType::Output];

impl ImageNodeType {
    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::ImageInput => "image-input",
            Self::GenerateImage => "generate-image",
            Self::Output => "output",
        }
    }

    /// The type named `value`.
    pub fn parse(value: &str) -> Option<Self> {
        IMAGE_NODE_TYPES.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// `Object.prototype` member names, which IDs may never be: the TypeScript app keys plain objects
/// by ID, and both apps read the same files.
const RESERVED_IDS: [&str; 7] =
    ["constructor", "hasOwnProperty", "isPrototypeOf", "propertyIsEnumerable", "toLocaleString", "toString", "valueOf"];

/// `IMAGE_WORKFLOW_ID_PATTERN`: workflow, node, edge and run IDs. Lowercase only: a workflow ID is
/// a file name, and on a case-insensitive volume `ABC` and `abc` would name the same file.
pub fn is_image_workflow_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some((first, rest)) = bytes.split_first() else { return false };
    bytes.len() <= 128
        && (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        && !RESERVED_IDS.contains(&value)
}

/// `IMAGE_ASSET_ID_PATTERN`: studio asset store content addresses (sha256 hex).
pub fn is_image_asset_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `WorkflowPosition`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPosition {
    /// Horizontal canvas position.
    pub x: f64,
    /// Vertical canvas position.
    pub y: f64,
}

/// `WorkflowNodeDimensions`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WorkflowNodeDimensions {
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// `WorkflowViewport`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WorkflowViewport {
    /// Horizontal pan.
    pub x: f64,
    /// Vertical pan.
    pub y: f64,
    /// Zoom.
    pub zoom: f64,
}

/// `ImageModelRef` of a workflow: any provider id, unlike the settings' closed set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageModelRef {
    /// The provider id.
    pub provider: String,
    /// The model id.
    pub id: String,
}

impl ImageModelRef {
    /// A reference to `provider`'s model `id`.
    pub fn new(provider: impl Into<String>, id: impl Into<String>) -> Self {
        Self { provider: provider.into(), id: id.into() }
    }
}

/// A node's type and data (`WorkflowNodeBase`'s `type` and `data`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "kebab-case")]
pub enum WorkflowNodeData {
    /// `PromptNode`.
    Prompt {
        /// The prompt text.
        text: String,
    },
    /// `ImageInputNode`.
    ImageInput {
        /// The imported asset.
        #[serde(default, rename = "assetId", skip_serializing_if = "Option::is_none")]
        asset_id: Option<String>,
        /// A label for the image.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// `GenerateImageNode`.
    GenerateImage {
        /// The chosen model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ImageModelRef>,
        /// Owner cap: always 1.
        count: u32,
    },
    /// `OutputNode`.
    Output {
        /// A label for the output.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// `WorkflowNode`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WorkflowNode {
    /// Node id.
    pub id: String,
    /// Canvas position.
    pub position: WorkflowPosition,
    /// The user's title.
    #[serde(default)]
    pub title: Option<String>,
    /// The user's size.
    #[serde(default)]
    pub dimensions: Option<WorkflowNodeDimensions>,
    /// Type and data.
    #[serde(flatten)]
    pub data: WorkflowNodeData,
}

impl WorkflowNode {
    /// A node at `position` without a title or size.
    pub fn new(id: impl Into<String>, position: WorkflowPosition, data: WorkflowNodeData) -> Self {
        Self { id: id.into(), position, title: None, dimensions: None, data }
    }

    /// `node.type`.
    pub const fn node_type(&self) -> ImageNodeType {
        match self.data {
            WorkflowNodeData::Prompt { .. } => ImageNodeType::Prompt,
            WorkflowNodeData::ImageInput { .. } => ImageNodeType::ImageInput,
            WorkflowNodeData::GenerateImage { .. } => ImageNodeType::GenerateImage,
            WorkflowNodeData::Output { .. } => ImageNodeType::Output,
        }
    }
}

#[derive(Serialize)]
struct PromptData<'a> {
    text: &'a str,
}

#[derive(Serialize)]
struct ImageInputData<'a> {
    #[serde(rename = "assetId", skip_serializing_if = "Option::is_none")]
    asset_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
}

#[derive(Serialize)]
struct GenerateImageData<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a ImageModelRef>,
    count: u32,
}

#[derive(Serialize)]
struct OutputData<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
}

// Written by hand to keep the TypeScript key order: id, type, position, title, dimensions, data.
impl Serialize for WorkflowNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let fields = 4 + usize::from(self.title.is_some()) + usize::from(self.dimensions.is_some());
        let mut node = serializer.serialize_struct("WorkflowNode", fields)?;
        node.serialize_field("id", &self.id)?;
        node.serialize_field("type", self.node_type().as_str())?;
        node.serialize_field("position", &self.position)?;
        if let Some(title) = &self.title {
            node.serialize_field("title", title)?;
        }
        if let Some(dimensions) = &self.dimensions {
            node.serialize_field("dimensions", dimensions)?;
        }
        match &self.data {
            WorkflowNodeData::Prompt { text } => node.serialize_field("data", &PromptData { text })?,
            WorkflowNodeData::ImageInput { asset_id, label } => node
                .serialize_field("data", &ImageInputData { asset_id: asset_id.as_deref(), label: label.as_deref() })?,
            WorkflowNodeData::GenerateImage { model, count } => {
                node.serialize_field("data", &GenerateImageData { model: model.as_ref(), count: *count })?;
            }
            WorkflowNodeData::Output { label } => {
                node.serialize_field("data", &OutputData { label: label.as_deref() })?;
            }
        }
        node.end()
    }
}

/// `WorkflowEdge`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowEdge {
    /// Edge id.
    pub id: String,
    /// Source node id.
    pub source: String,
    /// Source output port.
    pub source_port: String,
    /// Target node id.
    pub target: String,
    /// Target input port.
    pub target_port: String,
}

impl WorkflowEdge {
    /// An edge from `source`'s output port to `target`'s input port.
    pub fn new(
        id: impl Into<String>,
        source: impl Into<String>,
        source_port: impl Into<String>,
        target: impl Into<String>,
        target_port: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            source_port: source_port.into(),
            target: target.into(),
            target_port: target_port.into(),
        }
    }
}

/// `WorkflowDocV1.settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowSettings {
    /// Requests sent at once.
    pub concurrency: u32,
}

/// `WorkflowDocV1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDocV1 {
    /// Always [`IMAGE_WORKFLOW_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Workflow id: also its file name.
    pub id: String,
    /// Title.
    pub title: String,
    /// Bumped by every save.
    pub revision: u64,
    /// Epoch ms.
    pub created_at: i64,
    /// Epoch ms.
    pub updated_at: i64,
    /// Last canvas view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<WorkflowViewport>,
    /// Nodes in document order.
    pub nodes: Vec<WorkflowNode>,
    /// Connections.
    pub edges: Vec<WorkflowEdge>,
    /// Run settings.
    pub settings: WorkflowSettings,
}

/// `WorkflowSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowSummary {
    /// Workflow id.
    pub id: String,
    /// Title.
    pub title: String,
    /// Current revision.
    pub revision: u64,
    /// Epoch ms.
    pub updated_at: i64,
}

/// `DEFAULT_IMAGE_MODEL`: Nano Banana 2 through OpenRouter when the user has it configured.
pub fn default_image_model() -> ImageModelRef {
    ImageModelRef::new(
        aiden_image_generation::DEFAULT_IMAGE_MODEL_PROVIDER,
        aiden_image_generation::DEFAULT_IMAGE_MODEL_ID,
    )
}
