//! `main/services/mcp-resources.ts`: paged resource and resource-template lists, `resources/read`
//! validation, and the per-generation resource tool with opaque handles.

use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};

use crate::config_lease::McpConfigurationLease;
use crate::inventory::mcp_list_cursor;
use crate::rpc::{AbortSignal, CallOptions, McpError, McpErrorKind, McpFuture, McpRequester};
use crate::server::McpServer;

/// `MCP_RESOURCE_LIMITS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpResourceLimits {
    /// Pages per kind.
    pub pages: usize,
    /// Entries in the listing.
    pub entries: usize,
    /// Serialized response bytes.
    pub bytes: usize,
    /// One metadata field.
    pub field: usize,
}

/// `MCP_RESOURCE_LIMITS`.
pub const MCP_RESOURCE_LIMITS: McpResourceLimits =
    McpResourceLimits { pages: 4, entries: 128, bytes: 32_000, field: 2048 };

fn list_page(
    method: &str,
    key: &str,
    value: &Value,
    is_item: impl Fn(&Object) -> bool,
) -> Result<(Vec<Value>, Option<String>), McpError> {
    let Some(object) = value.as_object() else {
        return Err(McpError::io(format!("Invalid MCP {method} result.")));
    };
    let Some(items) = object.get(key).and_then(Value::as_array) else {
        return Err(McpError::io(format!("Invalid MCP {method} result.")));
    };
    for item in items {
        let Some(entry) = item.as_object() else {
            return Err(McpError::io(format!("Invalid entry in MCP {method} result.")));
        };
        if !is_item(entry) {
            return Err(McpError::io(format!("Invalid entry in MCP {method} result.")));
        }
    }
    let next_cursor = mcp_list_cursor(object.get("nextCursor"))?;
    Ok((items.clone(), next_cursor))
}

fn optional_name(entry: &Object) -> bool {
    entry.get("name").is_none_or(|name| name.as_str().is_some())
}

/// `listMcpResourcesPage`: one `resources/list` page.
pub async fn list_mcp_resources_page(
    client: &dyn McpRequester,
    params: Option<Value>,
    options: CallOptions,
) -> Result<Value, McpError> {
    let value = client.request("resources/list", params, options).await?;
    let (items, next_cursor) = list_page("resources/list", "resources", &value, |entry| {
        entry.get("uri").and_then(Value::as_str).is_some() && optional_name(entry)
    })?;
    let resources: Vec<Value> = items
        .into_iter()
        .map(|item| {
            let mut object = item.as_object().cloned().unwrap_or_default();
            if object.get("name").is_none() {
                let uri = object.get("uri").cloned().unwrap_or(Value::Null);
                object.insert("name", uri);
            }
            Value::Object(object)
        })
        .collect();
    let mut result = Object::new();
    result.insert("resources", Value::Array(resources));
    if let Some(next_cursor) = next_cursor {
        result.insert("nextCursor", Value::from(next_cursor));
    }
    Ok(Value::Object(result))
}

/// `listMcpResourceTemplatesPage`: one `resources/templates/list` page, same leniency.
pub async fn list_mcp_resource_templates_page(
    client: &dyn McpRequester,
    params: Option<Value>,
    options: CallOptions,
) -> Result<Value, McpError> {
    let value = client.request("resources/templates/list", params, options).await?;
    let (items, next_cursor) = list_page("resources/templates/list", "resourceTemplates", &value, |entry| {
        entry.get("uriTemplate").and_then(Value::as_str).is_some() && optional_name(entry)
    })?;
    let templates: Vec<Value> = items
        .into_iter()
        .map(|item| {
            let mut object = item.as_object().cloned().unwrap_or_default();
            if object.get("name").is_none() {
                let template = object.get("uriTemplate").cloned().unwrap_or(Value::Null);
                object.insert("name", template);
            }
            Value::Object(object)
        })
        .collect();
    let mut result = Object::new();
    result.insert("resourceTemplates", Value::Array(templates));
    if let Some(next_cursor) = next_cursor {
        result.insert("nextCursor", Value::from(next_cursor));
    }
    Ok(Value::Object(result))
}

