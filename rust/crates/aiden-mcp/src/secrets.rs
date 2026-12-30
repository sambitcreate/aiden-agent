//! `renderer/shared/mcp-field-secrets.ts` + `main/services/mcp-field-secrets-core.ts`: custom MCP
//! servers' env/header values and a custom server's pre-registered OAuth client secret live in the
//! encrypted secrets store, never in the portable `config.json`, which keeps an opaque marker.

use std::collections::BTreeMap;

use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};
use regex::Regex;

use crate::server::{McpServer, McpTransport};

/// `MCP_FIELD_SECRET_PREFIX`.
pub const MCP_FIELD_SECRET_PREFIX: &str = "aiden-secret:v1:";

/// `MCP_FIELD_SECRET_LIMITS`.
pub struct McpFieldSecretLimits {
    /// Stored entries per server.
    pub entries: usize,
    /// Value characters.
    pub value_chars: usize,
    /// Name characters.
    pub name_chars: usize,
}

/// `MCP_FIELD_SECRET_LIMITS`.
pub const MCP_FIELD_SECRET_LIMITS: McpFieldSecretLimits =
    McpFieldSecretLimits { entries: 64, value_chars: 16_384, name_chars: 256 };

/// `isMcpFieldSecretMarker`.
pub fn is_mcp_field_secret_marker(value: &str) -> bool {
    Regex::new(r"^aiden-secret:v1:[a-f0-9]{32}$").is_ok_and(|pattern| pattern.is_match(value))
}

/// One stored value and the field it was saved for (`env:NAME` or `headers:NAME`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpFieldSecretEntry {
    /// Field key (`env:NAME`, `headers:NAME`, `oauth:client_secret`).
    pub field: String,
    /// The value.
    pub value: String,
}

/// One server's stored values, grouped by where they may be sent (`McpFieldSecretRecord`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpFieldSecretRecord {
    /// Destination digest → marker → entry.
    pub bindings: BTreeMap<String, BTreeMap<String, McpFieldSecretEntry>>,
}

/// `FieldKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// Environment variables.
    Env,
    /// HTTP headers.
    Headers,
    /// The pre-registered OAuth client secret.
    Oauth,
}

const KINDS: [FieldKind; 3] = [FieldKind::Env, FieldKind::Headers, FieldKind::Oauth];
const OAUTH_CLIENT_SECRET: &str = "client_secret";

fn fields_of(server: &McpServer, kind: FieldKind) -> BTreeMap<String, String> {
    match kind {
        FieldKind::Env => server.env.clone(),
        FieldKind::Headers => server.headers.clone(),
        FieldKind::Oauth => server
            .oauth_client_secret
            .as_ref()
            .map(|secret| BTreeMap::from([(OAUTH_CLIENT_SECRET.to_owned(), secret.clone())]))
            .unwrap_or_default(),
    }
}

fn set_fields(server: &mut McpServer, kind: FieldKind, fields: BTreeMap<String, String>) {
    match kind {
        FieldKind::Env => server.env = fields,
        FieldKind::Headers => server.headers = fields,
        FieldKind::Oauth => server.oauth_client_secret = fields.get(OAUTH_CLIENT_SECRET).cloned(),
    }
}

/// `mcpFieldSecretId`: secrets-store id holding one server's env/header values.
pub fn mcp_field_secret_id(server_id: &str) -> String {
    format!("mcp-fields:{server_id}")
}

fn field_label(kind: FieldKind, name: &str) -> String {
    match kind {
        FieldKind::Oauth => "OAuth client secret".to_owned(),
        FieldKind::Env => format!("environment variable “{name}”"),
        FieldKind::Headers => format!("header “{name}”"),
    }
}

fn field_key(kind: FieldKind, name: &str) -> String {
    let prefix = match kind {
        FieldKind::Env => "env",
        FieldKind::Headers => "headers",
        FieldKind::Oauth => "oauth",
    };
    format!("{prefix}:{name}")
}

