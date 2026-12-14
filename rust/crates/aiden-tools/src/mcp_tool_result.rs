//! MCP result projection (`main/services/mcp-tool-result.ts`), the part a generation keeps:
//! bounded preview text, validated raster images, structured content, and resource links named
//! as data.

use aiden_json::bounded::{JsonCopyBounds, copy_bounded_json, utf8_size, worst_case_json_size};
use aiden_json::{Object, Value};

use crate::tool_output_context::{OutputSink, ToolContent, ToolOutput, bounded_tool_output, truncate_middle};
use crate::tool_output_store::{MAX_STORED_TOOL_OUTPUT_CHARS, ToolOutputError};

/// `MAX_MCP_RESULT_TEXT_CHARS`.
pub const MAX_MCP_RESULT_TEXT_CHARS: usize = 32_000;
/// `MAX_MCP_IMAGE_BYTES`.
pub const MAX_MCP_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// `MAX_MCP_IMAGES`.
pub const MAX_MCP_IMAGES: usize = 4;
/// `MAX_MCP_STRUCTURED_CHARS`.
pub const MAX_MCP_STRUCTURED_CHARS: usize = 128 * 1024;
/// `MAX_MCP_SCRIPT_CONTENT_BYTES`.
pub const MAX_MCP_SCRIPT_CONTENT_BYTES: usize = 2 * 1024 * 1024;
/// `MAX_MCP_SCRIPT_STRUCTURED_BYTES`.
pub const MAX_MCP_SCRIPT_STRUCTURED_BYTES: usize = 1024 * 1024;
/// `MCP_STRUCTURED_OMITTED`.
pub const MCP_STRUCTURED_OMITTED: &str = "[structuredContent omitted: too large]";
const MAX_PARTS: usize = 64;
const MAX_SCRIPT_PARTS: usize = 256;
/// The retained preview keeps every text block before the middle is cut.
pub const MCP_RETAINED_PARTS: usize = 2_048;
const OMITTED: &str = "\n[MCP result truncated; additional content omitted.]";
const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn head_chars(text: &str, units: usize) -> &str {
    let mut count = 0usize;
    for (offset, ch) in text.char_indices() {
        let next = count + ch.len_utf16();
        if next > units {
            return &text[..offset];
        }
        count = next;
    }
    text
}

fn is_record(value: &Value) -> bool {
    value.is_object()
}

fn text_field<'v>(value: &'v Value, key: &str) -> Option<&'v str> {
    value.get(key).and_then(Value::as_str)
}

/// `hasCanonicalBase64Padding(data)`.
pub fn has_canonical_base64_padding(data: &str) -> bool {
    if let Some(stripped) = data.strip_suffix("==") {
        return stripped.chars().next_back().is_some_and(|ch| "AQgw".contains(ch));
    }
    if let Some(stripped) = data.strip_suffix('=') {
        return stripped.chars().next_back().is_some_and(|ch| "AEIMQUYcgkosw048".contains(ch));
    }
    true
}

/// `validateDisplayImageDimensions(bytes, mimeType, "MCP image")` succeeds: the display-image
/// raster check (positive dimensions, complete single-frame PNG/JPEG/GIF/WebP structure, decode
/// limits), shared with displayed image artifacts rather than re-implemented here.
pub fn valid_raster_image(bytes: &[u8], mime_type: &str) -> bool {
    aiden_chats::chat_artifacts::validate_display_image_dimensions(bytes, mime_type, "MCP image").is_ok()
}

/// Validates a base64 image block emitted by a codemode script (`validateDisplayImageDimensions`).
pub fn validate_codemode_image(base64_data: &str, mime_type: &str) -> bool {
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(base64_data) else {
        return false;
    };
    aiden_chats::chat_artifacts::validate_display_image_dimensions(&bytes, mime_type, "Codemode image").is_ok()
}