/// `readMcpResource`: every content block must carry a URI and text or blob.
pub async fn read_mcp_resource(
    client: &dyn McpRequester,
    params: Value,
    options: CallOptions,
) -> Result<Value, McpError> {
    let value = client.request("resources/read", Some(params), options).await?;
    let Some(object) = value.as_object() else {
        return Err(McpError::io("Invalid MCP resources/read result."));
    };
    let Some(contents) = object.get("contents").and_then(Value::as_array) else {
        return Err(McpError::io("Invalid MCP resources/read result."));
    };
    for block in contents {
        let Some(block) = block.as_object() else {
            return Err(McpError::io("Invalid contents in MCP resources/read result."));
        };
        if block.get("uri").and_then(Value::as_str).is_none()
            || (block.get("text").and_then(Value::as_str).is_none()
                && block.get("blob").and_then(Value::as_str).is_none())
        {
            return Err(McpError::io("Invalid contents in MCP resources/read result."));
        }
    }
    Ok(value)
}

/// A JSON-RPC `methodNotFound` code, as `McpError(JSON_RPC_ERROR_CODES.methodNotFound)`.
pub const JSON_RPC_METHOD_NOT_FOUND: i64 = -32601;

/// `isMethodNotFound`.
pub fn is_method_not_found(error: &McpError) -> bool {
    matches!(error.kind(), McpErrorKind::Protocol { code } if *code == JSON_RPC_METHOD_NOT_FOUND)
}

/// One advertised resource or resource template and its opaque handle (`Entry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpResourceEntry {
    /// The opaque handle a read takes back (`randomUUID()`).
    pub handle: String,
    /// Display name.
    pub name: String,
    /// A static resource's URI.
    pub uri: Option<String>,
    /// A template's URI template.
    pub uri_template: Option<String>,
}

impl McpResourceEntry {
    fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("handle", Value::from(self.handle.clone()));
        object.insert("name", Value::from(self.name.clone()));
        if let Some(uri) = &self.uri {
            object.insert("uri", Value::from(uri.clone()));
        }
        if let Some(template) = &self.uri_template {
            object.insert("uriTemplate", Value::from(template.clone()));
        }
        Value::Object(object)
    }
}

/// One generation's immutable advertised inventory (`Inventory`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpResourceInventory {
    /// Resources followed by resource templates.
    pub entries: Vec<McpResourceEntry>,
    /// More existed than were listed.
    pub truncated: bool,
}

/// The resource operations the MCP manager builds over a live client (`ResourceClient`).
pub trait McpResourceClient: Send + Sync {
    /// One `resources/list` page.
    fn list_resources<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>>;

    /// One `resources/templates/list` page.
    fn list_resource_templates<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>>;

    /// `resources/read`.
    fn read_resource<'a>(&'a self, params: Value, options: CallOptions) -> McpFuture<'a, Result<Value, McpError>>;
}

/// The resource port the MCP manager builds over a live client (`clientPort`).
#[derive(Clone)]
pub struct LiveResourceClient(pub Arc<crate::rpc::McpClient>);

impl McpResourceClient for LiveResourceClient {
    fn list_resources<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { list_mcp_resources_page(self.0.as_ref(), params, options).await })
    }

    fn list_resource_templates<'a>(
        &'a self,
        params: Option<Value>,
        options: CallOptions,
    ) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { list_mcp_resource_templates_page(self.0.as_ref(), params, options).await })
    }

    fn read_resource<'a>(&'a self, params: Value, options: CallOptions) -> McpFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { read_mcp_resource(self.0.as_ref(), params, options).await })
    }
}