/// True when config still holds an env, header or client-secret value in plain text.
pub fn has_plaintext_mcp_fields(server: &McpServer) -> bool {
    KINDS.iter().any(|kind| fields_of(server, *kind).values().any(|value| !is_mcp_field_secret_marker(value)))
}

/// Every marker the server references.
pub fn mcp_field_secret_markers(server: &McpServer) -> Vec<String> {
    KINDS
        .iter()
        .flat_map(|kind| fields_of(server, *kind).into_values())
        .filter(|value| is_mcp_field_secret_marker(value))
        .collect()
}

/// `newMcpFieldSecretMarker`.
pub fn new_mcp_field_secret_marker(random: impl FnOnce() -> String) -> Result<String, String> {
    let marker = format!("{MCP_FIELD_SECRET_PREFIX}{}", random());
    if !is_mcp_field_secret_marker(&marker) {
        return Err("Invalid MCP secret marker.".to_owned());
    }
    Ok(marker)
}

/// `McpFieldSecretPlan`.
#[derive(Debug, Clone, Default)]
pub struct McpFieldSecretPlan {
    /// The record to store in `config.json`: every value is a marker.
    pub server: McpServer,
    /// New marker → value entries to add to the server's secret record.
    pub added: BTreeMap<String, McpFieldSecretEntry>,
    /// Markers kept from the submitted record; they must already be stored.
    pub kept: Vec<KeptMarker>,
}

/// One marker kept from the submitted record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptMarker {
    /// The marker.
    pub marker: String,
    /// Field key.
    pub field: String,
    /// Human field label.
    pub label: String,
}

/// Replace every plain-text env/header value with a marker (`planMcpFieldSecrets`).
///
/// Values that are already markers are kept as they are (the renderer sends back the marker of a
/// value it did not replace).
pub fn plan_mcp_field_secrets(
    target: &McpServer,
    mut random: impl FnMut() -> String,
) -> Result<McpFieldSecretPlan, String> {
    let mut plan = McpFieldSecretPlan { server: target.clone(), ..McpFieldSecretPlan::default() };
    for kind in KINDS {
        let fields = fields_of(target, kind);
        if fields.is_empty() {
            continue;
        }
        if fields.len() > MCP_FIELD_SECRET_LIMITS.entries {
            let what = if kind == FieldKind::Env { "environment variables" } else { "headers" };
            return Err(format!("An MCP server can have at most {} {what}.", MCP_FIELD_SECRET_LIMITS.entries));
        }
        let mut sealed = BTreeMap::new();
        for (name, value) in fields {
            if name.is_empty() || name.chars().count() > MCP_FIELD_SECRET_LIMITS.name_chars {
                let what = if kind == FieldKind::Env { "environment variable" } else { "header" };
                return Err(format!("MCP {what} names must have 1–{} characters.", MCP_FIELD_SECRET_LIMITS.name_chars));
            }
            if is_mcp_field_secret_marker(&value) {
                plan.kept.push(KeptMarker {
                    marker: value.clone(),
                    field: field_key(kind, &name),
                    label: field_label(kind, &name),
                });
                sealed.insert(name, value);
                continue;
            }
            if value.chars().count() > MCP_FIELD_SECRET_LIMITS.value_chars {
                return Err(format!("The value of {} is too long.", field_label(kind, &name)));
            }
            let marker = new_mcp_field_secret_marker(&mut random)?;
            plan.added.insert(marker.clone(), McpFieldSecretEntry { field: field_key(kind, &name), value });
            sealed.insert(name, marker);
        }
        set_fields(&mut plan.server, kind, sealed);
    }
    Ok(plan)
}

/// `McpFieldSecretStage`.
#[derive(Debug, Clone)]
pub struct McpFieldSecretStage {
    /// The record to publish: the plan's, with a fresh marker for each value an editor rename moved.
    pub server: McpServer,
    /// The secret record to write before publishing, or `None` when nothing needs writing.
    pub record: Option<McpFieldSecretRecord>,
}

