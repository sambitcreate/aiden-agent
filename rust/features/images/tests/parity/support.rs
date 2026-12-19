//! Builders shared by the parity modules.

use aiden_create_images::ipc_types::GalleryItem;
use aiden_create_images::port::ImageModelOption;
use aiden_create_images::run_types::{
    AttemptSnapshot, AttemptState, ImageMediaType, RunScope, RunSnapshot, RunState, RunSummary,
};
use aiden_create_images::schema::{
    WorkflowDocV1, WorkflowEdge, WorkflowNode, WorkflowNodeData, WorkflowPosition, WorkflowSettings,
};

pub fn prompt(text: &str) -> WorkflowNodeData {
    WorkflowNodeData::Prompt { text: text.to_owned() }
}

pub fn generate() -> WorkflowNodeData {
    WorkflowNodeData::GenerateImage { model: None, count: 1 }
}

pub fn output() -> WorkflowNodeData {
    WorkflowNodeData::Output { label: None }
}

pub fn node(id: &str, data: WorkflowNodeData) -> WorkflowNode {
    WorkflowNode::new(id, WorkflowPosition::default(), data)
}

pub fn doc(nodes: Vec<WorkflowNode>, edges: Vec<WorkflowEdge>) -> WorkflowDocV1 {
    WorkflowDocV1 {
        schema_version: 1,
        id: "wf".to_owned(),
        title: "T".to_owned(),
        revision: 1,
        created_at: 0,
        updated_at: 0,
        nodes,
        edges,
        viewport: None,
        settings: WorkflowSettings { concurrency: 2 },
    }
}

pub fn asset(seed: &str) -> String {
    seed.repeat(64)
}

/// A saved gallery image of workflow `wf`.
pub fn gallery_item(seed: &str) -> GalleryItem {
    GalleryItem {
        asset_id: asset(seed),
        width: 8,
        height: 8,
        media_type: ImageMediaType::Png,
        run_id: "r".to_owned(),
        run_state: RunState::Succeeded,
        workflow_id: "wf".to_owned(),
        workflow_title: None,
        node_id: "g".to_owned(),
        node_title: None,
        variant: 0,
        index: 0,
        provider: "openrouter".to_owned(),
        model: "m".to_owned(),
        prompt: None,
        created_at: 1_000,
        saved: true,
        thumb_url: format!("thumb:{seed}"),
    }
}

pub fn model_option(model: &str, label: &str) -> ImageModelOption {
    ImageModelOption {
        provider: "openrouter".to_owned(),
        provider_label: "OpenRouter".to_owned(),
        model: model.to_owned(),
        label: label.to_owned(),
        accepts_references: true,
        max_references: None,
        text_output: true,
        is_default: false,
        maker: None,
    }
}

pub fn attempt(node_id: &str, state: AttemptState) -> AttemptSnapshot {
    AttemptSnapshot {
        node_id: node_id.to_owned(),
        variant: 0,
        state,
        provider: None,
        model: None,
        submitted_at: None,
        finished_at: None,
        error_code: None,
        error_message: None,
        cancel_requested: false,
        truncated: false,
        cost_usd: None,
        cost_status: None,
        output: Vec::new(),
        may_have_been_billed: false,
        prompt: None,
    }
}

pub fn snapshot(run_id: &str, version: u64, state: RunState) -> RunSnapshot {
    RunSnapshot {
        version,
        run: RunSummary {
            run_id: run_id.to_owned(),
            workflow_id: "wf".to_owned(),
            workflow_revision: 1,
            scope: RunScope::All,
            state,
            request_limit: 2,
            requests_sent: 1,
            created_at: 1,
            finished_at: None,
            end_reason: None,
        },
        attempts: Vec::new(),
    }
}