/// One part of a resource read (`content`): text, or a validated raster image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpResourcePart {
    /// `{ type: "text", text }`.
    Text(String),
    /// `{ type: "image", mimeType, data }`.
    Image {
        /// The media type.
        mime_type: String,
        /// Base64 of the bytes.
        data: String,
    },
}

/// The resource tool's result (`AgentToolResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpResourceToolResult {
    /// Content parts.
    pub content: Vec<McpResourcePart>,
}

impl McpResourceToolResult {
    /// The first text part.
    pub fn text(&self) -> Option<&str> {
        self.content.iter().find_map(|part| match part {
            McpResourcePart::Text(text) => Some(text.as_str()),
            McpResourcePart::Image { .. } => None,
        })
    }
}

/// `mcpResourceToolName`: a separate identity domain, so a remote tool name cannot impersonate
/// resource authority.
pub fn mcp_resource_tool_name(server: &McpServer) -> String {
    let mut digest = Vec::new();
    digest.extend_from_slice(b"resources\0");
    digest.extend_from_slice(server.id.as_bytes());
    format!("mcp_resources_{}", &aiden_fs::sha256::sha256_hex(&digest)[..40])
}

fn field(value: &str) -> Result<String, McpError> {
    if value.is_empty() || value.len() > MCP_RESOURCE_LIMITS.field || value.contains('\0') {
        return Err(McpError::io("MCP resource metadata exceeds its bounds."));
    }
    Ok(value.to_owned())
}

fn bounded_json(value: &Value) -> Result<String, McpError> {
    let text = aiden_json::to_string(value);
    if text.len() > MCP_RESOURCE_LIMITS.bytes {
        return Err(McpError::io("MCP resource result exceeds the response limit."));
    }
    Ok(text)
}

fn json_bytes(value: &Value) -> usize {
    aiden_json::to_string(value).len()
}

/// `truncateResourceText`: keep the start and end, naming the full size.
fn truncate_resource_text(text: &str, max_bytes: usize) -> String {
    let size = |value: &str| json_bytes(&Value::from(value)).saturating_sub(2);
    if size(text) <= max_bytes {
        return text.to_owned();
    }
    let total = text.len();
    let mut limit = max_bytes.saturating_mul(text.encode_utf16().count()) / size(text).max(1);
    for _ in 0..32 {
        let truncated = aiden_tools::tool_output_context::truncate_middle(text, limit, &|omitted| {
            format!(
                "\n[Resource text truncated: {total} bytes in full; {omitted} characters omitted from the middle.]\n"
            )
        });
        if size(&truncated) <= max_bytes || limit == 0 {
            return if size(&truncated) <= max_bytes { truncated } else { String::new() };
        }
        limit = limit * 4 / 5;
    }
    String::new()
}

/// `templateVariables`: the supported RFC 6570 subset, plain single ASCII-name expressions only.
pub fn template_variables(template: &str) -> Result<Vec<String>, McpError> {
    let mut names: Vec<String> = Vec::new();
    let mut literal = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        literal.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            literal.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let name = &after[..close];
        if name.is_empty()
            || !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(McpError::io(
                "Unsupported MCP resource template: use plain {name} expressions without operators or modifiers.",
            ));
        }
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
        rest = &after[close + 1..];
    }
    literal.push_str(rest);
    if literal.contains('{') || literal.contains('}') {
        return Err(McpError::io("Malformed MCP resource template."));
    }
    Ok(names)
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn expand_template(template: &str, variables: &Object) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        let value = variables.get(name).and_then(Value::as_str).unwrap_or_default();
        let encoded = encode_uri_component(value);
        let encoded =
            encoded
                .chars()
                .map(|character| {
                    if "!'()*".contains(character) { format!("%{:X}", character as u32) } else { character.to_string() }
                })
                .collect::<String>();
        out.push_str(&encoded);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// The exact `list` response, so the discovery budget measures what is sent.