/// `stageMcpFieldSecrets`: stage a plan's values before its config is published.
pub fn stage_mcp_field_secrets(
    record: Option<&McpFieldSecretRecord>,
    plan: &McpFieldSecretPlan,
    mut random: impl FnMut() -> String,
) -> Result<McpFieldSecretStage, String> {
    let destination = mcp_field_secret_destination(&plan.server);
    let target = record.and_then(|record| record.bindings.get(&destination));
    let mut additions: BTreeMap<String, McpFieldSecretEntry> = BTreeMap::new();
    let mut server = plan.server.clone();
    for kind in KINDS {
        let fields = fields_of(&plan.server, kind);
        if fields.is_empty() {
            continue;
        }
        let mut staged = BTreeMap::new();
        for (name, marker) in fields {
            staged.insert(name.clone(), marker.clone());
            if !is_mcp_field_secret_marker(&marker) || plan.added.contains_key(&marker) {
                continue;
            }
            let field = field_key(kind, &name);
            let stored = target.and_then(|binding| binding.get(&marker));
            let Some(stored) = stored else {
                if let Some(record) = record
                    && target.is_none()
                    && !record.bindings.is_empty()
                {
                    return Err(
                        "This server’s address or command changed outside Aiden. Enter its header and environment values again."
                            .to_owned(),
                    );
                }
                return Err(format!(
                    "The saved value for {} is missing on this device. Enter it again.",
                    field_label(kind, &name)
                ));
            };
            if stored.field == field {
                // Same field: present in this destination already, or copied to the new one.
                if target.is_none_or(|binding| !binding.contains_key(&marker)) {
                    additions.insert(marker, stored.clone());
                }
                continue;
            }
            return Err(format!(
                "The saved value for {} was saved for another field. Enter it again.",
                field_label(kind, &name)
            ));
        }
        // The random source is only consumed on a renamed field; keep it live for that path.
        let _ = &mut random;
        set_fields(&mut server, kind, staged);
    }
    for (marker, entry) in &plan.added {
        additions.insert(marker.clone(), entry.clone());
    }
    if additions.is_empty() {
        return Ok(McpFieldSecretStage { server, record: None });
    }
    let mut bindings = record.cloned().unwrap_or_default().bindings;
    let mut destination_group = target.cloned().unwrap_or_default();
    for (marker, entry) in additions {
        destination_group.insert(marker, entry);
    }
    bindings.insert(destination, destination_group);
    Ok(McpFieldSecretStage { server, record: Some(McpFieldSecretRecord { bindings }) })
}

/// Where a server's stored values may be sent (`mcpFieldSecretDestination`).
pub fn mcp_field_secret_destination(server: &McpServer) -> String {
    let mut object = Object::new();
    object.insert("v".to_owned(), Value::Number(1.0));
    object.insert("id".to_owned(), Value::from(server.id.as_str()));
    if server.transport == McpTransport::Stdio {
        object.insert("transport".to_owned(), Value::from("stdio"));
        object.insert("command".to_owned(), Value::from(server.command.as_deref().unwrap_or_default()));
        object
            .insert("args".to_owned(), Value::Array(server.args.iter().map(|arg| Value::from(arg.as_str())).collect()));
    } else {
        object.insert("transport".to_owned(), Value::from(server.transport.as_str()));
        object.insert("url".to_owned(), Value::from(server.url.as_deref().unwrap_or_default()));
    }
    sha256_hex(aiden_json::to_string(&Value::Object(object)).as_bytes())
}

fn occurrence_value<'a>(
    binding: Option<&'a BTreeMap<String, McpFieldSecretEntry>>,
    kind: FieldKind,
    name: &str,
    marker: &str,
) -> Option<&'a str> {
    binding
        .and_then(|binding| binding.get(marker))
        .filter(|entry| entry.field == field_key(kind, name))
        .map(|entry| entry.value.as_str())
}

