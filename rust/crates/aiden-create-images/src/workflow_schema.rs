//! Port of `main/services/create-images/workflow-schema.ts`: the strict v1 parser. Exact keys
//! everywhere; anything else is rejected, never repaired. There is no migration code: v1 is the
//! only schema that has shipped.

use std::collections::HashSet;

use aiden_json::guards::has_exact_keys;
use aiden_json::{JsString, Object, Value};

use crate::schema::{
    IMAGE_WORKFLOW_LIMITS as LIMITS, IMAGE_WORKFLOW_SCHEMA_VERSION, ImageModelRef, ImageNodeType, WorkflowDocV1,
    WorkflowEdge, WorkflowNode, WorkflowNodeData, WorkflowNodeDimensions, WorkflowPosition, WorkflowSettings,
    WorkflowViewport, is_image_asset_id, is_image_workflow_id,
};

/// `hasControlCharacter`. Titles and labels are single-line display text; prompts are not checked.
pub fn has_control_character(value: &str) -> bool {
    value.chars().any(|c| (c < ' ' && !matches!(c, '\t' | '\n' | '\r')) || c == '\u{7f}')
}

fn record<'v>(value: &'v Value, required: &[&str], optional: &[&str]) -> Option<&'v Object> {
    value.as_object().filter(|object| has_exact_keys(object, required.iter().copied(), optional.iter().copied()))
}

fn finite_in(value: Option<&Value>, min: f64, max: f64) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|number| number.is_finite() && (min..=max).contains(number))
}

fn integer(value: Option<&Value>, min: i64) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|number| *number >= min)
}

/// A display string of at most `max` UTF-16 units.
fn label(value: &Value, max: usize, allow_blank: bool) -> Option<String> {
    let text = value.as_js_string()?;
    (JsString::utf16_len(text) <= max
        && !has_control_character(text.as_str())
        && (allow_blank || !text.as_str().trim().is_empty()))
    .then(|| text.as_str().to_owned())
}

fn optional_label(record: &Object, key: &str, max: usize) -> Option<Option<String>> {
    match record.get(key) {
        None => Some(None),
        Some(value) => label(value, max, true).map(Some),
    }
}

fn opaque_id(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|id| is_image_workflow_id(id)).map(str::to_owned)
}