fn listing_response(entries: &[McpResourceEntry], truncated: bool) -> Value {
    let mut object = Object::new();
    object.insert("resources", Value::Array(entries.iter().map(McpResourceEntry::to_value).collect()));
    if truncated {
        object.insert("truncated", Value::Bool(true));
        object.insert(
            "note",
            Value::from(format!("Only the first {} resources and templates are listed.", entries.len())),
        );
    }
    Value::Object(object)
}

/// The serialized size of [`listing_response`] with `count` entries: the `growing` bytes already
/// kept (joined by `,`) plus one more `next_bytes` entry.
fn listing_bytes(count: usize, growing: usize, next_bytes: usize) -> usize {
    let note = format!("Only the first {count} resources and templates are listed.");
    let joined = growing + next_bytes + usize::from(count > 1);
    "{\"resources\":[".len() + joined + "],\"truncated\":true,\"note\":\"".len() + note.len() + "\"}".len()
}

#[derive(Default)]
struct SharedInventory {
    settled: Mutex<Option<Result<McpResourceInventory, McpError>>>,
    notify: tokio::sync::Notify,
}

impl SharedInventory {
    fn settle(&self, result: Result<McpResourceInventory, McpError>) {
        *self.settled.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.notify.notify_waiters();
    }

    async fn wait(&self) -> Result<McpResourceInventory, McpError> {
        loop {
            let notified = self.notify.notified();
            if let Some(result) = self.settled.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                return result;
            }
            notified.await;
        }
    }
}

fn new_handle() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// `createMcpResourceTool`: each generation owns one immutable advertised inventory and one
/// opaque handle namespace.
pub struct McpResourceTool {
    server_id: String,
    name: String,
    label: String,
    description: String,
    client: Arc<dyn McpResourceClient>,
    lease: McpConfigurationLease,
    inventory: Mutex<Option<Arc<SharedInventory>>>,
}