fn decode_canonical_image(data: &str) -> Option<Vec<u8>> {
    if data.is_empty() || !data.len().is_multiple_of(4) || data.len() > MAX_MCP_IMAGE_BYTES.div_ceil(3) * 4 {
        return None;
    }
    if !data.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=') {
        return None;
    }
    if !has_canonical_base64_padding(data) {
        return None;
    }
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    (bytes.len() <= MAX_MCP_IMAGE_BYTES).then_some(bytes)
}

/// The `ImageContent` blocks kept for vision-capable models, keyed by their content index.
fn images_for(result: &Value) -> Vec<Option<(String, String)>> {
    let mut images = Vec::new();
    let Some(content) = result.get("content").and_then(Value::as_array) else { return images };
    for part in content.iter().take(MAX_PARTS) {
        if images.iter().filter(|image: &&Option<(String, String)>| image.is_some()).count() >= MAX_MCP_IMAGES {
            break;
        }
        let candidate = match (text_field(part, "type"), part.get("resource")) {
            (Some("image"), _) => Some((text_field(part, "data"), text_field(part, "mimeType"))),
            (Some("resource"), Some(resource)) if text_field(resource, "text").is_none() => {
                Some((text_field(resource, "blob"), text_field(resource, "mimeType")))
            }
            _ => None,
        };
        let image = candidate.and_then(|(data, mime_type)| {
            let data = data?;
            let mime_type = mime_type?;
            if !IMAGE_TYPES.contains(&mime_type) {
                return None;
            }
            let bytes = decode_canonical_image(data)?;
            valid_raster_image(&bytes, mime_type).then(|| (mime_type.to_owned(), data.to_owned()))
        });
        images.push(image);
    }
    images
}

/// `mcpResourceImages`: resource reads share the exact raster validation and output budgets.
pub fn mcp_resource_images(contents: &[Value]) -> Vec<Option<(String, String)>> {
    let blocks: Vec<Value> = contents
        .iter()
        .take(MAX_PARTS)
        .map(|resource| {
            let mut block = Object::new();
            block.insert("type", Value::from("resource"));
            block.insert("resource", resource.clone());
            Value::Object(block)
        })
        .collect();
    let mut wrapper = Object::new();
    wrapper.insert("content", Value::Array(blocks.clone()));
    let validated = images_for(&Value::Object(wrapper));
    (0..blocks.len()).map(|index| validated.get(index).cloned().flatten()).collect()
}

fn structured_content(value: Option<&Value>) -> Option<Value> {
    let value = value?;
    copy_bounded_json(
        value,
        &JsonCopyBounds {
            max_nodes: 4096,
            max_depth: 32,
            max_size: MAX_MCP_STRUCTURED_CHARS as i64,
            measure: worst_case_json_size,
        },
    )
}

fn structured_text(value: &Value) -> String {
    struct Budget {
        nodes: usize,
        remaining: i64,
        fields_omitted: bool,
    }
    fn project(entry: &Value, depth: usize, budget: &mut Budget) -> Value {
        budget.nodes += 1;
        if budget.nodes > 256 || depth > 6 || budget.remaining <= 0 {
            return Value::from("[omitted: limit]");
        }
        match entry {
            Value::String(text) => {
                let text = text.as_str();
                let limit = budget.remaining.min(2_000) as usize;
                let units = utf16_len(text);
                let head = head_chars(text, limit);
                budget.remaining -= utf16_len(head) as i64;
                if units > limit { Value::from(format!("{head}[truncated]")) } else { Value::from(head.to_owned()) }
            }
            Value::Null | Value::Bool(_) => entry.clone(),
            Value::Number(number) if number.is_finite() => entry.clone(),
            Value::Number(_) => Value::from("[invalid number]"),
            Value::Array(items) => {
                let mut output = Vec::new();
                for item in items.iter().take(32) {
                    if budget.nodes >= 256 || budget.remaining <= 0 {
                        break;
                    }
                    output.push(project(item, depth + 1, budget));
                }
                if output.len() < items.len() {
                    output.push(Value::from("[omitted: items]"));
                }
                Value::Array(output)
            }
            Value::Object(object) => {
                let mut output = Object::new();
                let mut count = 0usize;
                for (key, value) in object.iter() {
                    count += 1;
                    if count > 32 || budget.nodes >= 256 || budget.remaining <= 0 {
                        budget.fields_omitted = true;
                        break;
                    }
                    if utf16_len(key) > 128 {
                        budget.fields_omitted = true;
                        continue;
                    }
                    budget.remaining -= utf16_len(key) as i64;
                    output.insert(key.clone(), project(value, depth + 1, budget));
                }
                Value::Object(output)
            }
        }
    }
    let mut budget = Budget { nodes: 0, remaining: 8_000, fields_omitted: false };
    let projected = project(value, 0, &mut budget);
    let json = aiden_json::to_string(&projected);
    if budget.fields_omitted { format!("{json}\n[Structured fields omitted: key or field limit.]") } else { json }
}