/// Field → stored value for each of the server's fields whose marker resolves for that field.
pub fn mcp_field_secret_field_values(
    server: &McpServer,
    record: Option<&McpFieldSecretRecord>,
) -> BTreeMap<String, String> {
    let destination = mcp_field_secret_destination(server);
    let binding = record.and_then(|record| record.bindings.get(&destination));
    let mut values = BTreeMap::new();
    for kind in KINDS {
        for (name, marker) in fields_of(server, kind) {
            if !is_mcp_field_secret_marker(&marker) {
                continue;
            }
            if let Some(value) = occurrence_value(binding, kind, &name, &marker) {
                values.insert(field_key(kind, &name), value.to_owned());
            }
        }
    }
    values
}

/// `resolveMcpFieldSecrets`: the server with every marker replaced by its stored value.
pub fn resolve_mcp_field_secrets(
    server: &McpServer,
    record: Option<&McpFieldSecretRecord>,
) -> Result<McpServer, String> {
    if mcp_field_secret_markers(server).is_empty() {
        return Ok(server.clone());
    }
    let destination = mcp_field_secret_destination(server);
    let binding = record.and_then(|record| record.bindings.get(&destination));
    if binding.is_none() && record.is_some_and(|record| !record.bindings.is_empty()) {
        let name = if server.name.is_empty() { &server.id } else { &server.name };
        return Err(format!(
            "The address or command of “{name}” changed outside Aiden, so its saved header and environment values were not sent. Enter them again in Settings → Skills & Connectors → Connectors."
        ));
    }
    let values = mcp_field_secret_field_values(server, record);
    let mut resolved = server.clone();
    for kind in KINDS {
        let fields = fields_of(server, kind);
        if fields.is_empty() {
            continue;
        }
        let mut next = BTreeMap::new();
        for (name, value) in fields {
            if !is_mcp_field_secret_marker(&value) {
                next.insert(name, value);
                continue;
            }
            let Some(stored) = values.get(&field_key(kind, &name)) else {
                let server_name = if server.name.is_empty() { &server.id } else { &server.name };
                return Err(format!(
                    "The saved value for {} of “{server_name}” is missing on this device. Enter it again in Settings → Skills & Connectors → Connectors.",
                    field_label(kind, &name)
                ));
            };
            next.insert(name, stored.clone());
        }
        set_fields(&mut resolved, kind, next);
    }
    Ok(resolved)
}

/// `mcpStdioLaunchFingerprint`: command, arguments and env names + value hashes.
pub fn mcp_stdio_launch_fingerprint(server: &McpServer) -> String {
    let env: Vec<Value> = server
        .env
        .iter()
        .map(|(name, value)| Value::Array(vec![Value::from(name.as_str()), Value::from(sha256_hex(value.as_bytes()))]))
        .collect();
    let mut object = Object::new();
    object.insert("v".to_owned(), Value::Number(1.0));
    object.insert("id".to_owned(), Value::from(server.id.as_str()));
    object.insert("command".to_owned(), Value::from(server.command.as_deref().unwrap_or_default()));
    object.insert("args".to_owned(), Value::Array(server.args.iter().map(|arg| Value::from(arg.as_str())).collect()));
    object.insert("env".to_owned(), Value::Array(env));
    sha256_hex(aiden_json::to_string(&Value::Object(object)).as_bytes())
}

/// One env entry as launch approval shows it (`mcpEnvForApproval`): a stored value's name, or a
/// name whose value is unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpEnvApproval {
    /// The variable name.
    pub name: String,
    /// No stored value resolves for it.
    pub unavailable: bool,
}