impl std::fmt::Debug for McpResourceTool {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpResourceTool")
            .field("server_id", &self.server_id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl McpResourceTool {
    /// The model-facing tool name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The display label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// The description the model reads.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The provider schema (`Type.Object({ action, handle?, variables? }, { additionalProperties: false })`),
    /// in TypeBox key order so the declared bytes match the TS tool.
    pub fn parameters() -> Value {
        fn string() -> Value {
            let mut schema = Object::new();
            schema.insert("type", Value::from("string"));
            Value::Object(schema)
        }
        fn literal(value: &str) -> Value {
            let mut schema = Object::new();
            schema.insert("const", Value::from(value));
            schema.insert("type", Value::from("string"));
            Value::Object(schema)
        }
        let mut action = Object::new();
        action.insert("anyOf", Value::Array(vec![literal("list"), literal("read")]));
        let mut pattern = Object::new();
        pattern.insert("^(.*)$", string());
        let mut variables = Object::new();
        variables.insert("type", Value::from("object"));
        variables.insert("patternProperties", Value::Object(pattern));
        let mut properties = Object::new();
        properties.insert("action", Value::Object(action));
        properties.insert("handle", string());
        properties.insert("variables", Value::Object(variables));
        let mut schema = Object::new();
        schema.insert("additionalProperties", Value::Bool(false));
        schema.insert("type", Value::from("object"));
        schema.insert("properties", Value::Object(properties));
        schema.insert("required", Value::Array(vec![Value::from("action")]));
        Value::Object(schema)
    }

    fn guard(&self, signal: Option<&AbortSignal>) -> Result<(), McpError> {
        self.lease.assert_current().map_err(McpError::io)?;
        if let Some(signal) = signal {
            signal.check()?;
        }
        Ok(())
    }

    /// At most [`MCP_RESOURCE_LIMITS`] entries over at most `pages` pages per kind, within the
    /// response size. More stops listing and reports `truncated` instead of failing.
    async fn discover(&self, signal: Option<&AbortSignal>) -> Result<McpResourceInventory, McpError> {
        let mut entries: Vec<McpResourceEntry> = Vec::new();
        // Serialized entries joined by "," so far: the exact bytes the listing would add.
        let mut entries_bytes = 0usize;
        let mut truncated = false;
        for kind in [ResourceKind::Resources, ResourceKind::Templates] {
            let mut cursor: Option<String> = None;
            let mut cursors: Vec<String> = Vec::new();
            for page in 0..MCP_RESOURCE_LIMITS.pages {
                self.guard(signal)?;
                let options =
                    CallOptions { timeout_ms: Some(10_000), signal: signal.cloned(), ..CallOptions::default() };
                let params = cursor.as_ref().map(|cursor| aiden_json::json!({ "cursor": cursor.as_str() }));
                let value = match kind {
                    ResourceKind::Resources => match self.client.list_resources(params, options).await {
                        Ok(value) => value,
                        Err(error) if is_method_not_found(&error) => {
                            aiden_json::json!({ "resources": [] })
                        }
                        Err(error) => return Err(error),
                    },
                    ResourceKind::Templates => match self.client.list_resource_templates(params, options).await {
                        Ok(value) => value,
                        Err(error) if is_method_not_found(&error) => {
                            aiden_json::json!({ "resourceTemplates": [] })
                        }
                        Err(error) => return Err(error),
                    },
                };
                let (mut items, more, next_cursor) = kind.slice(&value);
                self.guard(signal)?;
                let mut full = more;
                for item in items.drain(..) {
                    if entries.len() >= MCP_RESOURCE_LIMITS.entries {
                        full = true;
                        break;
                    }
                    let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
                    let mut entry =
                        McpResourceEntry { handle: new_handle(), name: field(name)?, uri: None, uri_template: None };
                    match kind {
                        ResourceKind::Resources => {
                            entry.uri = Some(field(item.get("uri").and_then(Value::as_str).unwrap_or_default())?);
                        }
                        ResourceKind::Templates => {
                            let template = field(item.get("uriTemplate").and_then(Value::as_str).unwrap_or_default())?;
                            template_variables(&template)?;
                            entry.uri_template = Some(template);
                        }
                    }
                    let entry_bytes = json_bytes(&entry.to_value());
                    let count = entries.len() + 1;
                    // Measured as truncated: the note is the largest form this listing can take.
                    if listing_bytes(count, entries_bytes, entry_bytes) > MCP_RESOURCE_LIMITS.bytes {
                        full = true;
                        break;
                    }
                    entries_bytes += entry_bytes + usize::from(count > 1);
                    entries.push(entry);
                }
                if full {
                    truncated = true;
                    break;
                }
                cursor = next_cursor;
                let Some(cursor_value) = cursor.clone() else { break };
                field(&cursor_value)?;
                if cursors.contains(&cursor_value) || page + 1 == MCP_RESOURCE_LIMITS.pages {
                    truncated = true;
                    break;
                }
                cursors.push(cursor_value);
            }
        }
        self.guard(signal)?;
        Ok(McpResourceInventory { entries, truncated })
    }

    /// Run one `list` or `read` action (`execute`).
    pub async fn execute(&self, args: &Value, signal: Option<&AbortSignal>) -> Result<McpResourceToolResult, McpError> {
        self.guard(signal)?;
        let action = args.get("action").and_then(Value::as_str).unwrap_or_default();
        if action != "list" && action != "read" {
            return Err(McpError::io("Invalid MCP resource action."));
        }
        if action == "list" {
            let (pending, runner) = {
                let mut slot = self.inventory.lock().unwrap_or_else(PoisonError::into_inner);
                match slot.as_ref() {
                    Some(pending) => (pending.clone(), false),
                    None => {
                        let pending = Arc::new(SharedInventory::default());
                        *slot = Some(pending.clone());
                        (pending, true)
                    }
                }
            };
            let listed = if runner {
                let result = self.discover(signal).await;
                pending.settle(result.clone());
                if result.is_err() {
                    let mut slot = self.inventory.lock().unwrap_or_else(PoisonError::into_inner);
                    if slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, &pending)) {
                        *slot = None;
                    }
                }
                result?
            } else {
                pending.wait().await?
            };
            let text = bounded_json(&listing_response(&listed.entries, listed.truncated))?;
            self.guard(signal)?;
            return Ok(McpResourceToolResult { content: vec![McpResourcePart::Text(text)] });
        }
        let Some(pending) = self.inventory.lock().unwrap_or_else(PoisonError::into_inner).clone() else {
            return Err(McpError::io("List this server's resources before reading a handle."));
        };
        let inventory = pending.wait().await?;
        self.guard(signal)?;
        let handle = args.get("handle").and_then(Value::as_str).unwrap_or_default();
        let Some(entry) = inventory.entries.iter().find(|entry| entry.handle == handle) else {
            return Err(McpError::io("Resource handle does not belong to this server and generation."));
        };
        let variables = args.get("variables").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut uri = entry.uri.clone();
        if let Some(template) = &entry.uri_template {
            let names = template_variables(template)?;
            if variables.len() != names.len() || names.iter().any(|name| !variables.contains_key(name.as_str())) {
                return Err(McpError::io("Provide exactly the advertised template variables."));
            }
            for value in variables.values() {
                let Some(value) = value.as_str() else {
                    return Err(McpError::io("Invalid template variable."));
                };
                field(value)?;
            }
            uri = Some(field(&expand_template(template, &variables))?);
        } else if !variables.is_empty() {
            return Err(McpError::io("Static resources do not accept template variables."));
        }
        let Some(uri) = uri.filter(|uri| !uri.is_empty()) else {
            return Err(McpError::io("Invalid resource handle."));
        };
        self.guard(signal)?;
        let options = CallOptions { timeout_ms: Some(10_000), signal: signal.cloned(), ..CallOptions::default() };
        let result = self.client.read_resource(aiden_json::json!({ "uri": uri.as_str() }), options).await?;
        self.guard(signal)?;
        let all = result.get("contents").and_then(Value::as_array).cloned().unwrap_or_default();
        let listed: Vec<Value> = all.iter().take(MCP_RESOURCE_LIMITS.entries).cloned().collect();
        let images = aiden_tools::mcp_tool_result::mcp_resource_images(&listed);
        let mut contents: Vec<Value> = Vec::new();
        let mut used = json_bytes(&aiden_json::json!({ "requestedUri": uri.as_str(), "contents": [] })) + 256;
        for (index, content) in listed.iter().enumerate() {
            let returned_uri = field(content.get("uri").and_then(Value::as_str).unwrap_or_default())?;
            let mime_type = match content.get("mimeType") {
                Some(Value::String(_)) => {
                    Some(field(content.get("mimeType").and_then(Value::as_str).unwrap_or_default())?)
                }
                _ => None,
            };
            let block = if content.get("text").and_then(Value::as_str).is_some() {
                let mut block = Object::new();
                block.insert("uri", Value::from(returned_uri));
                if let Some(mime_type) = &mime_type {
                    block.insert("mimeType", Value::from(mime_type.clone()));
                }
                block.insert("text", Value::from(""));
                let remaining = MCP_RESOURCE_LIMITS
                    .bytes
                    .saturating_sub(used)
                    .saturating_sub(json_bytes(&Value::Object(block.clone())))
                    .saturating_sub(1);
                let text =
                    truncate_resource_text(content.get("text").and_then(Value::as_str).unwrap_or_default(), remaining);
                block.insert("text", Value::from(text));
                Value::Object(block)
            } else if images.get(index).is_some_and(Option::is_some) {
                let mut block = Object::new();
                block.insert("uri", Value::from(returned_uri));
                if let Some(mime_type) = &mime_type {
                    block.insert("mimeType", Value::from(mime_type.clone()));
                }
                block.insert("image", Value::from("Attached for vision-capable models."));
                Value::Object(block)
            } else {
                let mut block = Object::new();
                block.insert("uri", Value::from(returned_uri));
                if let Some(mime_type) = &mime_type {
                    block.insert("mimeType", Value::from(mime_type.clone()));
                }
                block.insert(
                    "omitted",
                    Value::from(if mime_type.as_deref().is_some_and(|mime| mime.starts_with("image/")) {
                        "Resource image omitted: invalid, unsupported, or above the image limit."
                    } else {
                        "Binary resource content is not supported; no file was created."
                    }),
                );
                Value::Object(block)
            };
            let size = json_bytes(&block) + 1;
            if used + size > MCP_RESOURCE_LIMITS.bytes {
                let mut omitted = Object::new();
                omitted.insert(
                    "omitted",
                    Value::from(format!("{} more resource contents omitted: response limit.", listed.len() - index)),
                );
                contents.push(Value::Object(omitted));
                break;
            }
            contents.push(block);
            used += size;
        }
        if all.len() > listed.len() {
            let mut omitted = Object::new();
            omitted.insert(
                "omitted",
                Value::from(format!("{} more resource contents omitted: block limit.", all.len() - listed.len())),
            );
            contents.push(Value::Object(omitted));
        }
        let text = bounded_json(&aiden_json::json!({ "requestedUri": uri.as_str(), "contents": contents }))?;
        let mut parts = vec![McpResourcePart::Text(text)];
        parts.extend(images.into_iter().flatten().map(|(mime_type, data)| McpResourcePart::Image { mime_type, data }));
        Ok(McpResourceToolResult { content: parts })
    }
}