/// `textCarriesStructured`: whether a text block already serializes `structured`.
pub fn text_carries_structured(content: Option<&Value>, structured: &Value) -> bool {
    let Some(content) = content.and_then(Value::as_array) else { return false };
    const MAX_TEXT_PARTS: usize = 64;
    const MAX_TEXT_CHARS: usize = 2_000_000;
    content.iter().take(MAX_TEXT_PARTS).any(|part| {
        if !is_record(part) || text_field(part, "type") != Some("text") {
            return false;
        }
        let Some(text) = text_field(part, "text") else { return false };
        if utf16_len(text) > MAX_TEXT_CHARS {
            return false;
        }
        let trimmed = text.trim();
        if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
            return false;
        }
        match aiden_json::parse(trimmed) {
            Ok(parsed) => json_equal(&parsed, structured, 0, &mut 0),
            Err(_) => false,
        }
    })
}

fn json_equal(left: &Value, right: &Value, depth: usize, nodes: &mut usize) -> bool {
    *nodes += 1;
    if *nodes > 20_000 || depth > 64 {
        return false;
    }
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::Number(left), Value::Number(right)) => left == right,
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| json_equal(a, b, depth + 1, nodes))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, a)| right.get(key).is_some_and(|b| json_equal(a, b, depth + 1, nodes)))
        }
        _ => false,
    }
}

fn structured_evidence(result: &Value) -> Option<String> {
    let structured = result.get("structuredContent")?;
    if text_carries_structured(result.get("content"), structured) {
        return None;
    }
    Some(format!("Structured content:\n{}", structured_text(structured)))
}