/// `mcpFieldSecretCleanupBaseline`: `current` as it would look had its plain-text values already
/// been sealed with `plan`'s markers.
pub fn mcp_field_secret_cleanup_baseline(current: Option<&McpServer>, plan: &McpFieldSecretPlan) -> Option<McpServer> {
    let current = current?;
    let mut baseline = current.clone();
    for kind in KINDS {
        let fields = fields_of(current, kind);
        let sealed = fields_of(&plan.server, kind);
        if fields.is_empty() || sealed.is_empty() {
            continue;
        }
        let mut next = BTreeMap::new();
        for (name, value) in fields {
            let marker = sealed.get(&name);
            match marker.filter(|marker| {
                !is_mcp_field_secret_marker(&value) && plan.added.get(*marker).is_some_and(|entry| entry.value == value)
            }) {
                Some(marker) => next.insert(name, marker.clone()),
                None => next.insert(name, value),
            };
        }
        set_fields(&mut baseline, kind, next);
    }
    Some(baseline)
}

/// Whether `server` uses `marker` under `field` (`env:NAME` / `headers:NAME`).
fn references_under(server: Option<&McpServer>, marker: &str, field: &str) -> bool {
    let Some(server) = server else { return false };
    let Some((kind, name)) = field.split_once(':') else { return false };
    let kind = match kind {
        "env" => FieldKind::Env,
        "headers" => FieldKind::Headers,
        "oauth" => FieldKind::Oauth,
        _ => return false,
    };
    fields_of(server, kind).get(name).is_some_and(|value| value == marker)
}

/// `McpFieldSecretStageOptions`.
#[derive(Debug, Clone, Copy, Default)]
pub struct McpFieldSecretStageOptions<'a> {
    /// The plan came from the server editor, which may move a value to another name.
    pub from_editor: bool,
    /// The configured record the editor edited.
    pub current: Option<&'a McpServer>,
}

/// `stageMcpFieldSecrets`: stage a plan's values before its config is published. Writes are purely
/// additive; an editor rename copies the value to a fresh marker and keeps the old one.
pub fn stage_mcp_field_secrets_with(
    record: Option<&McpFieldSecretRecord>,
    plan: &McpFieldSecretPlan,
    options: McpFieldSecretStageOptions<'_>,
    mut random: impl FnMut() -> String,
) -> Result<McpFieldSecretStage, String> {
    let destination = mcp_field_secret_destination(&plan.server);
    let target = record.and_then(|record| record.bindings.get(&destination));
    let edited = if options.from_editor {
        options
            .current
            .and_then(|current| record.and_then(|record| record.bindings.get(&mcp_field_secret_destination(current))))
    } else {
        None
    };
    let mut additions: BTreeMap<String, McpFieldSecretEntry> = BTreeMap::new();
    let mut server = plan.server.clone();
    for kind in KINDS {
        let fields = fields_of(&plan.server, kind);
        if fields.is_empty() {
            continue;
        }
        let mut staged = BTreeMap::new();
        for (name, marker) in fields {
            staged.insert(name.clone(), marker.clone());
            if !is_mcp_field_secret_marker(&marker) || plan.added.contains_key(&marker) {
                continue;
            }
            let field = field_key(kind, &name);
            let stored = target
                .and_then(|binding| binding.get(&marker))
                .or_else(|| edited.and_then(|binding| binding.get(&marker)));
            let Some(stored) = stored else {
                if record.is_some()
                    && target.is_none()
                    && record.is_some_and(|record| !record.bindings.is_empty())
                    && !options.from_editor
                {
                    return Err(
                        "This server’s address or command changed outside Aiden. Enter its header and environment values again."
                            .to_owned(),
                    );
                }
                return Err(format!(
                    "The saved value for {} is missing on this device. Enter it again.",
                    field_label(kind, &name)
                ));
            };
            if stored.field == field {
                // Same field: present in this destination already, or copied to the new one.
                if target.is_none_or(|binding| !binding.contains_key(&marker)) {
                    additions.insert(marker, stored.clone());
                }
                continue;
            }
            // A field rename in the editor: the configured record must still hold the marker under
            // its own field, and the new record must not keep it there too.
            if !options.from_editor
                || !references_under(options.current, &marker, &stored.field)
                || references_under(Some(&plan.server), &marker, &stored.field)
            {
                return Err(format!(
                    "The saved value for {} was saved for another field. Enter it again.",
                    field_label(kind, &name)
                ));
            }
            let copy = new_mcp_field_secret_marker(&mut random)?;
            additions.insert(copy.clone(), McpFieldSecretEntry { field, value: stored.value.clone() });
            staged.insert(name, copy);
        }
        set_fields(&mut server, kind, staged);
    }
    additions.extend(plan.added.clone());
    if additions.is_empty() {
        return Ok(McpFieldSecretStage { server, record: None });
    }
    let mut bindings = record.cloned().unwrap_or_default().bindings;
    let mut group = target.cloned().unwrap_or_default();
    group.extend(additions);
    bindings.insert(destination, group);
    Ok(McpFieldSecretStage { server, record: Some(McpFieldSecretRecord { bindings }) })
}

