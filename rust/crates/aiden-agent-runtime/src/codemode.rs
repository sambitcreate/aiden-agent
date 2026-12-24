//! Codemode sandboxed JavaScript execution and declaration rendering (`main/services/pi-codemode.ts`,
//! `main/services/pi-runtime-tool.ts`, `@earendil-works/pi-codemode` declarations).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use aiden_agent_core::{AgentTool, AgentToolResult, CancelSignal, ToolFailure, ToolUpdates};
use aiden_json::{Object, Value, json, to_string};
use aiden_pi_ai::{Content, ImageContent, Usage, UsageCost};
use aiden_tools::mcp_tool_result::{
    CapturedMcpScriptRecord, McpScriptCaptureSlot, McpScriptResult, enter_mcp_script_capture, validate_codemode_image,
};
use aiden_tools::seam::ReplayPolicy;
use aiden_tools::tool_output_context::ToolContent;
use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::codemode_vm::{VmEvent, VmGlobal, VmResult, VmStart, VmTool, start_vm};
use crate::tool_discovery::{DiscoverySettledFuture, PiToolDiscoveryHost, create_pi_tool_discovery};

/// Maximum script length accepted by codemode (`MAX_SCRIPT_CHARS`).
pub const MAX_SCRIPT_CHARS: usize = 64_000;
/// Maximum model-facing text output characters (`MAX_RESULT_CHARS`).
pub const MAX_RESULT_CHARS: usize = 32_000;
/// Maximum nested tool calls per script (`MAX_CALLS`).
pub const MAX_CALLS: usize = 128;
/// Maximum tools exposed inside one codemode script (`MAX_CODEMODE_TOOLS`).
pub const MAX_CODEMODE_TOOLS: usize = 512;
/// Maximum rendered declaration chars (`DEFAULT_INPUT_SCHEMA_MAX_CHARS`).
pub const DEFAULT_INPUT_SCHEMA_MAX_CHARS: usize = 16_000;
const MAX_DESCRIBE_CHARS: usize = 16_000;
const MAX_OUTPUT_SCHEMA_JSON_CHARS: usize = 64_000;
const MAX_REF_EXPANSIONS: usize = 32;
const MAX_TAG_CHARS: usize = 80;
const SCRIPT_TIMEOUT_MS: u64 = 120_000;

/// Description of the `codemode` tool (shared with ambient context estimation).
pub const CODEMODE_DESCRIPTION: &str = "Run JavaScript to combine and filter available workspace and MCP tool results. No filesystem, process, or network globals. Use searchTools(query,{namespace?,limit?}) or ALL_TOOLS to find tools, describeTool(name) for arguments, describeNamespace(name) for untrusted server guidance, await tools.name(args) to call a tool, and text(value) or image(block) to show output. Calls resolve to {content, structuredContent?, isError}; check isError. All calls retain normal permissions and run sequentially. store(key,value) and load(key) keep small values for this chat run. Return values are not displayed; call text().";

/// JSON Schema for the `codemode` tool parameters.
pub fn codemode_parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "code": {
                "type": "string",
                "minLength": 1,
                "maxLength": MAX_SCRIPT_CHARS as f64,
                "description": "JavaScript with top-level await.",
            },
        },
        "required": ["code"],
    })
}

const CODEMODE_WORKSPACE_TOOLS: &[&str] =
    &["read_file", "list_dir", "glob", "grep", "write_file", "edit_file", "run_command"];

/// `isPiCodemodeCallable(tool)`.
pub fn is_pi_codemode_callable(tool: &dyn AgentTool) -> bool {
    let admission = tool.codemode();
    tool.name() != "codemode"
        && admission != Some(false)
        && (admission == Some(true) || CODEMODE_WORKSPACE_TOOLS.contains(&tool.name()))
}

/// Partitioned `(declared, deferred)` tool lists returned by [`partition_pi_codemode_tools`].
pub type PartitionedCodemodeTools = (Vec<Arc<dyn AgentTool>>, Vec<Arc<dyn AgentTool>>);

/// `partitionPiCodemodeTools(tools)` -> `(declared, deferred)`.
pub fn partition_pi_codemode_tools(tools: &[Arc<dyn AgentTool>]) -> PartitionedCodemodeTools {
    let enabled = tools.iter().any(|tool| tool.name() == "codemode");
    let mut declared = Vec::new();
    let mut deferred = Vec::new();
    for tool in tools {
        let should_defer = enabled
            && tool.codemode() == Some(true)
            && !tool.always_declared()
            && tool.discovery().is_some()
            && is_pi_codemode_callable(tool.as_ref());
        if should_defer {
            deferred.push(Arc::clone(tool));
        } else {
            declared.push(Arc::clone(tool));
        }
    }
    (declared, deferred)
}

// ---------------------------------------------------------------------------------------------
// TypeScript declaration rendering (`@earendil-works/pi-codemode/declarations.js`)
// ---------------------------------------------------------------------------------------------

/// `toCodemodeIdentifier(name)`: replaces characters invalid in a JS identifier with `_`.
pub fn to_codemode_identifier(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        let valid = if out.is_empty() {
            ch.is_ascii_alphabetic() || ch == '_' || ch == '$'
        } else {
            ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
        };
        out.push(if valid { ch } else { '_' });
    }
    if out.is_empty() { "_".to_owned() } else { out }
}

fn is_js_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn property_key(name: &str) -> String {
    if is_js_identifier(name) { name.to_owned() } else { to_string(&Value::from(name)) }
}

fn union_types(types: Vec<String>) -> String {
    let mut unique = Vec::new();
    for ty in types {
        if ty == "unknown" {
            return "unknown".to_owned();
        }
        if !unique.contains(&ty) {
            unique.push(ty);
        }
    }
    if unique.is_empty() { "never".to_owned() } else { unique.join(" | ") }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `resolveSchemaRef(ref, root)`.
pub fn resolve_schema_ref<'a>(reference: &str, root: &'a Value) -> Option<&'a Value> {
    if reference != "#" && !reference.starts_with("#/") {
        return None;
    }
    let mut current = root;
    if let Some(rest) = reference.strip_prefix("#/") {
        for segment in rest.split('/').filter(|s| !s.is_empty()) {
            let decoded = percent_decode(segment)?;
            let key = decoded.replace("~1", "/").replace("~0", "~");
            current = current.as_object()?.get(&key)?;
        }
    }
    if current.as_bool().is_some() || current.is_object() { Some(current) } else { None }
}