fn content_text(
    result: &Value,
    max_chars: usize,
    max_parts: usize,
    images: &[Option<(String, String)>],
) -> Result<String, ToolOutputError> {
    if !is_record(result) {
        return Err(ToolOutputError::Detail("MCP tool returned an invalid result.".to_owned()));
    }
    let mut parts: Vec<String> = Vec::new();
    let mut remaining = max_chars.saturating_sub(utf16_len(OMITTED));
    let mut truncated = false;
    let append = |text: &str, parts: &mut Vec<String>, remaining: &mut usize, truncated: &mut bool| {
        let separator = if parts.is_empty() { "" } else { "\n" };
        let limit = remaining.saturating_sub(separator.len());
        if utf16_len(text) > limit {
            *truncated = true;
        }
        if limit > 0 && !text.is_empty() {
            let part = format!("{separator}{}", head_chars(text, limit));
            *remaining -= utf16_len(&part);
            parts.push(part);
        }
    };
    if let Some(structured) = structured_evidence(result) {
        let limit = 16_000usize;
        if utf16_len(&structured) > limit {
            let head = head_chars(&structured, limit);
            append(&format!("{head}\n[Structured content truncated.]"), &mut parts, &mut remaining, &mut truncated);
        } else {
            append(&structured, &mut parts, &mut remaining, &mut truncated);
        }
    }
    if let Some(content) = result.get("content").and_then(Value::as_array) {
        for (index, part) in content.iter().take(max_parts).enumerate() {
            let image_attached = images.get(index).is_some_and(Option::is_some);
            if !is_record(part) {
                append("[Invalid MCP content block omitted.]", &mut parts, &mut remaining, &mut truncated);
            } else if text_field(part, "type") == Some("text") {
                if let Some(text) = text_field(part, "text") {
                    append(text, &mut parts, &mut remaining, &mut truncated);
                } else {
                    append("[Unsupported MCP content block omitted.]", &mut parts, &mut remaining, &mut truncated);
                }
            } else if text_field(part, "type") == Some("image") {
                let text = if image_attached {
                    "[MCP image attached for vision-capable models.]"
                } else {
                    "[MCP image omitted: invalid, unsupported, or above the image limit.]"
                };
                append(text, &mut parts, &mut remaining, &mut truncated);
            } else if text_field(part, "type") == Some("audio") {
                append(
                    "[MCP audio omitted: this tool result supports text and raster images.]",
                    &mut parts,
                    &mut remaining,
                    &mut truncated,
                );
            } else if let Some(resource) =
                part.get("resource").filter(|value| text_field(part, "type") == Some("resource") && is_record(value))
            {
                if let Some(text) = text_field(resource, "text") {
                    append(text, &mut parts, &mut remaining, &mut truncated);
                } else {
                    let text = if image_attached {
                        "[Embedded MCP resource image attached for vision-capable models.]"
                    } else {
                        "[Embedded MCP resource omitted: unsupported, invalid, or above the image limit.]"
                    };
                    append(text, &mut parts, &mut remaining, &mut truncated);
                }
            } else if text_field(part, "type") == Some("resource_link") && text_field(part, "uri").is_some() {
                let mut link = Object::new();
                for key in ["uri", "name", "description", "mimeType"] {
                    if let Some(value) = part.get(key).filter(|value| value.as_str().is_some()) {
                        link.insert(key, value.clone());
                    }
                }
                let text =
                    format!("MCP resource link (no resource was fetched): {}", structured_text(&Value::Object(link)));
                append(&text, &mut parts, &mut remaining, &mut truncated);
            } else {
                append("[Unsupported MCP content block omitted.]", &mut parts, &mut remaining, &mut truncated);
            }
            if remaining == 0 {
                truncated = true;
                break;
            }
        }
        if content.len() > max_parts {
            truncated = true;
        }
    } else if result.get("content").is_some_and(|value| !value.is_null()) {
        append("[Invalid MCP content list omitted.]", &mut parts, &mut remaining, &mut truncated);
    }
    let joined = if parts.is_empty() { "MCP tool returned no result.".to_owned() } else { parts.concat() };
    Ok(format!("{joined}{}", if truncated { OMITTED } else { "" }))
}

/// `executeMcpAgentTool(call)`: bounded text, validated images, structured content, and retained
/// recovery.
pub fn execute_mcp_agent_tool(
    call: impl FnOnce() -> Result<Value, ToolOutputError>,
    sink: Option<&OutputSink>,
) -> Result<ToolOutput, ToolOutputError> {
    project_tool_result(call()?, sink)
}

/// `executeMcpAgentTool(call)` for a call that resolves asynchronously (the live-client path): the
/// same projection, bounded text and retained recovery as [`execute_mcp_agent_tool`].
pub async fn execute_mcp_agent_tool_async(
    call: impl std::future::Future<Output = Result<Value, ToolOutputError>>,
    sink: Option<&OutputSink>,
) -> Result<ToolOutput, ToolOutputError> {
    project_tool_result(call.await?, sink)
}

/// Captured script-facing MCP result alongside the exact model-facing projection it produced.
#[derive(Debug, Clone, PartialEq)]
pub struct CapturedMcpScriptRecord {
    pub content: Option<Vec<ToolContent>>,
    pub structured_content: Option<Value>,
    pub error_text: Option<String>,
    pub result: McpScriptResult,
}

/// Shared slot populated by [`project_tool_result`] when invoked inside an active capture scope.
pub type McpScriptCaptureSlot = std::sync::Arc<std::sync::Mutex<Option<CapturedMcpScriptRecord>>>;

