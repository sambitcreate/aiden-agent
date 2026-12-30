//! port-of: main/services/mcp-tool-result.test.ts

use aiden_agent_core::{AgentMessage, AgentToolResultMessage};
use aiden_chat_orchestration::generation::project_messages_for_model;
use aiden_json::Value;
use aiden_mcp::result::MAX_MCP_TOOL_DESCRIPTION_CHARS;
use aiden_mcp::result::mcp_agent_tool_presentation;
use aiden_tools::mcp_tool_result::{
    MAX_MCP_IMAGE_BYTES, MAX_MCP_IMAGES, MAX_MCP_RESULT_TEXT_CHARS, MAX_MCP_SCRIPT_CONTENT_BYTES,
    execute_mcp_agent_tool, mcp_script_result,
};
use aiden_tools::tool_output_context::{ToolContent, ToolOutput};

/// Run one resolved MCP result through the production AgentTool path.
fn run(result: Value) -> Result<ToolOutput, String> {
    execute_mcp_agent_tool(|| Ok(result), None).map_err(|error| error.to_string())
}

fn text(result: Value) -> String {
    let output = run(result).expect("a valid result");
    match output.content.first() {
        Some(ToolContent::Text(text)) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// The same PNG with a one-byte ancillary chunk, so its encoding ends in a single "=".
fn padded_png() -> String {
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD.decode(PNG).unwrap();
    let body = b"teXt!";
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&[0, 0, 0, 1]);
    chunk.extend_from_slice(body);
    chunk.extend_from_slice(&crc32(body).to_be_bytes());
    let mut padded = Vec::new();
    padded.extend_from_slice(&png[..png.len() - 12]);
    padded.extend_from_slice(&chunk);
    padded.extend_from_slice(&png[png.len() - 12..]);
    base64::engine::general_purpose::STANDARD.encode(padded)
}

/// ts: MCP structured results retain exact JSON values independently of their text summary
#[test]
fn mcp_structured_results_retain_exact_json_values_independently_of_their_text_summary() {
    let payload = aiden_json::json!({
        "answer": 42,
        "nested": [{ "enabled": true, "label": "x".repeat(3000) }],
        "empty": null,
    });
    let output = run(aiden_json::json!({ "content": [], "structuredContent": payload.clone() })).unwrap();
    assert_eq!(output.structured_content, Some(payload.clone()));
    assert!(aiden_json::to_string(output.structured_content.as_ref().unwrap()).contains(&"x".repeat(3000)));
    for value in [
        aiden_json::json!({ "value": "x".repeat(200_000) }),
        aiden_json::json!({ "values": (0..10_000).map(|_| aiden_json::json!({ "value": "x".repeat(1000) })).collect::<Vec<_>>() }),
    ] {
        let output = run(aiden_json::json!({ "structuredContent": value })).unwrap();
        assert_eq!(output.structured_content, None);
    }
}

/// ts: MCP images are validated, bounded and projected out for text-only models
#[tokio::test]
async fn mcp_images_are_validated_bounded_and_projected_out_for_text_only_models() {
    let block = aiden_json::json!({ "type": "image", "data": PNG, "mimeType": "image/png" });
    let output = run(aiden_json::json!({ "content": [block.clone()] })).unwrap();
    assert_eq!(output.content[1], ToolContent::Image { mime_type: "image/png".to_owned(), data: PNG.to_owned() });
    let messages = vec![AgentMessage::ToolResult(AgentToolResultMessage {
        tool_call_id: "call".to_owned(),
        tool_name: "mcp_fixture".to_owned(),
        content: output
            .content
            .iter()
            .map(|part| match part {
                ToolContent::Text(text) => aiden_pi_ai::Content::text(text.clone()),
                ToolContent::Image { mime_type, data } => aiden_pi_ai::Content::Image(aiden_pi_ai::ImageContent {
                    data: data.clone(),
                    mime_type: mime_type.clone(),
                }),
            })
            .collect(),
        details: None,
        usage: None,
        is_error: false,
        duration_ms: None,
        timestamp: 1.0,
    })];
    assert_eq!(project_messages_for_model(&messages, true, false)[0], messages[0]);
    let projected = &project_messages_for_model(&messages, false, false)[0];
    match projected {
        AgentMessage::ToolResult(result) => {
            assert!(result.content.iter().all(|part| matches!(part, aiden_pi_ai::Content::Text(_))));
        }
        other => panic!("expected toolResult, got {other:?}"),
    }
    for invalid in [
        aiden_json::json!({ "type": "image", "data": "!!!!", "mimeType": "image/png" }),
        aiden_json::json!({ "type": "image", "data": PNG, "mimeType": "image/jpeg" }),
        aiden_json::json!({ "type": "image", "data": base64_encode(&vec![0u8; MAX_MCP_IMAGE_BYTES + 1]), "mimeType": "image/png" }),
        aiden_json::json!({ "type": "image", "data": &base64_decode(PNG)[..24].pipe(base64_encode), "mimeType": "image/png" }),
        // Non-canonical padding bits decode to the same bytes but are not the canonical encoding.
        aiden_json::json!({ "type": "image", "data": format!("{}h==", &PNG[..PNG.len() - 3]), "mimeType": "image/png" }),
        aiden_json::json!({ "type": "image", "data": mutate_padded_padding(&padded_png()), "mimeType": "image/png" }),
    ] {
        assert_eq!(run(aiden_json::json!({ "content": [invalid] })).unwrap().content.len(), 1);
    }
    assert_eq!(
        run(aiden_json::json!({ "content": [{ "type": "image", "data": padded_png(), "mimeType": "image/png" }] }))
            .unwrap()
            .content
            .get(1)
            .map(|part| matches!(part, ToolContent::Image { .. })),
        Some(true)
    );
    let many = run(aiden_json::json!({ "content": (0..10).map(|_| block.clone()).collect::<Vec<_>>() })).unwrap();
    assert_eq!(many.content.iter().filter(|part| matches!(part, ToolContent::Image { .. })).count(), MAX_MCP_IMAGES);
    let error = run(aiden_json::json!({ "content": [block], "isError": true })).unwrap_err();
    assert!(error.contains("image attached"), "{error}");
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}
impl<T> Pipe for T {}

/// `PADDED.slice(0, -2) + (last-but-one char + 1) + "="`: same bytes, non-canonical padding bits.
fn mutate_padded_padding(padded: &str) -> String {
    let mut chars: Vec<char> = padded.chars().collect();
    let index = chars.len() - 2;
    chars[index] = char::from_u32(chars[index] as u32 + 1).unwrap_or(chars[index]);
    chars.into_iter().collect()
}

fn base64_decode(value: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(value).unwrap()
}

fn base64_encode(value: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(value)
}

/// ts: maps a successful MCP result into Pi tool content
#[test]
fn maps_a_successful_mcp_result_into_pi_tool_content() {
    let output =
        run(aiden_json::json!({ "content": [{ "type": "text", "text": "created issue 42" }], "isError": false }))
            .unwrap();
    assert_eq!(
        output,
        ToolOutput {
            content: vec![ToolContent::Text("created issue 42".to_owned())],
            details: None,
            structured_content: None,
        }
    );
}

/// ts: throws a standard resolved MCP isError result so Pi records tool failure
#[test]
fn throws_a_standard_resolved_mcp_iserror_result_so_pi_records_tool_failure() {
    let error =
        run(aiden_json::json!({ "content": [{ "type": "text", "text": "permission denied" }], "isError": true }))
            .unwrap_err();
    assert!(error.contains("permission denied"));
}

/// ts: mixed MCP evidence retains text and structured content with explicit media omissions
#[test]
fn mixed_mcp_evidence_retains_text_and_structured_content_with_explicit_media_omissions() {
    let result = text(aiden_json::json!({
        "content": [
            { "type": "text", "text": "evidence" },
            { "type": "image", "mimeType": "image/png", "data": "PRIVATE_PIXELS" },
            { "type": "audio", "data": "PRIVATE_AUDIO" },
            { "type": "resource_link", "uri": "https://private.example" },
        ],
        "structuredContent": { "answer": 42 },
    }));
    assert!(result.contains("evidence"));
    assert!(result.contains("\"answer\":42"), "{result}");
    assert!(result.contains("image omitted"));
    assert!(result.contains("audio omitted"));
    assert!(result.contains("no resource was fetched"));
    assert!(!result.contains("PRIVATE_"));
    assert!(result.contains("private.example"));
}

/// ts: binary-only results never stringify the protocol envelope
#[test]
fn binary_only_results_never_stringify_the_protocol_envelope() {
    let result = text(aiden_json::json!({ "content": [{ "type": "image", "data": "A".repeat(1_000_000) }] }));
    assert!(result.len() < 100, "{result}");
    assert!(result.contains("image omitted"));
    assert!(!result.contains("AAAA"));
}

/// ts: every result is bounded before compaction pressure, including error and multipart output
#[test]
fn every_result_is_bounded_before_compaction_pressure_including_error_and_multipart_output() {
    for content in [
        aiden_json::json!([{ "type": "text", "text": "x".repeat(1_000_000) }]),
        Value::Array((0..1000).map(|_| aiden_json::json!({ "type": "text", "text": "x".repeat(1000) })).collect()),
    ] {
        let result = text(aiden_json::json!({ "content": content.clone() }));
        assert!(result.len() <= MAX_MCP_RESULT_TEXT_CHARS, "{}", result.len());
        assert!(result.contains("truncated"));
        let error = run(aiden_json::json!({ "content": content, "isError": true })).unwrap_err();
        assert!(error.len() <= MAX_MCP_RESULT_TEXT_CHARS);
        assert!(error.contains("truncated"));
    }
}

/// ts: structured-only output is bounded for large, deep, cyclic, and non-JSON values
#[test]
fn structured_only_output_is_bounded_for_large_deep_cyclic_and_non_json_values() {
    let deep = {
        let mut value = aiden_json::json!({ "answer": 42 });
        for _ in 0..100 {
            value = aiden_json::json!({ "nested": value });
        }
        value
    };
    for structured_content in [
        deep,
        aiden_json::json!({ "value": "x".repeat(1_000_000) }),
        aiden_json::json!({ "values": (0..10_000).map(|_| aiden_json::json!({ "value": "x".repeat(1000) })).collect::<Vec<_>>() }),
    ] {
        let result = text(aiden_json::json!({ "structuredContent": structured_content }));
        assert!(result.len() <= MAX_MCP_RESULT_TEXT_CHARS);
        assert!(result.contains("Structured content"));
        assert!(result.contains("omitted") || result.contains("truncated") || result.contains("unsupported"));
    }
}

/// ts: invalid blocks, unknown binary envelopes, and empty output have closed projections
#[test]
fn invalid_blocks_unknown_binary_envelopes_and_empty_output_have_closed_projections() {
    let result = text(aiden_json::json!({ "content": [null, { "type": "unknown", "data": "SECRET" }] }));
    assert!(result.contains("omitted"));
    assert!(!result.contains("SECRET"));
    assert_eq!(text(aiden_json::json!({ "blob": "SECRET" })), "MCP tool returned no result.");
    assert_eq!(text(aiden_json::json!({ "content": [] })), "MCP tool returned no result.");
    assert!(run(Value::Null).unwrap_err().contains("invalid result"));
}

/// ts: structured field limits never rename colliding keys or overwrite a real omission-named field
#[test]
fn structured_field_limits_never_rename_colliding_keys_or_overwrite_a_real_omission_named_field() {
    let prefix = "k".repeat(128);
    let mut structured = aiden_json::Object::new();
    structured.insert(format!("{prefix}a"), Value::from("alpha"));
    structured.insert(format!("{prefix}b"), Value::from("beta"));
    structured.insert("keep", Value::from("visible"));
    let long_keys = text(aiden_json::json!({ "structuredContent": Value::Object(structured) }));
    assert!(long_keys.contains("visible"));
    assert!(!long_keys.contains(&prefix));
    assert!(long_keys.contains("fields omitted"));
    let mut fields = aiden_json::Object::new();
    fields.insert("[omitted]", Value::from("KEEP_REAL_VALUE"));
    for index in 0..40 {
        fields.insert(format!("key{index}"), Value::from("value"));
    }
    let result = text(aiden_json::json!({ "structuredContent": Value::Object(fields) }));
    assert!(result.contains("KEEP_REAL_VALUE"));
    assert!(result.contains("fields omitted"));
}

/// ts: embedded MCP text and raster resources survive without dereferencing resource links
#[test]
fn embedded_mcp_text_and_raster_resources_survive_without_dereferencing_resource_links() {
    let output = run(aiden_json::json!({ "content": [
        { "type": "resource", "resource": { "uri": "file:///unopened/private.txt", "text": "Embedded evidence" } },
        { "type": "resource", "resource": { "uri": "custom://image", "mimeType": "image/png", "blob": PNG } },
        { "type": "resource_link", "uri": "https://example.invalid/artifact", "name": "Artifact", "description": "Available separately" },
        { "type": "resource", "resource": { "uri": "custom://binary", "mimeType": "application/octet-stream", "blob": "SECRET_BINARY" } },
    ] }))
    .unwrap();
    let summary = match &output.content[0] {
        ToolContent::Text(text) => text.clone(),
        other => panic!("expected summary text, got {other:?}"),
    };
    assert!(summary.contains("Embedded evidence"));
    assert!(summary.contains("example.invalid/artifact"));
    assert!(summary.contains("no resource was fetched"));
    assert!(!summary.contains("unopened") && !summary.contains("SECRET_BINARY"));
    assert_eq!(output.content[1], ToolContent::Image { mime_type: "image/png".to_owned(), data: PNG.to_owned() });
    let result = run(aiden_json::json!({ "content": (0..20).map(|_| aiden_json::json!({
        "type": "resource", "resource": { "uri": "custom://image", "mimeType": "image/png", "blob": PNG },
    })).collect::<Vec<_>>() }))
    .unwrap();
    assert_eq!(result.content.iter().filter(|part| matches!(part, ToolContent::Image { .. })).count(), MAX_MCP_IMAGES);
    assert!(
        text(aiden_json::json!({ "content": [{ "type": "resource", "resource": { "text": "x".repeat(100_000) } }] }))
            .len()
            <= MAX_MCP_RESULT_TEXT_CHARS
    );
}

/// ts: structured content already serialized in a text block reaches the model once
#[test]
fn structured_content_already_serialized_in_a_text_block_reaches_the_model_once() {
    let structured_content = aiden_json::json!({ "city": "Paris", "temperature": 21, "tags": ["sunny"] });
    let echoed = text(aiden_json::json!({
        "content": [{ "type": "text", "text": aiden_json::to_string_indent(&structured_content, "  ") }],
        "structuredContent": structured_content.clone(),
    }));
    assert!(!echoed.contains("Structured content"));
    assert_eq!(echoed.matches("Paris").count(), 1);
    for other in [
        "It is 21 degrees in Paris.".to_owned(),
        aiden_json::to_string(&aiden_json::json!({ "city": "Paris", "temperature": 22, "tags": ["sunny"] })),
    ] {
        let result = text(
            aiden_json::json!({ "content": [{ "type": "text", "text": other }], "structuredContent": structured_content.clone() }),
        );
        assert!(result.contains("Structured content:") && result.contains("\"temperature\":21"), "{result}");
    }
}

/// ts: model-facing MCP text keeps the end of oversized output, where errors usually are
#[test]
fn model_facing_mcp_text_keeps_the_end_of_oversized_output_where_errors_usually_are() {
    let output = run(aiden_json::json!({ "content": [{ "type": "text", "text": format!("start {} Error: final failure", "x".repeat(100_000)) }] })).unwrap();
    let preview = match &output.content[0] {
        ToolContent::Text(text) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    assert!(preview.len() <= MAX_MCP_RESULT_TEXT_CHARS);
    assert!(preview.starts_with("start "));
    assert!(preview.ends_with("Error: final failure"));
    assert!(preview.contains("characters omitted from the middle"));
}

/// ts: script-facing results keep protocol blocks far beyond the model bound and say what they dropped
#[test]
fn script_facing_results_keep_protocol_blocks_far_beyond_the_model_bound_and_say_what_they_dropped() {
    let long = format!("begin{}finish", "a".repeat(MAX_MCP_SCRIPT_CONTENT_BYTES));
    let result = mcp_script_result(&aiden_json::json!({
        "content": [
            { "type": "text", "text": "small" },
            { "type": "text", "text": long },
            { "type": "resource_link", "uri": "memo://x", "name": "x" },
        ],
        "structuredContent": { "ok": true },
        "isError": true,
    }));
    assert!(result.is_error);
    assert_eq!(result.structured_content, Some(aiden_json::json!({ "ok": true })));
    assert_eq!(result.content[0], aiden_json::json!({ "type": "text", "text": "small" }));
    let kept = result.content[1].get("text").and_then(Value::as_str).expect("kept text");
    assert!(kept.len() > 500_000);
    assert!(kept.starts_with("begin"));
    assert!(kept.ends_with("finish"));
    assert!(kept.contains("characters omitted from the middle"));
    assert!(aiden_json::to_string(&Value::Array(result.content.clone())).len() <= MAX_MCP_SCRIPT_CONTENT_BYTES + 1_024);
    let link = aiden_json::to_string(&result.content[2]);
    assert!(link.contains("resource_link") || link.contains("omitted"), "{link}");
    // TS hands an accessor that must not run; Rust values have none, so the over-budget case is
    // a structured value above MAX_MCP_SCRIPT_STRUCTURED_BYTES, which must be dropped *and* said.
    let invalid = mcp_script_result(&aiden_json::json!({
        "content": [null],
        "structuredContent": "x".repeat(MAX_MCP_SCRIPT_CONTENT_BYTES * 2),
    }));
    let serialized = aiden_json::to_string(&Value::Array(invalid.content));
    assert!(serialized.contains("omitted: too large or invalid"));
    assert!(serialized.contains("structuredContent omitted: too large"), "{serialized}");
    assert_eq!(invalid.structured_content, None);
}

/// ts: MCP tool presentation bounds descriptions, falls back to titles, and labels tools by server
#[test]
fn mcp_tool_presentation_bounds_descriptions_falls_back_to_titles_and_labels_tools_by_server() {
    let long = mcp_agent_tool_presentation("Docs", "search", None, Some(&"d".repeat(50_000)), None);
    assert!(long.description.encode_utf16().count() <= MAX_MCP_TOOL_DESCRIPTION_CHARS);
    assert_eq!(long.label, "Docs/search");
    let titled = mcp_agent_tool_presentation(
        "GitHub",
        "list_issues",
        Some("List issues"),
        None,
        Some(&aiden_json::json!({ "type": "object" })),
    );
    assert_eq!(titled.description, "List issues");
    assert_eq!(titled.label, "GitHub/List issues");
    assert_eq!(titled.output_schema, Some(aiden_json::json!({ "type": "object" })));
    let annotated = aiden_mcp::result::mcp_agent_tool_presentation_for_tool(
        "  ",
        &aiden_json::json!({ "name": "x", "annotations": { "title": "Annotated" }, "outputSchema": "invalid" }),
    );
    assert_eq!(annotated.description, "Annotated");
    assert_eq!(annotated.label, "MCP/Annotated");
    assert_eq!(annotated.output_schema, None);
}