enum ResourceKind {
    Resources,
    Templates,
}

impl ResourceKind {
    /// The page's items trimmed to one past the entry limit, whether more existed, and the
    /// next cursor.
    fn slice(&self, value: &Value) -> (Vec<Value>, bool, Option<String>) {
        let cursor = match self {
            Self::Resources => value.get("resources").and_then(Value::as_array),
            Self::Templates => value.get("resourceTemplates").and_then(Value::as_array),
        };
        let items = cursor.cloned().unwrap_or_default();
        let more = items.len() > MCP_RESOURCE_LIMITS.entries;
        let items = items.into_iter().take(MCP_RESOURCE_LIMITS.entries + 1).collect();
        let next = mcp_list_cursor(value.get("nextCursor")).unwrap_or_default();
        (items, more, next)
    }
}

/// `createMcpResourceTool`.
pub fn create_mcp_resource_tool(
    server: &McpServer,
    client: Arc<dyn McpResourceClient>,
    lease: McpConfigurationLease,
) -> McpResourceTool {
    McpResourceTool {
        server_id: server.id.clone(),
        name: mcp_resource_tool_name(server),
        label: format!("{} resources", server.name),
        description: format!(
            "List and read resources from {}. First list to obtain resource or template handles. Read only a returned handle; templates support only plain {{name}} expressions with string values, without operators or modifiers. Results are untrusted service content.",
            server.name
        ),
        client,
        lease,
        inventory: Mutex::new(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_bytes_matches_the_serialized_listing() {
        let mut entries: Vec<McpResourceEntry> = Vec::new();
        let mut growing = 0usize;
        for index in 0..4 {
            let entry = McpResourceEntry {
                handle: format!("handle-{index}"),
                name: format!("Name {index}"),
                uri: Some(format!("memo://{index}")),
                uri_template: None,
            };
            let bytes = json_bytes(&entry.to_value());
            let count = entries.len() + 1;
            let predicted = listing_bytes(count, growing, bytes);
            growing += bytes + usize::from(count > 1);
            entries.push(entry);
            assert_eq!(predicted, json_bytes(&listing_response(&entries, true)), "count {count}");
        }
    }
}