/// `planMcpFieldSecrets` with the editor's reuse rule: a submitted plain-text value equal to the
/// stored value of the same name keeps that name's marker.
pub fn plan_mcp_field_secrets_with_reuse(
    target: &McpServer,
    mut random: impl FnMut() -> String,
    reuse: Option<(&McpServer, &BTreeMap<String, String>)>,
) -> Result<McpFieldSecretPlan, String> {
    let mut plan = McpFieldSecretPlan { server: target.clone(), ..McpFieldSecretPlan::default() };
    for kind in KINDS {
        let fields = fields_of(target, kind);
        if fields.is_empty() {
            continue;
        }
        if fields.len() > MCP_FIELD_SECRET_LIMITS.entries {
            let what = if kind == FieldKind::Env { "environment variables" } else { "headers" };
            return Err(format!("An MCP server can have at most {} {what}.", MCP_FIELD_SECRET_LIMITS.entries));
        }
        let mut sealed = BTreeMap::new();
        for (name, value) in fields {
            if name.is_empty() || name.chars().count() > MCP_FIELD_SECRET_LIMITS.name_chars {
                let what = if kind == FieldKind::Env { "environment variable" } else { "header" };
                return Err(format!("MCP {what} names must have 1–{} characters.", MCP_FIELD_SECRET_LIMITS.name_chars));
            }
            if is_mcp_field_secret_marker(&value) {
                plan.kept.push(KeptMarker {
                    marker: value.clone(),
                    field: field_key(kind, &name),
                    label: field_label(kind, &name),
                });
                sealed.insert(name, value);
                continue;
            }
            if value.chars().count() > MCP_FIELD_SECRET_LIMITS.value_chars {
                return Err(format!("The value of {} is too long.", field_label(kind, &name)));
            }
            let existing = reuse.and_then(|(current, _)| fields_of(current, kind).get(&name).cloned());
            if let Some(existing) = existing.filter(|existing| is_mcp_field_secret_marker(existing))
                && reuse.is_some_and(|(_, values)| values.get(&field_key(kind, &name)) == Some(&value))
            {
                plan.kept.push(KeptMarker {
                    marker: existing.clone(),
                    field: field_key(kind, &name),
                    label: field_label(kind, &name),
                });
                sealed.insert(name, existing);
                continue;
            }
            let marker = new_mcp_field_secret_marker(&mut random)?;
            plan.added.insert(marker.clone(), McpFieldSecretEntry { field: field_key(kind, &name), value });
            sealed.insert(name, marker);
        }
        set_fields(&mut plan.server, kind, sealed);
    }
    Ok(plan)
}

/// `mcpEnvForApproval`: each env name, and whether a stored value resolves for it.
pub fn mcp_env_for_approval(server: &McpServer, record: Option<&McpFieldSecretRecord>) -> Vec<McpEnvApproval> {
    let values = mcp_field_secret_field_values(server, record);
    server
        .env
        .iter()
        .map(|(name, value)| McpEnvApproval {
            name: name.clone(),
            unavailable: !is_mcp_field_secret_marker(value) || !values.contains_key(&format!("env:{name}")),
        })
        .collect()
}

