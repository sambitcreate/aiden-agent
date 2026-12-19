//! Port of `renderer/shared/images/templates.ts`.

use serde::{Deserialize, Serialize};

use crate::schema::{
    IMAGE_WORKFLOW_LIMITS, IMAGE_WORKFLOW_SCHEMA_VERSION, ImageModelRef, WorkflowDocV1, WorkflowEdge, WorkflowNode,
    WorkflowNodeData, WorkflowPosition, WorkflowSettings, WorkflowViewport,
};

/// `ImageWorkflowTemplate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageWorkflowTemplate {
    /// An empty canvas.
    Blank,
    /// Prompt, Generate Image and Output, connected.
    Starter,
}

/// The input of `workflowFromTemplate`.
pub struct TemplateInput<'a> {
    /// Which template.
    pub template: ImageWorkflowTemplate,
    /// The new workflow's id.
    pub workflow_id: String,
    /// Epoch ms.
    pub now: i64,
    /// Makes node and edge ids.
    pub next_id: &'a mut dyn FnMut() -> String,
    /// A title other than the template's.
    pub title: Option<String>,
    /// The Generate node's model.
    pub model: Option<ImageModelRef>,
}

/// `workflowFromTemplate`.
pub fn workflow_from_template(input: TemplateInput<'_>) -> WorkflowDocV1 {
    let starter = input.template == ImageWorkflowTemplate::Starter;
    let title =
        input.title.unwrap_or_else(|| if starter { "Prompt to image" } else { "Untitled image workflow" }.to_owned());
    let mut doc = WorkflowDocV1 {
        schema_version: IMAGE_WORKFLOW_SCHEMA_VERSION,
        id: input.workflow_id,
        title,
        revision: 1,
        created_at: input.now,
        updated_at: input.now,
        viewport: Some(WorkflowViewport { x: 0.0, y: 0.0, zoom: 1.0 }),
        nodes: Vec::new(),
        edges: Vec::new(),
        settings: WorkflowSettings { concurrency: IMAGE_WORKFLOW_LIMITS.default_concurrency },
    };
    if !starter {
        return doc;
    }
    let (prompt, generate, output) = ((input.next_id)(), (input.next_id)(), (input.next_id)());
    let at = |x: f64, y: f64| WorkflowPosition { x, y };
    doc.nodes = vec![
        WorkflowNode::new(&prompt, at(80.0, 160.0), WorkflowNodeData::Prompt { text: String::new() }),
        WorkflowNode::new(
            &generate,
            at(420.0, 140.0),
            WorkflowNodeData::GenerateImage { model: input.model, count: 1 },
        ),
        WorkflowNode::new(&output, at(780.0, 140.0), WorkflowNodeData::Output { label: None }),
    ];
    doc.edges = vec![
        WorkflowEdge::new((input.next_id)(), &prompt, "text", &generate, "prompt"),
        WorkflowEdge::new((input.next_id)(), &generate, "images", &output, "images"),
    ];
    doc
}