/// `PORT_ID`: `^[a-z][a-z-]{0,31}$`.
fn port_id(value: Option<&Value>) -> Option<String> {
    let id = value?.as_str()?;
    (id.len() <= 32
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'))
    .then(|| id.to_owned())
}

fn position(value: &Value) -> Option<WorkflowPosition> {
    let record = record(value, &["x", "y"], &[])?;
    let axis = |key| finite_in(record.get(key), -LIMITS.position_limit, LIMITS.position_limit);
    Some(WorkflowPosition { x: axis("x")?, y: axis("y")? })
}

fn dimensions(value: &Value) -> Option<WorkflowNodeDimensions> {
    let record = record(value, &["width", "height"], &[])?;
    let side = |key| finite_in(record.get(key), LIMITS.min_node_size, LIMITS.max_node_size);
    Some(WorkflowNodeDimensions { width: side("width")?, height: side("height")? })
}

fn model_ref(value: &Value) -> Option<ImageModelRef> {
    let record = record(value, &["provider", "id"], &[])?;
    Some(ImageModelRef {
        provider: label(record.get("provider")?, LIMITS.max_provider_id_length, false)?,
        id: label(record.get("id")?, LIMITS.max_model_id_length, false)?,
    })
}

fn node_data(node_type: ImageNodeType, value: &Value) -> Option<WorkflowNodeData> {
    match node_type {
        ImageNodeType::Prompt => {
            // Prompts are free text sent to the model; only their size is bounded.
            let text = record(value, &["text"], &[])?.get("text")?.as_str()?;
            (text.len() <= LIMITS.max_prompt_bytes).then(|| WorkflowNodeData::Prompt { text: text.to_owned() })
        }
        ImageNodeType::ImageInput => {
            let record = record(value, &[], &["assetId", "label"])?;
            let asset_id = match record.get("assetId") {
                None => None,
                Some(value) => Some(value.as_str().filter(|id| is_image_asset_id(id))?.to_owned()),
            };
            Some(WorkflowNodeData::ImageInput {
                asset_id,
                label: optional_label(record, "label", LIMITS.max_label_length)?,
            })
        }
        ImageNodeType::GenerateImage => {
            let record = record(value, &["count"], &["model"])?;
            if record.get("count")?.as_i64() != Some(1) {
                return None;
            }
            let model = match record.get("model") {
                None => None,
                Some(value) => Some(model_ref(value)?),
            };
            Some(WorkflowNodeData::GenerateImage { model, count: 1 })
        }
        ImageNodeType::Output => {
            let record = record(value, &[], &["label"])?;
            Some(WorkflowNodeData::Output { label: optional_label(record, "label", LIMITS.max_label_length)? })
        }
    }
}

fn node(value: &Value) -> Option<WorkflowNode> {
    let record = record(value, &["id", "type", "position", "data"], &["title", "dimensions"])?;
    let node_type = ImageNodeType::parse(record.get("type")?.as_str()?)?;
    let dimensions = match record.get("dimensions") {
        None => None,
        Some(value) => Some(dimensions(value)?),
    };
    Some(WorkflowNode {
        id: opaque_id(record.get("id"))?,
        position: position(record.get("position")?)?,
        title: optional_label(record, "title", LIMITS.max_title_length)?,
        dimensions,
        data: node_data(node_type, record.get("data")?)?,
    })
}

fn edge(value: &Value) -> Option<WorkflowEdge> {
    let record = record(value, &["id", "source", "sourcePort", "target", "targetPort"], &[])?;
    Some(WorkflowEdge {
        id: opaque_id(record.get("id"))?,
        source: opaque_id(record.get("source"))?,
        source_port: port_id(record.get("sourcePort"))?,
        target: opaque_id(record.get("target"))?,
        target_port: port_id(record.get("targetPort"))?,
    })
}

fn viewport(value: &Value) -> Option<WorkflowViewport> {
    let record = record(value, &["x", "y", "zoom"], &[])?;
    let axis = |key| finite_in(record.get(key), -LIMITS.position_limit, LIMITS.position_limit);
    let zoom = finite_in(record.get("zoom"), LIMITS.min_zoom, LIMITS.max_zoom)?;
    Some(WorkflowViewport { x: axis("x")?, y: axis("y")?, zoom })
}

/// `parseWorkflowDocV1`: the document, or every reason it is refused.
pub fn parse_workflow_doc_v1(value: &Value) -> Result<WorkflowDocV1, Vec<String>> {
    let fail = |message: &str| vec![message.to_owned()];
    let doc = record(
        value,
        &["schemaVersion", "id", "title", "revision", "createdAt", "updatedAt", "nodes", "edges", "settings"],
        &["viewport"],
    )
    .ok_or_else(|| fail("The workflow has unexpected or missing fields."))?;
    if doc.get("schemaVersion").and_then(Value::as_i64) != Some(i64::from(IMAGE_WORKFLOW_SCHEMA_VERSION)) {
        return Err(fail("Only schema version 1 is supported."));
    }
    let id = opaque_id(doc.get("id")).ok_or_else(|| fail("The workflow id is invalid."))?;
    let title = doc
        .get("title")
        .and_then(|title| label(title, LIMITS.max_title_length, false))
        .ok_or_else(|| fail("The workflow title is invalid."))?;
    let revision = integer(doc.get("revision"), 1)
        .and_then(|revision| u64::try_from(revision).ok())
        .ok_or_else(|| fail("The revision is invalid."))?;
    let (Some(created_at), Some(updated_at)) = (integer(doc.get("createdAt"), 0), integer(doc.get("updatedAt"), 0))
    else {
        return Err(fail("The timestamps are invalid."));
    };
    let viewport = match doc.get("viewport") {
        None => None,
        Some(value) => Some(viewport(value).ok_or_else(|| fail("The viewport is invalid."))?),
    };
    let concurrency = doc
        .get("settings")
        .and_then(|settings| record(settings, &["concurrency"], &[]))
        .and_then(|settings| integer(settings.get("concurrency"), LIMITS.min_concurrency.into()))
        .and_then(|concurrency| u32::try_from(concurrency).ok())
        .filter(|concurrency| *concurrency <= LIMITS.max_concurrency)
        .ok_or_else(|| {
            vec![format!("Concurrency must be {} to {}.", LIMITS.min_concurrency, LIMITS.max_concurrency)]
        })?;
    let raw_nodes = doc
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|nodes| nodes.len() <= LIMITS.max_nodes)
        .ok_or_else(|| vec![format!("Workflows are limited to {} nodes.", LIMITS.max_nodes)])?;
    let raw_edges = doc
        .get("edges")
        .and_then(Value::as_array)
        .filter(|edges| edges.len() <= LIMITS.max_edges)
        .ok_or_else(|| fail("Workflows are limited to 2,000 connections."))?;

    let mut issues = Vec::new();
    let mut nodes = Vec::with_capacity(raw_nodes.len());
    for (index, value) in raw_nodes.iter().enumerate() {
        match node(value) {
            Some(node) => nodes.push(node),
            None => issues.push(format!("Node {} is invalid.", index + 1)),
        }
    }
    let mut edges = Vec::with_capacity(raw_edges.len());
    for (index, value) in raw_edges.iter().enumerate() {
        match edge(value) {
            Some(edge) => edges.push(edge),
            None => issues.push(format!("Connection {} is invalid.", index + 1)),
        }
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    let mut ids = HashSet::new();
    if !nodes.iter().map(|node| &node.id).chain(edges.iter().map(|edge| &edge.id)).all(|id| ids.insert(id)) {
        return Err(fail("Node and connection ids must be unique."));
    }
    if aiden_json::to_string(value).len() > LIMITS.max_document_bytes {
        return Err(fail("The workflow is larger than the 2 MiB limit."));
    }
    Ok(WorkflowDocV1 {
        schema_version: IMAGE_WORKFLOW_SCHEMA_VERSION,
        id,
        title,
        revision,
        created_at,
        updated_at,
        viewport,
        nodes,
        edges,
        settings: WorkflowSettings { concurrency },
    })
}