struct TypeCtx<'a> {
    root: &'a Value,
    resolving: HashSet<String>,
    expansions: usize,
    tags: bool,
}

const TAG_KEYWORDS: &[&str] = &[
    "minimum",
    "exclusiveMinimum",
    "maximum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minItems",
    "maxItems",
];

fn is_lower_bound(k: &str) -> bool {
    matches!(k, "minimum" | "exclusiveMinimum" | "minLength" | "minItems")
}

fn is_upper_bound(k: &str) -> bool {
    matches!(k, "maximum" | "exclusiveMaximum" | "maxLength" | "maxItems")
}

fn escape_line_terminators(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\r' => out.push_str("\\u000d"),
            '\n' => out.push_str("\\u000a"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other => out.push(other),
        }
    }
    out
}

fn constraint_tags(schema: &Value) -> String {
    let Some(prop) = schema.as_object() else {
        return String::new();
    };
    let variants = prop.get("anyOf").and_then(Value::as_array).or_else(|| prop.get("oneOf").and_then(Value::as_array));
    let non_null: Vec<&Value> = variants
        .map(|list| {
            list.iter()
                .filter(|v| v.as_object().and_then(|o| o.get("type")).and_then(Value::as_str) != Some("null"))
                .collect()
        })
        .unwrap_or_default();
    let mut branches = vec![prop.clone()];
    if non_null.len() == 1
        && let Some(branch_obj) = non_null[0].as_object()
    {
        branches.push(branch_obj.clone());
    }
    let schemas: Vec<Object> = branches
        .into_iter()
        .map(|mut obj| {
            if obj.get("exclusiveMinimum") == Some(&Value::Bool(true)) {
                if let Some(min) = obj.remove("minimum") {
                    obj.insert("exclusiveMinimum", min);
                } else {
                    obj.remove("exclusiveMinimum");
                }
            }
            if obj.get("exclusiveMaximum") == Some(&Value::Bool(true)) {
                if let Some(max) = obj.remove("maximum") {
                    obj.insert("exclusiveMaximum", max);
                } else {
                    obj.remove("exclusiveMaximum");
                }
            }
            obj
        })
        .collect();

    let mut tags = Vec::new();
    let is_int = |t: Option<&Value>| match t {
        Some(Value::String(s)) => s == "integer",
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some("integer")),
        _ => false,
    };
    if schemas.iter().any(|s| is_int(s.get("type"))) {
        tags.push("@integer".to_owned());
    }
    for &kw in TAG_KEYWORDS {
        if is_lower_bound(kw) || is_upper_bound(kw) {
            let nums: Vec<f64> = schemas.iter().filter_map(|s| s.get(kw).and_then(Value::as_f64)).collect();
            if nums.is_empty() {
                continue;
            }
            let bound = if is_lower_bound(kw) {
                nums.into_iter().fold(f64::NEG_INFINITY, f64::max)
            } else {
                nums.into_iter().fold(f64::INFINITY, f64::min)
            };
            tags.push(format!("@{kw} {}", to_string(&Value::Number(bound))));
            continue;
        }
        let mut seen = Vec::new();
        for s in &schemas {
            if let Some(v) = s.get(kw) {
                match v {
                    Value::Number(_) => {
                        let rendered = to_string(v);
                        if !seen.contains(&rendered) {
                            seen.push(rendered.clone());
                            tags.push(format!("@{kw} {rendered}"));
                        }
                    }
                    Value::String(st) => {
                        let s = st.to_string();
                        if !seen.contains(&s) {
                            seen.push(s.clone());
                            tags.push(format!("@{kw} {s}"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if schemas.iter().any(|s| s.get("uniqueItems") == Some(&Value::Bool(true))) {
        tags.push("@uniqueItems".to_owned());
    }
    if let Some(default_val) = prop.get("default")
        && !default_val.is_null()
    {
        tags.push(format!("@default {}", to_string(default_val)));
    }
    if prop.get("deprecated") == Some(&Value::Bool(true)) {
        tags.push("@deprecated".to_owned());
    }
    tags.into_iter()
        .filter(|t| t.len() <= MAX_TAG_CHARS)
        .map(|t| escape_line_terminators(&t))
        .collect::<Vec<_>>()
        .join(" ")
}

fn to_type(schema: &Value, ctx: &mut TypeCtx<'_>) -> String {
    if schema == &Value::Bool(true) {
        return "unknown".to_owned();
    }
    if schema == &Value::Bool(false) {
        return "never".to_owned();
    }
    let Some(obj) = schema.as_object() else {
        return "unknown".to_owned();
    };
    if let Some(reference) = obj.get("$ref").and_then(Value::as_str) {
        if ctx.resolving.contains(reference) || ctx.expansions >= MAX_REF_EXPANSIONS {
            return "unknown".to_owned();
        }
        let Some(target) = resolve_schema_ref(reference, ctx.root) else {
            return "unknown".to_owned();
        };
        ctx.expansions += 1;
        ctx.resolving.insert(reference.to_owned());
        let rendered = to_type(target, ctx);
        ctx.resolving.remove(reference);
        return rendered;
    }
    if let Some(const_val) = obj.get("const") {
        return to_string(const_val);
    }
    if let Some(enum_vals) = obj.get("enum").and_then(Value::as_array) {
        return union_types(enum_vals.iter().map(to_string).collect());
    }
    if let Some(variants) =
        obj.get("anyOf").and_then(Value::as_array).or_else(|| obj.get("oneOf").and_then(Value::as_array))
    {
        let rendered: Vec<String> = variants.iter().map(|v| to_type(v, ctx)).collect();
        return union_types(rendered);
    }
    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array) {
        let parts: Vec<String> = all_of.iter().map(|v| to_type(v, ctx)).filter(|p| p != "unknown").collect();
        if parts.is_empty() {
            return "unknown".to_owned();
        }
        return parts
            .into_iter()
            .map(|p| if p.contains(" | ") { format!("({p})") } else { p })
            .collect::<Vec<_>>()
            .join(" & ");
    }
    if let Some(Value::Array(type_list)) = obj.get("type") {
        let mut variants = Vec::new();
        for entry in type_list {
            let mut copy = obj.clone();
            copy.insert("type", entry.clone());
            variants.push(to_type(&Value::Object(copy), ctx));
        }
        return union_types(variants);
    }
    match obj.get("type").and_then(Value::as_str) {
        Some("string") => "string".to_owned(),
        Some("number" | "integer") => "number".to_owned(),
        Some("boolean") => "boolean".to_owned(),
        Some("null") => "null".to_owned(),
        Some("array") => array_type(obj, ctx),
        Some("object") => object_type(obj, ctx),
        None => {
            if obj.contains_key("properties")
                || obj.contains_key("additionalProperties")
                || obj.contains_key("required")
            {
                object_type(obj, ctx)
            } else if obj.contains_key("items") || obj.contains_key("prefixItems") {
                array_type(obj, ctx)
            } else {
                "unknown".to_owned()
            }
        }
        Some(_) => "unknown".to_owned(),
    }
}

fn array_type(obj: &Object, ctx: &mut TypeCtx<'_>) -> String {
    if let Some(items) = obj.get("items")
        && !items.is_array()
    {
        return format!("Array<{}>", to_type(items, ctx));
    }
    let tuple = obj.get("prefixItems").and_then(Value::as_array).or_else(|| obj.get("items").and_then(Value::as_array));
    if let Some(tuple) = tuple
        && !tuple.is_empty()
    {
        let parts: Vec<String> = tuple.iter().map(|item| to_type(item, ctx)).collect();
        return format!("[{}]", parts.join(", "));
    }
    "unknown[]".to_owned()
}

fn object_type(obj: &Object, ctx: &mut TypeCtx<'_>) -> String {
    let properties = obj.get("properties").and_then(Value::as_object);
    let required: HashSet<&str> = obj
        .get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut names: Vec<&str> = properties.map(|p| p.keys().map(String::as_str).collect()).unwrap_or_default();
    names.sort_unstable();

    let mut members = Vec::new();
    for &name in &names {
        let optional = if required.contains(name) { "" } else { "?" };
        let prop_schema = properties.and_then(|p| p.get(name)).unwrap_or(&Value::Null);
        members.push(format!("{}{optional}: {};", property_key(name), to_type(prop_schema, ctx)));
    }
    match obj.get("additionalProperties") {
        Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => members.push("[key: string]: unknown;".to_owned()),
        Some(additional) => members.push(format!("[key: string]: {};", to_type(additional, ctx))),
        None if names.is_empty() => members.push("[key: string]: unknown;".to_owned()),
        None => {}
    }
    if members.is_empty() {
        return "{}".to_owned();
    }
    let comments: Vec<Vec<String>> = names
        .iter()
        .map(|&name| {
            let prop_schema = properties.and_then(|p| p.get(name)).unwrap_or(&Value::Null);
            let desc = prop_schema
                .as_object()
                .and_then(|o| o.get("description"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let mut lines: Vec<String> = desc
                .split(['\r', '\n', '\u{2028}', '\u{2029}'])
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            if ctx.tags {
                let tags = constraint_tags(prop_schema);
                if !tags.is_empty() {
                    lines.push(tags);
                }
            }
            lines
        })
        .collect();
    if !comments.iter().any(|c| !c.is_empty()) {
        return format!("{{ {} }}", members.join(" "));
    }
    let mut lines = vec!["{".to_owned()];
    for (idx, comment) in comments.iter().enumerate() {
        for line in comment {
            lines.push(format!("  // {line}"));
        }
        lines.push(format!("  {}", members[idx].replace('\n', "\n  ")));
    }
    for member in members.iter().skip(names.len()) {
        lines.push(format!("  {member}"));
    }
    lines.push("}".to_owned());
    lines.join("\n")
}

/// `schemaToType(schema, { maxChars })`.
pub fn schema_to_type(schema: &Value, max_chars: Option<usize>) -> String {
    let mut ctx = TypeCtx { root: schema, resolving: HashSet::new(), expansions: 0, tags: true };
    let rendered = to_type(schema, &mut ctx);
    let Some(limit) = max_chars else {
        return rendered;
    };
    if rendered.len() <= limit {
        return rendered;
    }
    let mut untagged_ctx = TypeCtx { root: schema, resolving: HashSet::new(), expansions: 0, tags: false };
    let untagged = to_type(schema, &mut untagged_ctx);
    if untagged.len() <= limit { untagged } else { "unknown".to_owned() }
}

/// Declaration input for one tool in `render_declarations`.
pub struct ToolDeclarationSpec<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub input_schema: Option<&'a Value>,
    pub output_schema: Option<&'a Value>,
}

fn doc_comment(description: Option<&str>, indent: &str) -> String {
    let text = description.map(str::trim).unwrap_or("");
    if text.is_empty() {
        return String::new();
    }
    let escaped = text.replace("*/", "*\\/");
    let lines: Vec<&str> = escaped.lines().collect();
    if lines.len() == 1 {
        return format!("{indent}/** {} */\n", lines[0]);
    }
    let body = lines
        .iter()
        .map(|l| if l.is_empty() { format!("{indent} *") } else { format!("{indent} * {l}") })
        .collect::<Vec<_>>()
        .join("\n");
    format!("{indent}/**\n{body}\n{indent} */\n")
}

/// `renderToolSignature(tool)`.
pub fn render_tool_signature(tool: &ToolDeclarationSpec<'_>) -> String {
    let input = match tool.input_schema {
        None => "unknown".to_owned(),
        Some(schema) => schema_to_type(schema, Some(DEFAULT_INPUT_SCHEMA_MAX_CHARS)),
    };
    let output = match tool.output_schema {
        None => "unknown".to_owned(),
        Some(schema) => schema_to_type(schema, None),
    };
    format!("{}(args: {input}): Promise<{output}>;", to_codemode_identifier(tool.name))
}

/// `renderDeclarations({ tools })`.
pub fn render_declarations(tools: &[ToolDeclarationSpec<'_>]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let members: Vec<String> = tools
        .iter()
        .map(|tool| format!("{}  {}", doc_comment(tool.description, "  "), render_tool_signature(tool)))
        .collect();
    format!("declare const tools: {{\n{}\n}};", members.join("\n"))
}

fn content_block_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": { "enum": ["text", "image", "audio", "resource_link", "resource"] },
            "text": { "type": "string" },
            "data": { "type": "string" },
            "mimeType": { "type": "string" },
        },
        "required": ["type"],
        "additionalProperties": true,
    })
}

fn is_schema_data_keyword(k: &str) -> bool {
    matches!(k, "const" | "enum" | "default" | "examples")
}

fn is_schema_map_keyword(k: &str) -> bool {
    matches!(k, "properties" | "patternProperties" | "dependentSchemas" | "dependencies" | "$defs" | "definitions")
}

fn relocate_schema(schema: &Value, pointer: &str) -> Value {
    match schema {
        Value::Array(items) => Value::Array(items.iter().map(|i| relocate_schema(i, pointer)).collect()),
        Value::Object(map) => {
            let mut out = Object::new();
            for (key, value) in map {
                if key == "$ref"
                    && let Some(ref_str) = value.as_str()
                    && (ref_str == "#" || ref_str.starts_with("#/"))
                {
                    out.insert(key.clone(), Value::from(format!("{pointer}{}", &ref_str[1..])));
                } else if is_schema_data_keyword(key) {
                    out.insert(key.clone(), value.clone());
                } else if is_schema_map_keyword(key)
                    && let Some(submap) = value.as_object()
                {
                    let mut relocated_map = Object::new();
                    for (name, subschema) in submap {
                        relocated_map.insert(name.clone(), relocate_schema(subschema, pointer));
                    }
                    out.insert(key.clone(), Value::Object(relocated_map));
                } else {
                    out.insert(key.clone(), relocate_schema(value, pointer));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn result_schema(structured: Option<Value>) -> Value {
    json!({
        "type": "object",
        "properties": {
            "content": { "type": "array", "items": content_block_schema() },
            "structuredContent": structured.unwrap_or_else(|| json!({})),
            "isError": { "type": "boolean" },
        },
        "required": ["content", "isError"],
        "additionalProperties": true,
    })
}

/// `codemodeResultSchema(outputSchema)`: `{ content, structuredContent, isError }` with local
/// `$ref`s relocated under `#/properties/structuredContent`.
pub fn codemode_result_schema(output_schema: Option<&Value>) -> Value {
    let Some(schema) = output_schema.filter(|v| v.is_object()) else {
        return result_schema(None);
    };
    let size = to_string(schema).len();
    if size > MAX_OUTPUT_SCHEMA_JSON_CHARS {
        return result_schema(None);
    }
    let wrapped = result_schema(Some(relocate_schema(schema, "#/properties/structuredContent")));
    if schema_to_type(&wrapped, Some(DEFAULT_INPUT_SCHEMA_MAX_CHARS)) == "unknown" {
        result_schema(None)
    } else {
        wrapped
    }
}

// ---------------------------------------------------------------------------------------------
// Output layout & pending-tool detection
// ---------------------------------------------------------------------------------------------

/// One output item emitted by a codemode script (`CodemodeOutputItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodemodeOutputItem {
    Text { text: String, console: bool },
    Image { mime_type: String, data: String },
}

/// `layoutCodemodeOutput(output)`.
pub fn layout_codemode_output(output: &[CodemodeOutputItem]) -> Vec<CodemodeOutputItem> {
    let total = output.iter().filter(|item| matches!(item, CodemodeOutputItem::Text { console: false, .. })).count();
    let mut items = Vec::new();
    let mut console_lines = Vec::new();
    let mut index = 0usize;
    for item in output {
        match item {
            CodemodeOutputItem::Image { .. } => items.push(item.clone()),
            CodemodeOutputItem::Text { text, console: true } => console_lines.push(text.clone()),
            CodemodeOutputItem::Text { text, console: false } => {
                index += 1;
                let rendered = if total > 1 { format!("==> text {index}/{total} <==\n{text}") } else { text.clone() };
                items.push(CodemodeOutputItem::Text { text: rendered, console: false });
            }
        }
    }
    if !console_lines.is_empty() {
        items.push(CodemodeOutputItem::Text {
            text: format!("<console_output>\n{}\n</console_output>", console_lines.join("\n")),
            console: false,
        });
    }
    items
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let left_ok = abs == 0 || !is_ident_char(bytes[abs - 1]);
        let right_ok = abs + wlen >= bytes.len() || !is_ident_char(bytes[abs + wlen]);
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// `codemodeScriptMayNeedPendingTools(code, available)`.
pub fn codemode_script_may_need_pending_tools(code: &str, available: &HashSet<String>) -> bool {
    for kw in ["searchTools", "describeTool", "describeNamespace", "ALL_TOOLS"] {
        if contains_word(code, kw) {
            return true;
        }
    }
    let bytes = code.as_bytes();
    let mut idx = 0;
    while let Some(pos) = code[idx..].find("tools") {
        let abs = idx + pos;
        let left_ok = abs == 0 || !is_ident_char(bytes[abs - 1]);
        let after = abs + 5;
        let right_ok = after >= bytes.len() || !is_ident_char(bytes[after]);
        if left_ok && right_ok {
            let mut cursor = after;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if cursor < bytes.len() && bytes[cursor] == b'.' {
                cursor += 1;
                while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                    cursor += 1;
                }
                let name_start = cursor;
                if cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphabetic() || bytes[cursor] == b'_' || bytes[cursor] == b'$')
                {
                    cursor += 1;
                    while cursor < bytes.len() && is_ident_char(bytes[cursor]) {
                        cursor += 1;
                    }
                    let member = &code[name_start..cursor];
                    if !available.contains(member) {
                        return true;
                    }
                } else {
                    return true;
                }
            } else {
                return true;
            }
        }
        idx = abs + 1;
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Async MCP script-result capture (`captureMcpScriptResult`)
// ---------------------------------------------------------------------------------------------

struct CaptureFuture<F> {
    slot: McpScriptCaptureSlot,
    future: F,
}

impl<F: Future + Unpin> Future for CaptureFuture<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let _guard = enter_mcp_script_capture(Arc::clone(&self.slot));
        Pin::new(&mut self.future).poll(cx)
    }
}

/// Nested tool-call outcome returned by [`PiCodemodeHost::execute_tool`].
#[derive(Debug, Clone)]
pub struct CodemodeToolOutcome {
    pub result: AgentToolResult,
    pub is_error: bool,
}

fn content_matches_captured(actual: &[Content], captured: &[ToolContent]) -> bool {
    if actual.len() != captured.len() {
        return false;
    }
    actual.iter().zip(captured.iter()).all(|(a, b)| match (a, b) {
        (Content::Text(ta), ToolContent::Text(tb)) => ta.text == *tb,
        (Content::Image(ia), ToolContent::Image { mime_type, data }) => ia.mime_type == *mime_type && ia.data == *data,
        _ => false,
    })
}

/// Run one nested (codemode) tool call and return its full script-facing MCP result if no hook
/// replaced, removed, or blocked the model-facing projection.
pub async fn capture_mcp_script_result<F>(run: F) -> (CodemodeToolOutcome, Option<McpScriptResult>)
where
    F: Future<Output = CodemodeToolOutcome>,
{
    let slot: McpScriptCaptureSlot = Arc::new(Mutex::new(None));
    let outcome = CaptureFuture { slot: Arc::clone(&slot), future: Box::pin(run) }.await;
    let captured: Option<CapturedMcpScriptRecord> = slot.lock().ok().and_then(|mut g| g.take());
    let Some(captured) = captured else {
        return (outcome, None);
    };
    let unchanged = if let Some(cap_content) = &captured.content {
        !outcome.is_error
            && content_matches_captured(&outcome.result.content, cap_content)
            && outcome.result.structured_content == captured.structured_content
            && outcome.result.details.as_ref().is_none_or(Value::is_null)
    } else {
        outcome.is_error
            && outcome.result.content.len() == 1
            && outcome.result.first_text() == captured.error_text.as_deref()
            && outcome.result.structured_content.is_none()
    };
    if unchanged { (outcome, Some(captured.result)) } else { (outcome, None) }
}

// ---------------------------------------------------------------------------------------------
// Codemode tool & sandboxed Node VM runner
// ---------------------------------------------------------------------------------------------

/// Boxed future returned by [`PiCodemodeHost::execute_tool`].
pub type CodemodeExecuteFuture = Pin<Box<dyn Future<Output = CodemodeToolOutcome> + Send>>;

/// Host interface for [`create_pi_codemode_tool`].
pub trait PiCodemodeHost: Send + Sync {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>>;
    fn execute_tool(
        &self,
        parent_tool_call_id: String,
        name: String,
        args: Value,
        signal: CancelSignal,
    ) -> CodemodeExecuteFuture;
    fn settled(&self, _signal: CancelSignal) -> Option<DiscoverySettledFuture> {
        None
    }
}

struct CodemodeDiscoveryAdapter {
    host: Arc<dyn PiCodemodeHost>,
}

impl PiToolDiscoveryHost for CodemodeDiscoveryAdapter {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.host.tools()
    }

    fn is_callable(&self, tool: &dyn AgentTool) -> bool {
        is_pi_codemode_callable(tool)
    }
}

fn cap_tools(tools: Vec<Arc<dyn AgentTool>>) -> (Vec<Arc<dyn AgentTool>>, usize) {
    if tools.len() <= MAX_CODEMODE_TOOLS {
        return (tools, 0);
    }
    let total = tools.len();
    let mut host_first = Vec::with_capacity(total);
    let mut discovered = Vec::new();
    for tool in tools {
        if tool.discovery().is_some() {
            discovered.push(tool);
        } else {
            host_first.push(tool);
        }
    }
    host_first.extend(discovered);
    host_first.truncate(MAX_CODEMODE_TOOLS);
    (host_first, total - MAX_CODEMODE_TOOLS)
}

fn add_usage(current: Option<Usage>, next: &Usage) -> Usage {
    match current {
        None => next.clone(),
        Some(cur) => Usage {
            input: cur.input + next.input,
            output: cur.output + next.output,
            cache_read: cur.cache_read + next.cache_read,
            cache_write: cur.cache_write + next.cache_write,
            cache_write_1h: match (cur.cache_write_1h, next.cache_write_1h) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
            },
            reasoning: match (cur.reasoning, next.reasoning) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
            },
            image_output: None,
            total_tokens: cur.total_tokens + next.total_tokens,
            cost: UsageCost {
                input: cur.cost.input + next.cost.input,
                output: cur.cost.output + next.cost.output,
                cache_read: cur.cost.cache_read + next.cost.cache_read,
                cache_write: cur.cost.cache_write + next.cost.cache_write,
                total: cur.cost.total + next.cost.total,
                total_from_provider: None,
            },
        },
    }
}

fn slice_utf16(s: &str, max_units: usize) -> &str {
    let mut units = 0;
    for (byte_idx, ch) in s.char_indices() {
        let next = units + ch.len_utf16();
        if next > max_units {
            return &s[..byte_idx];
        }
        units = next;
    }
    s
}

struct CodemodeAgentTool {
    host: Arc<dyn PiCodemodeHost>,
    store: Arc<Mutex<HashMap<String, Value>>>,
    parameters: Value,
}

/// What one script run produced (`CodemodeResult` plus the tool's own usage/terminate tally).
struct ScriptOutcome {
    ok: bool,
    output: Vec<CodemodeOutputItem>,
    /// `result.calls`: one `{ name, status, durationMs }` record per tool call.
    calls: Vec<Value>,
    store_set: Object,
    store_delete: Vec<String>,
    error_kind: String,
    error_message: String,
    usage: Option<Usage>,
    terminate: bool,
}

/// The VM's `done` message: `(ok, value or error JSON, store writes JSON)`.
type VmDone = (bool, Option<String>, Option<String>);

/// A nested call's answer on its way back to the VM.
struct HostReply {
    id: u64,
    ok: bool,
    payload: Option<String>,
}

/// One tool call's record (`{ name, status, durationMs }`), "cancelled" until it settles.
struct CallRecord {
    name: String,
    status: &'static str,
    started: tokio::time::Instant,
    duration_ms: Option<f64>,
}

/// `BridgeError`: a payload from the prelude that does not decode.
fn bridge_broken(what: &str) -> (String, String) {
    (
        "sandbox".to_owned(),
        format!("Sandbox bridge broken: {what}. The script may have modified built-ins such as a prototype's toJSON."),
    )
}

/// `parseStoreWrites(json)`.
fn parse_store_writes(json: &str) -> Result<(Object, Vec<String>), (String, String)> {
    let entries = aiden_json::parse(json).map_err(|_| bridge_broken("store writes is not valid JSON"))?;
    let entries = entries.as_array().ok_or_else(|| bridge_broken("store writes are not an array"))?;
    let mut set = Object::new();
    let mut delete = Vec::new();
    for entry in entries {
        let Some(pair) = entry.as_array() else { return Err(bridge_broken("store writes contain a malformed entry")) };
        let Some(key) = pair.first().and_then(Value::as_str) else {
            return Err(bridge_broken("store writes contain a malformed entry"));
        };
        match pair.get(1) {
            None if pair.len() == 1 => delete.push(key.to_owned()),
            Some(Value::String(value)) if pair.len() == 2 => {
                let parsed = aiden_json::parse(value.as_str()).map_err(|_| {
                    bridge_broken(&format!("store value for {} is not valid JSON", to_string(&Value::from(key))))
                })?;
                set.insert(key.to_owned(), parsed);
            }
            _ => return Err(bridge_broken("store writes contain a malformed entry")),
        }
    }
    Ok((set, delete))
}

/// `parseScriptError(json)`: the script's failure message.
fn parse_script_error(json: &str) -> Result<String, (String, String)> {
    let parsed = aiden_json::parse(json).map_err(|_| bridge_broken("script error is not valid JSON"))?;
    let object = parsed.as_object().ok_or_else(|| bridge_broken("script error is not an object"))?;
    let message =
        object.get("message").and_then(Value::as_str).ok_or_else(|| bridge_broken("script error is malformed"))?;
    Ok(message.to_owned())
}

/// The model-facing projection of a nested call (`{ content, structuredContent?, isError }`).
pub fn project_nested(outcome: CodemodeToolOutcome, script: Option<McpScriptResult>) -> Value {
    let mut projected = Object::new();
    if let Some(script) = script {
        projected.insert("content", Value::Array(script.content));
        if let Some(structured) = script.structured_content {
            projected.insert("structuredContent", structured);
        }
        projected.insert("isError", Value::Bool(script.is_error));
        return Value::Object(projected);
    }
    let content: Vec<Value> = outcome
        .result
        .content
        .iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(json!({ "type": "text", "text": text.text.as_str() })),
            Content::Image(image) => {
                Some(json!({ "type": "image", "mimeType": image.mime_type.as_str(), "data": image.data.as_str() }))
            }
            _ => None,
        })
        .collect();
    projected.insert("content", Value::Array(content));
    if let Some(structured) = outcome.result.structured_content {
        projected.insert("structuredContent", structured);
    }
    projected.insert("isError", Value::Bool(outcome.is_error));
    Value::Object(projected)
}

impl CodemodeAgentTool {
    /// `sandbox.execute(code, { signal, store })` followed by `Promise.allSettled(pending)`: runs the
    /// script in its own embedded QuickJS VM, answers its calls, and returns only after every
    /// nested host effect has settled (VM completion cancels unawaited calls first).
    async fn run_script(
        &self,
        parent_tool_call_id: &str,
        start: VmStart,
        callable: &[Arc<dyn AgentTool>],
        result_schemas: &[Value],
        discovery: &crate::tool_discovery::PiToolDiscovery,
        signal: &CancelSignal,
    ) -> ScriptOutcome {
        let mut output: Vec<CodemodeOutputItem> = Vec::new();
        let mut records: Vec<CallRecord> = Vec::new();
        let usage: Arc<Mutex<Option<Usage>>> = Arc::new(Mutex::new(None));
        let terminate = Arc::new(AtomicBool::new(false));
        let nested_cancel = CancelSignal::new();
        let mut nested: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let (events_tx, mut events) = mpsc::unbounded_channel::<VmEvent>();
        let (reply_tx, mut replies) = mpsc::unbounded_channel::<HostReply>();
        let mut tool_calls = 0usize;

        let finished: Result<VmDone, (String, String)> = match start_vm(start, events_tx) {
            Err(error) => Err(("sandbox".to_owned(), error)),
            Ok(mut vm) => {
                // id -> index into `records` for tool calls, `None` for globals.
                let mut pending: HashMap<u64, Option<usize>> = HashMap::new();
                let deadline = tokio::time::sleep(Duration::from_millis(SCRIPT_TIMEOUT_MS));
                tokio::pin!(deadline);
                let result = loop {
                    let event = tokio::select! {
                        biased;
                        () = signal.cancelled() => break Err(("aborted".to_owned(), "This operation was aborted".to_owned())),
                        () = &mut deadline => {
                            break Err(("timeout".to_owned(), format!("Execution timed out after {SCRIPT_TIMEOUT_MS} ms")));
                        }
                        Some(reply) = replies.recv() => {
                            if let Some(slot) = pending.remove(&reply.id) {
                                if let Some(index) = slot && let Some(record) = records.get_mut(index) {
                                    record.status = if reply.ok { "ok" } else { "error" };
                                    record.duration_ms = Some(record.started.elapsed().as_secs_f64() * 1000.0);
                                }
                                drop(vm.results.send(VmResult { id: reply.id, ok: reply.ok, payload: reply.payload }));
                            }
                            continue;
                        }
                        event = events.recv() => event,
                    };
                    let Some(event) = event else {
                        break Err(("sandbox".to_owned(), "Sandbox host failed: the VM exited".to_owned()));
                    };
                    match event {
                        VmEvent::Output(item) => output.push(item),
                        VmEvent::Crash(message) => break Err(("sandbox".to_owned(), message)),
                        VmEvent::Done { ok, payload, writes } => break Ok((ok, payload, writes)),
                        VmEvent::Call { id, tool, name, args } => {
                            if pending.contains_key(&id) {
                                break Err(bridge_broken(&format!("duplicate call id {id}")));
                            }
                            let args = match args.as_deref().map(aiden_json::parse) {
                                None => Value::Null,
                                Some(Ok(value)) => value,
                                Some(Err(_)) => break Err(bridge_broken("call arguments is not valid JSON")),
                            };
                            if !tool {
                                pending.insert(id, None);
                                let answer = match name.as_str() {
                                    "searchTools" => match args.as_array() {
                                        Some(list) => discovery.search_tools(
                                            &list.first().cloned().unwrap_or(Value::Null),
                                            &list.get(1).cloned().unwrap_or_else(|| json!({})),
                                        ),
                                        None => Err("searchTools expects a query and optional settings.".to_owned()),
                                    },
                                    "describeNamespace" => discovery.describe_namespace(&args),
                                    "describeTool" => describe_tool(&args, callable, result_schemas).map(Value::from),
                                    other => Err(format!("Unknown global \"{other}\"")),
                                };
                                let reply = match answer {
                                    Ok(Value::Null) => HostReply { id, ok: true, payload: None },
                                    Ok(value) => HostReply { id, ok: true, payload: Some(to_string(&value)) },
                                    Err(message) => HostReply { id, ok: false, payload: Some(message) },
                                };
                                drop(reply_tx.send(reply));
                                continue;
                            }
                            records.push(CallRecord {
                                name: name.clone(),
                                status: "cancelled",
                                started: tokio::time::Instant::now(),
                                duration_ms: None,
                            });
                            pending.insert(id, Some(records.len() - 1));
                            if !callable.iter().any(|candidate| candidate.name() == name) {
                                drop(reply_tx.send(HostReply {
                                    id,
                                    ok: false,
                                    payload: Some(format!("Unknown tool \"{name}\"")),
                                }));
                                continue;
                            }
                            tool_calls += 1;
                            if tool_calls > MAX_CALLS {
                                drop(reply_tx.send(HostReply {
                                    id,
                                    ok: false,
                                    payload: Some("Codemode is limited to 128 tool calls per script.".to_owned()),
                                }));
                                continue;
                            }
                            let host = Arc::clone(&self.host);
                            let parent = parent_tool_call_id.to_owned();
                            let call_signal = nested_cancel.clone();
                            let reply_tx = reply_tx.clone();
                            let usage = Arc::clone(&usage);
                            let terminate = Arc::clone(&terminate);
                            nested.push(tokio::spawn(async move {
                                if call_signal.is_cancelled() {
                                    drop(reply_tx.send(HostReply {
                                        id,
                                        ok: false,
                                        payload: Some("This operation was aborted".to_owned()),
                                    }));
                                    return;
                                }
                                // MCP tools hand scripts their full (bounded) result; only the codemode
                                // output the script produces is capped for the model.
                                let (outcome, script) =
                                    capture_mcp_script_result(host.execute_tool(parent, name, args, call_signal)).await;
                                if let Some(next) = &outcome.result.usage
                                    && let Ok(mut total) = usage.lock()
                                {
                                    *total = Some(add_usage(total.take(), next));
                                }
                                if outcome.result.terminate == Some(true) {
                                    terminate.store(true, Ordering::SeqCst);
                                }
                                let value = project_nested(outcome, script);
                                drop(reply_tx.send(HostReply { id, ok: true, payload: Some(to_string(&value)) }));
                            }));
                        }
                    }
                };
                // `finish()`: abort pending calls, stop the VM, then wait for its thread.
                nested_cancel.cancel();
                vm.stop();
                let thread = vm.thread.take();
                drop(vm);
                if let Some(thread) = thread {
                    drop(tokio::task::spawn_blocking(move || thread.join()).await);
                }
                result
            }
        };
        // VM completion cancels unawaited calls. Do not return until their host effects have
        // settled and cancellation has reached durable finalizers.
        nested_cancel.cancel();
        for handle in nested {
            drop(handle.await);
        }
        let calls: Vec<Value> = records
            .iter()
            .map(|record| {
                json!({
                    "name": record.name.as_str(),
                    "status": record.status,
                    "durationMs": record.duration_ms.unwrap_or_else(|| record.started.elapsed().as_secs_f64() * 1000.0),
                })
            })
            .collect();
        let usage = usage.lock().ok().and_then(|mut total| total.take());
        let terminate = terminate.load(Ordering::SeqCst);
        let decoded = finished.and_then(|(ok, payload, writes)| {
            if ok {
                let (set, delete) = parse_store_writes(writes.as_deref().unwrap_or("[]"))?;
                Ok((set, delete))
            } else {
                Err(("script".to_owned(), parse_script_error(payload.as_deref().unwrap_or(""))?))
            }
        });
        match decoded {
            Ok((store_set, store_delete)) => ScriptOutcome {
                ok: true,
                output,
                calls,
                store_set,
                store_delete,
                error_kind: String::new(),
                error_message: String::new(),
                usage,
                terminate,
            },
            Err((error_kind, error_message)) => ScriptOutcome {
                ok: false,
                output,
                calls,
                store_set: Object::new(),
                store_delete: Vec::new(),
                error_kind,
                error_message,
                usage,
                terminate,
            },
        }
    }
}

#[async_trait]
impl AgentTool for CodemodeAgentTool {
    fn name(&self) -> &str {
        "codemode"
    }

    fn label(&self) -> &str {
        "Codemode"
    }

    fn description(&self) -> &str {
        CODEMODE_DESCRIPTION
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn replay(&self) -> Option<ReplayPolicy> {
        Some(ReplayPolicy::Never)
    }

    async fn execute(
        &self,
        parent_tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        if signal.is_cancelled() {
            return Err(ToolFailure("The operation was aborted.".to_owned()));
        }
        let code = arguments
            .get("code")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolFailure("Codemode requires a script of at most 64,000 characters.".to_owned()))?;
        if code.trim().is_empty() || code.encode_utf16().count() > MAX_SCRIPT_CHARS {
            return Err(ToolFailure("Codemode requires a script of at most 64,000 characters.".to_owned()));
        }

        let discovery = create_pi_tool_discovery(Arc::new(CodemodeDiscoveryAdapter { host: Arc::clone(&self.host) }));

        let mut callable: Vec<Arc<dyn AgentTool>> =
            self.host.tools().into_iter().filter(|t| is_pi_codemode_callable(t.as_ref())).collect();
        let available_names: HashSet<String> = callable.iter().map(|t| t.name().to_owned()).collect();
        if codemode_script_may_need_pending_tools(code, &available_names)
            && let Some(settled) = self.host.settled(signal.clone())
        {
            settled.await.map_err(ToolFailure)?;
            callable = self.host.tools().into_iter().filter(|t| is_pi_codemode_callable(t.as_ref())).collect();
        }
        if signal.is_cancelled() {
            return Err(ToolFailure("The operation was aborted.".to_owned()));
        }

        let (callable, omitted_tools) = cap_tools(callable);
        let result_schemas: Vec<Value> =
            callable.iter().map(|tool| codemode_result_schema(tool.output_schema())).collect();

        let store_snapshot: Vec<(String, String)> = {
            let guard = self.store.lock().map_err(|_| ToolFailure("Store lock poisoned.".to_owned()))?;
            guard.iter().map(|(key, value)| (key.clone(), to_string(value))).collect()
        };
        let start = VmStart {
            code: code.to_owned(),
            tools: callable
                .iter()
                .map(|tool| VmTool {
                    name: tool.name().to_owned(),
                    js_name: to_codemode_identifier(tool.name()),
                    description: slice_utf16(tool.description(), 1024).to_owned(),
                })
                .collect(),
            globals: vec![
                VmGlobal { name: "searchTools".to_owned(), spread: true },
                VmGlobal { name: "describeNamespace".to_owned(), spread: false },
                VmGlobal { name: "describeTool".to_owned(), spread: false },
            ],
            store: store_snapshot,
            memory_limit_bytes: None,
        };
        let done = self.run_script(parent_tool_call_id, start, &callable, &result_schemas, &discovery, &signal).await;
        let mut content: Vec<Content> = Vec::new();
        let mut remaining = MAX_RESULT_CHARS;
        let mut image_bytes = 0usize;
        let mut image_count = 0usize;
        let mut invalid_image = false;
        let mut limit_noticed = false;
        let mut text_truncated = false;

        for item in layout_codemode_output(&done.output) {
            match item {
                CodemodeOutputItem::Image { mime_type, data } => {
                    image_bytes += data.len();
                    image_count += 1;
                    if image_count <= 4 && image_bytes <= 8 * 1024 * 1024 {
                        if validate_codemode_image(&data, &mime_type) {
                            content.push(Content::Image(ImageContent { data, mime_type }));
                        } else {
                            invalid_image = true;
                            content.push(Content::text("Codemode image omitted: malformed or oversized raster data."));
                        }
                    } else if !limit_noticed {
                        limit_noticed = true;
                        content.push(Content::text("Additional codemode images omitted: output limit."));
                    }
                }
                CodemodeOutputItem::Text { text, .. } => {
                    let sliced = slice_utf16(&text, remaining);
                    let sliced_units = sliced.encode_utf16().count();
                    let full_units = text.encode_utf16().count();
                    if remaining > 0 {
                        content.push(Content::text(sliced));
                    }
                    remaining = remaining.saturating_sub(sliced_units);
                    if sliced_units < full_units && !text_truncated {
                        text_truncated = true;
                        content.push(Content::text("[Codemode text output truncated.]"));
                    }
                }
            }
        }

        if done.ok {
            if let Ok(mut guard) = self.store.lock() {
                for key in done.store_delete {
                    guard.remove(&key);
                }
                for (key, value) in done.store_set {
                    guard.insert(key, value);
                }
            }
        } else {
            content.push(Content::text(format!(
                "Codemode {}: {}",
                done.error_kind,
                slice_utf16(&done.error_message, 2000)
            )));
        }

        if content.is_empty() {
            content.push(Content::text("Script completed without output. Use text(value) to show a result."));
        }
        if omitted_tools > 0 {
            content.push(Content::text(format!(
                "[Codemode: {omitted_tools} tools omitted above the {MAX_CODEMODE_TOOLS}-tool limit; disable unused MCP servers to reach them.]"
            )));
        }

        let mut details = Object::new();
        details.insert("calls", Value::Array(done.calls));
        if omitted_tools > 0 {
            details.insert("omittedTools", Value::from(omitted_tools as f64));
        }

        let usage = done.usage;
        let terminate = if done.terminate { Some(true) } else { None };
        Ok(AgentToolResult {
            content,
            details: Some(Value::Object(details)),
            structured_content: None,
            usage,
            terminate,
            is_error: Some(!done.ok || invalid_image),
        })
    }
}

fn describe_tool(args: &Value, tools: &[Arc<dyn AgentTool>], result_schemas: &[Value]) -> Result<String, String> {
    let Some(name) = args.as_str() else {
        return Err("describeTool expects a tool name.".to_owned());
    };
    let mut found_idx = tools.iter().position(|t| t.name() == name);
    if found_idx.is_none() {
        let ident = to_codemode_identifier(name);
        let matches: Vec<usize> = tools
            .iter()
            .enumerate()
            .filter(|(_, t)| to_codemode_identifier(t.name()) == ident)
            .map(|(i, _)| i)
            .collect();
        if matches.len() > 1 {
            return Err("Ambiguous tool identifier; pass the exact name from ALL_TOOLS.".to_owned());
        }
        found_idx = matches.first().copied();
    }
    let Some(idx) = found_idx else {
        return Err("Unknown tool; find an available name in ALL_TOOLS.".to_owned());
    };
    let tool = &tools[idx];
    let desc = slice_utf16(tool.description(), 1024);
    let full = render_declarations(&[ToolDeclarationSpec {
        name: tool.name(),
        description: Some(desc),
        input_schema: Some(tool.parameters()),
        output_schema: Some(&result_schemas[idx]),
    }]);
    if full.len() <= MAX_DESCRIBE_CHARS {
        return Ok(full);
    }
    let fallback_out = result_schema(None);
    let lean = render_declarations(&[ToolDeclarationSpec {
        name: tool.name(),
        description: Some(desc),
        input_schema: Some(tool.parameters()),
        output_schema: Some(&fallback_out),
    }]);
    if lean.len() <= MAX_DESCRIBE_CHARS {
        return Ok(lean);
    }
    let bare = render_declarations(&[ToolDeclarationSpec {
        name: tool.name(),
        description: Some(desc),
        input_schema: None,
        output_schema: Some(&fallback_out),
    }]);
    Ok(slice_utf16(&bare, MAX_DESCRIBE_CHARS).to_owned())
}

/// `createPiCodemodeTool(host)`.
pub fn create_pi_codemode_tool(host: Arc<dyn PiCodemodeHost>) -> Arc<dyn AgentTool> {
    Arc::new(CodemodeAgentTool { host, store: Arc::new(Mutex::new(HashMap::new())), parameters: codemode_parameters() })
}