thread_local! {
    static ACTIVE_SCRIPT_CAPTURE: std::cell::RefCell<Option<McpScriptCaptureSlot>> = const { std::cell::RefCell::new(None) };
}

/// RAII guard binding `slot` for the current thread's poll / synchronous execution.
pub struct McpScriptCaptureGuard {
    previous: Option<McpScriptCaptureSlot>,
}

impl Drop for McpScriptCaptureGuard {
    fn drop(&mut self) {
        let previous = self.previous.take();
        ACTIVE_SCRIPT_CAPTURE.with(|cell| {
            *cell.borrow_mut() = previous;
        });
    }
}

/// Bind `slot` as the active capture slot until the returned guard is dropped.
pub fn enter_mcp_script_capture(slot: McpScriptCaptureSlot) -> McpScriptCaptureGuard {
    let previous = ACTIVE_SCRIPT_CAPTURE.with(|cell| cell.borrow_mut().replace(slot));
    McpScriptCaptureGuard { previous }
}

fn record_script_capture(record: CapturedMcpScriptRecord) {
    ACTIVE_SCRIPT_CAPTURE.with(|cell| {
        if let Some(slot) = cell.borrow().as_ref()
            && let Ok(mut guard) = slot.lock()
        {
            *guard = Some(record);
        }
    });
}

fn project_tool_result(result: Value, sink: Option<&OutputSink>) -> Result<ToolOutput, ToolOutputError> {
    let capturing = ACTIVE_SCRIPT_CAPTURE.with(|cell| cell.borrow().is_some());
    let script = capturing.then(|| mcp_script_result(&result));
    let images = images_for(&result);
    let text = content_text(&result, MAX_STORED_TOOL_OUTPUT_CHARS, MCP_RETAINED_PARTS, &images)?;
    let text = bounded_tool_output(&text, MAX_MCP_RESULT_TEXT_CHARS, sink);
    if result.get("isError") == Some(&Value::Bool(true)) {
        if let Some(script) = script {
            record_script_capture(CapturedMcpScriptRecord {
                content: None,
                structured_content: None,
                error_text: Some(text.clone()),
                result: script,
            });
        }
        return Err(ToolOutputError::Detail(text));
    }
    let structured = structured_content(result.get("structuredContent"));
    let mut content = vec![ToolContent::Text(text)];
    for image in images.into_iter().flatten() {
        content.push(ToolContent::Image { mime_type: image.0, data: image.1 });
    }
    if let Some(script) = script {
        record_script_capture(CapturedMcpScriptRecord {
            content: Some(content.clone()),
            structured_content: structured.clone(),
            error_text: None,
            result: script,
        });
    }
    Ok(ToolOutput { content, details: None, structured_content: structured })
}

/// What a codemode script receives from an MCP call: the server's result, bounded far above the
/// model's view.
#[derive(Debug, Clone, PartialEq)]
pub struct McpScriptResult {
    /// The content blocks.
    pub content: Vec<Value>,
    /// Structured content, when it fits.
    pub structured_content: Option<Value>,
    /// The server's error flag.
    pub is_error: bool,
}