/// `pruneMcpFieldSecretRecord`: keep only the configured server's destination group, restricted to
/// the values it still references under their own field.
pub fn prune_mcp_field_secret_record(
    record: &McpFieldSecretRecord,
    server: Option<&McpServer>,
) -> Option<McpFieldSecretRecord> {
    let server = server?;
    let destination = mcp_field_secret_destination(server);
    let binding = record.bindings.get(&destination)?;
    let mut used = Vec::new();
    for kind in KINDS {
        for (name, marker) in fields_of(server, kind) {
            if is_mcp_field_secret_marker(&marker) && occurrence_value(Some(binding), kind, &name, &marker).is_some() {
                used.push(marker);
            }
        }
    }
    let mut kept = BTreeMap::new();
    for marker in used {
        if let Some(entry) = binding.get(&marker) {
            kept.insert(marker, entry.clone());
        }
    }
    if kept.is_empty() {
        return None;
    }
    let mut bindings = BTreeMap::new();
    bindings.insert(destination, kept);
    Some(McpFieldSecretRecord { bindings })
}

/// `parseMcpFieldSecretRecord`: unknown versions and malformed entries read as nothing stored.
pub fn parse_mcp_field_secret_record(value: Option<&str>) -> Result<Option<McpFieldSecretRecord>, String> {
    let Some(value) = value else { return Ok(None) };
    let parsed = aiden_json::parse(value).map_err(|error| error.to_string())?;
    let Some(object) = parsed.as_object() else {
        return Err("Invalid MCP secret record.".to_owned());
    };
    if object.get("v").and_then(Value::as_f64) != Some(2.0) {
        return Ok(None);
    }
    let Some(raw) = object.get("bindings").and_then(Value::as_object) else {
        return Ok(None);
    };
    let mut bindings = BTreeMap::new();
    for (destination, group) in raw {
        if destination.len() != 64 || !destination.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            continue;
        }
        let Some(group) = group.as_object() else { continue };
        let mut entries = BTreeMap::new();
        for (marker, entry) in group {
            let Some(entry) = entry.as_object() else { continue };
            let field = entry.get("field").and_then(Value::as_str);
            let stored = entry.get("value").and_then(Value::as_str);
            let (Some(field), Some(stored)) = (field, stored) else { continue };
            if !is_mcp_field_secret_marker(marker)
                || !["env:", "headers:", "oauth:"].iter().any(|prefix| field.starts_with(prefix))
            {
                continue;
            }
            entries.insert(marker.clone(), McpFieldSecretEntry { field: field.to_owned(), value: stored.to_owned() });
        }
        bindings.insert(destination.clone(), entries);
    }
    Ok(Some(McpFieldSecretRecord { bindings }))
}

/// `serializeMcpFieldSecretRecord`.
pub fn serialize_mcp_field_secret_record(record: &McpFieldSecretRecord) -> String {
    let mut bindings = Object::new();
    for (destination, group) in &record.bindings {
        let mut entries = Object::new();
        for (marker, entry) in group {
            let mut value = Object::new();
            value.insert("field".to_owned(), Value::from(entry.field.as_str()));
            value.insert("value".to_owned(), Value::from(entry.value.as_str()));
            entries.insert(marker.clone(), Value::Object(value));
        }
        bindings.insert(destination.clone(), Value::Object(entries));
    }
    let mut object = Object::new();
    object.insert("v".to_owned(), Value::Number(2.0));
    object.insert("bindings".to_owned(), Value::Object(bindings));
    aiden_json::to_string(&Value::Object(object))
}

/// `mcpFieldSecretReferencesChanged`: whether an observed config transition changed which markers
/// a server references (or removed it).
pub fn mcp_field_secret_references_changed(before: &McpServer, after: Option<&McpServer>) -> bool {
    let Some(after) = after else { return true };
    KINDS.iter().any(|kind| fields_of(before, *kind) != fields_of(after, *kind))
        || mcp_field_secret_destination(before) != mcp_field_secret_destination(after)
}
