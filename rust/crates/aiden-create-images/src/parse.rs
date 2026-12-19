//! Port of `main/handlers/create-images/parse.ts`: exact-shape request parsers for the Create Images
//! channels. Anything else is refused with one generic message before any store is touched.

use aiden_core::utf16_len;
use aiden_json::guards::has_exact_keys;
use aiden_json::{Object, Value};

use crate::ipc_types::{
    CreateWorkflowRequest, GalleryRequest, GetRunRequest, IMAGE_IMPORT_MAX_BYTES, ImageActionRequest,
    ImportImageRequest, MutateWorkflowRequest, PrepareRunRequest, SAVE_ALL_MAX_IMAGES,
};
use crate::run_types::{ImageMediaType, RunScope};
use crate::schema::{IMAGE_WORKFLOW_LIMITS, is_image_asset_id, is_image_workflow_id};
use crate::templates::ImageWorkflowTemplate;
use crate::workflow_schema::has_control_character;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MAX_IMPORT_NAME: usize = 255;
const MAX_LISTED_RUNS: i64 = 50;

/// The one refusal of a malformed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Invalid Create Images request.")]
pub struct InvalidRequest;

type Parsed<T> = Result<T, InvalidRequest>;

/// The request of `imageWorkflows:save`: the document stays unparsed, since the store names every
/// problem in it.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveRequest {
    /// The workflow.
    pub workflow_id: String,
    /// The revision the edit started from.
    pub base_revision: u64,
    /// The new document.
    pub document: Value,
}

/// The request of `imageWorkflows:list-runs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRunsRequest {
    /// The workflow.
    pub workflow_id: String,
    /// Most runs to list, 1 through 50.
    pub limit: usize,
}

fn shape<'v>(value: &'v Value, required: &[&str], optional: &[&str]) -> Parsed<&'v Object> {
    value
        .as_object()
        .filter(|object| has_exact_keys(object, required.iter().copied(), optional.iter().copied()))
        .ok_or(InvalidRequest)
}

fn text<'v>(record: &'v Object, key: &str) -> Parsed<&'v str> {
    record.get(key).and_then(Value::as_str).ok_or(InvalidRequest)
}

fn owned_if(value: &str, valid: bool) -> Parsed<String> {
    if valid { Ok(value.to_owned()) } else { Err(InvalidRequest) }
}

/// Workflow, node and run ids share one opaque pattern: whitespace-only and empty ids never match it.
fn id(record: &Object, key: &str) -> Parsed<String> {
    let value = text(record, key)?;
    owned_if(value, is_image_workflow_id(value))
}

fn asset_id(value: &Value) -> Parsed<String> {
    let value = value.as_str().ok_or(InvalidRequest)?;
    owned_if(value, is_image_asset_id(value))
}

/// The schema's title rule (single line, no control characters, not blank), trimmed here.
fn title(value: &Value) -> Parsed<String> {
    let value = value.as_str().filter(|value| !has_control_character(value)).ok_or(InvalidRequest)?;
    let trimmed = value.trim_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
    owned_if(trimmed, !trimmed.is_empty() && utf16_len(trimmed) <= IMAGE_WORKFLOW_LIMITS.max_title_length)
}

fn integer(record: &Object, key: &str, max: i64) -> Parsed<u64> {
    let number = record.get(key).and_then(Value::as_i64).filter(|number| (1..=max).contains(number));
    number.and_then(|number| u64::try_from(number).ok()).ok_or(InvalidRequest)
}

/// `parseEmptyRequest`.
pub fn parse_empty_request(value: Option<&Value>) -> Parsed<()> {
    value.map_or(Ok(()), |value| shape(value, &[], &[]).map(|_| ()))
}

/// `parseWorkflowRequest`: the workflow id.
pub fn parse_workflow_request(value: &Value) -> Parsed<String> {
    id(shape(value, &["workflowId"], &[])?, "workflowId")
}

/// `parseCreateRequest`.
pub fn parse_create_request(value: &Value) -> Parsed<CreateWorkflowRequest> {
    let request = shape(value, &["template"], &["title"])?;
    let template = match text(request, "template")? {
        "blank" => ImageWorkflowTemplate::Blank,
        "starter" => ImageWorkflowTemplate::Starter,
        _ => return Err(InvalidRequest),
    };
    Ok(CreateWorkflowRequest { template, title: request.get("title").map(title).transpose()? })
}

/// `parseSaveRequest`.
pub fn parse_save_request(value: &Value) -> Parsed<SaveRequest> {
    let request = shape(value, &["workflowId", "baseRevision", "document"], &[])?;
    Ok(SaveRequest {
        workflow_id: id(request, "workflowId")?,
        base_revision: integer(request, "baseRevision", MAX_SAFE_INTEGER)?,
        document: request.get("document").cloned().ok_or(InvalidRequest)?,
    })
}

/// `parseMutateRequest`.
pub fn parse_mutate_request(value: &Value) -> Parsed<MutateWorkflowRequest> {
    match value.get("op").and_then(Value::as_str) {
        Some("rename") => {
            let request = shape(value, &["op", "workflowId", "title"], &[])?;
            Ok(MutateWorkflowRequest::Rename {
                workflow_id: id(request, "workflowId")?,
                title: title(request.get("title").ok_or(InvalidRequest)?)?,
            })
        }
        Some(op @ ("duplicate" | "delete")) => {
            let workflow_id = id(shape(value, &["op", "workflowId"], &[])?, "workflowId")?;
            Ok(if op == "delete" {
                MutateWorkflowRequest::Delete { workflow_id }
            } else {
                MutateWorkflowRequest::Duplicate { workflow_id }
            })
        }
        _ => Err(InvalidRequest),
    }
}