/// `mcpScriptResult`: a bounded, protocol-shaped copy for scripts; omissions are explicit.
pub fn mcp_script_result(result: &Value) -> McpScriptResult {
    let mut content: Vec<Value> = Vec::new();
    let mut remaining = MAX_MCP_SCRIPT_CONTENT_BYTES as i64;
    let blocks = if is_record(result) {
        result.get("content").and_then(Value::as_array).cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    for block in blocks.iter().take(MAX_SCRIPT_PARTS) {
        let copy = if remaining > 0 {
            copy_bounded_json(
                block,
                &JsonCopyBounds { max_nodes: 4096, max_depth: 16, max_size: remaining, measure: utf8_size },
            )
        } else {
            None
        };
        match copy {
            Some(copy) if is_record(&copy) => {
                remaining -= aiden_json::to_string(&copy).len() as i64;
                content.push(copy);
            }
            _ if is_record(block)
                && text_field(block, "type") == Some("text")
                && text_field(block, "text").is_some()
                && remaining > 1024 =>
            {
                let text = text_field(block, "text").unwrap_or_default();
                let total = utf16_len(text);
                let limit = ((remaining - 256) / 3) as usize;
                let truncated = truncate_middle(text, limit, &|omitted| {
                    format!("\n[MCP text truncated: {omitted} of {total} characters omitted from the middle.]\n")
                });
                remaining -= truncated.len() as i64 + 32;
                let mut block = Object::new();
                block.insert("type", Value::from("text"));
                block.insert("text", Value::from(truncated));
                content.push(Value::Object(block));
            }
            _ => {
                let block_type = if is_record(block) {
                    text_field(block, "type")
                        .map(|value| value.chars().take(32).collect::<String>())
                        .unwrap_or_else(|| "invalid".to_owned())
                } else {
                    "invalid".to_owned()
                };
                let mut block = Object::new();
                block.insert("type", Value::from("text"));
                block.insert(
                    "text",
                    Value::from(format!("[MCP {block_type} content block omitted: too large or invalid.]")),
                );
                content.push(Value::Object(block));
            }
        }
    }
    if blocks.len() > MAX_SCRIPT_PARTS {
        let mut block = Object::new();
        block.insert("type", Value::from("text"));
        block.insert(
            "text",
            Value::from(format!("[{} MCP content blocks omitted: block limit.]", blocks.len() - MAX_SCRIPT_PARTS)),
        );
        content.push(Value::Object(block));
    }
    let raw = if is_record(result) { result.get("structuredContent") } else { None };
    let structured = raw.and_then(|raw| {
        copy_bounded_json(
            raw,
            &JsonCopyBounds {
                max_nodes: 200_000,
                max_depth: 64,
                max_size: MAX_MCP_SCRIPT_STRUCTURED_BYTES as i64,
                measure: utf8_size,
            },
        )
    });
    if raw.is_some_and(|raw| !raw.is_null()) && structured.is_none() {
        let mut block = Object::new();
        block.insert("type", Value::from("text"));
        block.insert("text", Value::from(MCP_STRUCTURED_OMITTED));
        content.push(Value::Object(block));
    }
    McpScriptResult {
        content,
        structured_content: structured,
        is_error: is_record(result) && result.get("isError") == Some(&Value::Bool(true)),
    }
}

/// `mcpSignalResult`-adjacent helper: the structured content of one result, bounded.
pub fn bounded_structured_content(value: Option<&Value>) -> Option<Value> {
    structured_content(value)
}

#[cfg(test)]
mod tests {
    use super::execute_mcp_agent_tool;
    use crate::tool_output_context::ToolContent;

    /// A canonical single-frame 1x1 GIF89a.
    const ONE_PIXEL_GIF: &str = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";

    #[test]
    fn a_single_frame_gif_is_attached_like_the_other_raster_types() {
        let result = aiden_json::json!({
            "content": [{ "type": "image", "data": ONE_PIXEL_GIF, "mimeType": "image/gif" }],
        });
        let output = execute_mcp_agent_tool(|| Ok(result), None).unwrap();
        let ToolContent::Text(text) = &output.content[0] else { panic!("text first") };
        assert_eq!(text, "[MCP image attached for vision-capable models.]");
        assert!(matches!(
            &output.content[1],
            ToolContent::Image { mime_type, data } if mime_type == "image/gif" && data == ONE_PIXEL_GIF
        ));
    }

    #[test]
    fn a_resource_field_on_a_block_that_is_not_a_resource_is_not_read() {
        let result = aiden_json::json!({
            "content": [{ "type": "note", "resource": { "uri": "file:///x", "text": "smuggled" } }],
        });
        let output = execute_mcp_agent_tool(|| Ok(result), None).unwrap();
        let ToolContent::Text(text) = &output.content[0] else { panic!("text first") };
        assert_eq!(text, "[Unsupported MCP content block omitted.]");
    }
}