/// `parseImportRequest`. JSON holds no bytes, so `data` carries them beside the request.
pub fn parse_import_request(value: &Value, data: Option<Vec<u8>>) -> Parsed<ImportImageRequest> {
    match (value.get("source").and_then(Value::as_str), data) {
        (Some("dialog"), None) => shape(value, &["source"], &[]).map(|_| ImportImageRequest::Dialog),
        (Some("bytes"), Some(data)) => {
            let request = shape(value, &["source", "name", "mimeType"], &[])?;
            let (name, mime_type) = (text(request, "name")?, text(request, "mimeType")?);
            if utf16_len(name) > MAX_IMPORT_NAME
                || ImageMediaType::parse(mime_type).is_none()
                || data.is_empty()
                || data.len() > IMAGE_IMPORT_MAX_BYTES
            {
                return Err(InvalidRequest);
            }
            Ok(ImportImageRequest::Bytes { name: name.to_owned(), mime_type: mime_type.to_owned(), data })
        }
        _ => Err(InvalidRequest),
    }
}

/// `parseRunScope`.
pub fn parse_run_scope(value: &Value) -> Parsed<RunScope> {
    let scope = shape(value, &["kind"], &["nodeId"])?;
    match text(scope, "kind")? {
        "all" if !scope.contains_key("nodeId") => Ok(RunScope::All),
        "from-node" => Ok(RunScope::FromNode { node_id: id(scope, "nodeId")? }),
        "node-only" => Ok(RunScope::NodeOnly { node_id: id(scope, "nodeId")? }),
        _ => Err(InvalidRequest),
    }
}

/// `parsePrepareRequest`.
pub fn parse_prepare_request(value: &Value) -> Parsed<PrepareRunRequest> {
    let request = shape(value, &["workflowId", "revision", "scope"], &[])?;
    Ok(PrepareRunRequest {
        workflow_id: id(request, "workflowId")?,
        revision: integer(request, "revision", MAX_SAFE_INTEGER)?,
        scope: parse_run_scope(request.get("scope").ok_or(InvalidRequest)?)?,
    })
}

/// `parseConsentRequest`: the consent id, 16 to 64 of `[A-Za-z0-9_-]`.
pub fn parse_consent_request(value: &Value) -> Parsed<String> {
    let consent_id = text(shape(value, &["consentId"], &[])?, "consentId")?;
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-');
    owned_if(consent_id, (16..=64).contains(&consent_id.len()) && consent_id.bytes().all(allowed))
}

/// `parseRunRequest`: the run id.
pub fn parse_run_request(value: &Value) -> Parsed<String> {
    id(shape(value, &["runId"], &[])?, "runId")
}

/// `parseGetRunRequest`: a run id or a workflow id, never both.
pub fn parse_get_run_request(value: &Value) -> Parsed<GetRunRequest> {
    if value.get("runId").is_some() {
        parse_run_request(value).map(|run_id| GetRunRequest::Run { run_id })
    } else {
        parse_workflow_request(value).map(|workflow_id| GetRunRequest::Workflow { workflow_id })
    }
}

/// `parseListRunsRequest`.
pub fn parse_list_runs_request(value: &Value) -> Parsed<ListRunsRequest> {
    let request = shape(value, &["workflowId", "limit"], &[])?;
    let limit = usize::try_from(integer(request, "limit", MAX_LISTED_RUNS)?).map_err(|_| InvalidRequest)?;
    Ok(ListRunsRequest { workflow_id: id(request, "workflowId")?, limit })
}

/// `parseGalleryRequest`.
pub fn parse_gallery_request(value: Option<&Value>) -> Parsed<GalleryRequest> {
    let Some(value) = value else { return Ok(GalleryRequest::default()) };
    let request = shape(value, &[], &["workflowId"])?;
    let workflow_id = if request.is_empty() { None } else { Some(id(request, "workflowId")?) };
    Ok(GalleryRequest { workflow_id })
}

/// A save id: 36 of `[0-9a-f-]`.
fn saved_id(value: &str) -> Parsed<String> {
    owned_if(value, value.len() == 36 && value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-')))
}

/// `parseImageActionRequest`.
pub fn parse_image_action_request(value: &Value) -> Parsed<ImageActionRequest> {
    let op = value.get("op").and_then(Value::as_str).ok_or(InvalidRequest)?;
    let image = || asset_id(shape(value, &["op", "assetId"], &[])?.get("assetId").ok_or(InvalidRequest)?);
    Ok(match op {
        "view" => ImageActionRequest::View { asset_id: image()? },
        "save-as" => ImageActionRequest::SaveAs { asset_id: image()? },
        "copy" => ImageActionRequest::Copy { asset_id: image()? },
        "reveal" => ImageActionRequest::Reveal { asset_id: image()? },
        "drag" => ImageActionRequest::Drag { asset_id: image()? },
        "save-all" => {
            let ids = shape(value, &["op", "assetIds"], &[])?.get("assetIds").and_then(Value::as_array);
            let ids = ids.filter(|ids| (1..=SAVE_ALL_MAX_IMAGES).contains(&ids.len())).ok_or(InvalidRequest)?;
            ImageActionRequest::SaveAll { asset_ids: ids.iter().map(asset_id).collect::<Parsed<_>>()? }
        }
        "reveal-saved" => {
            let request = shape(value, &["op", "savedId"], &[])?;
            ImageActionRequest::RevealSaved { saved_id: saved_id(text(request, "savedId")?)? }
        }
        "reveal-folder" => {
            shape(value, &["op"], &[])?;
            ImageActionRequest::RevealFolder
        }
        _ => return Err(InvalidRequest),
    })
}
