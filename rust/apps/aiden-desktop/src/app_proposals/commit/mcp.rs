//! `mcp.save`, `mcp.enable` and `mcp.remove`.

use aiden_app_proposals::{CommitResult, ProposalKind, compute_proposal_digest};
use aiden_chat_orchestration::app_tools::mcp::{is_dangerous_mcp_env_var, same_mcp_destination};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::mcp::{McpHostCall, McpSaveOptions};
use aiden_json::{Object, Value, json};
use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::presets::get_mcp_preset_for_server_id;
use aiden_mcp::server::{McpServer, McpTransport, parse_mcp_server};

use super::{Approved, Committed, changed, done, strings, workspace_record};
use crate::app::App;
use crate::app_proposals::card::APPROVE_COMMAND;
use crate::hosts::settings::run_hooks_async;

/// A server's stored record, as the tools pin it and the commits check it.
pub fn stored_server(s: &App, id: &str) -> Option<Value> {
    s.services.mcp.configured_servers().iter().find(|server| server.id == id).map(McpServer::to_value)
}

fn save_record(s: &mut App, record: &Value, same_destination: bool) -> Result<McpServer, String> {
    let server = parse_mcp_server(record)?;
    // The command of a local server is still approved on its own screen.
    match s.mcp_save(&server, McpSaveOptions { approve_launch: false, from_editor: same_destination }) {
        McpHostCall::Ready(saved) => saved,
        McpHostCall::Pending => Err("The MCP server is still being saved.".to_owned()),
    }
}

/// A local server starts only once its command is approved in Settings, which no card does.
fn awaits_launch_approval(s: &App, server: &McpServer) -> bool {
    server.transport == McpTransport::Stdio && !run_hooks_async(s.services.mcp.approvals().is_approved(server))
}

/// Puts the typed values of `keys` (`{ name: field }`) in the record's `group`.
fn merge_secrets(record: &mut Object, group: &str, keys: Option<&Object>, change: &Approved) {
    let Some(keys) = keys else { return };
    let mut entries = record.get(group).and_then(Value::as_object).cloned().unwrap_or_default();
    for (name, field) in keys {
        if let Some(secret) = field.as_str().and_then(|field| change.secrets.filled(field)) {
            entries.insert(name.clone(), secret.trim().into());
        }
    }
    record.insert(group, Value::Object(entries));
}

pub fn save(s: &mut App, change: &Approved) -> Committed {
    let mut record = change.object("server").cloned().ok_or("Invalid MCP server proposal.")?;
    let text = |record: &Object, name: &str| record.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
    let (id, name) = (text(&record, "id"), text(&record, "name"));
    let signs_in = change.flag("requiresOAuth");
    if signs_in && text(&record, "transport") == "http" {
        record.insert("oauth", true.into());
    }
    let env_keys = change.object("envSecretKeys");
    let env = record.get("env").and_then(Value::as_object);
    if let Some(key) =
        env.into_iter().chain(env_keys).flat_map(|group| group.keys()).find(|key| is_dangerous_mcp_env_var(key))
    {
        return Err(format!("Environment variable \"{key}\" is blocked for security reasons."));
    }

    let mut same_destination = false;
    if change.text("editOfDigest").is_none() && stored_server(s, &id).is_some() {
        // The card said this adds a server. One with its id arrived since. Main replaces it.
        return Err(changed("MCP server", &name));
    }
    if let Some(expected) = change.text("editOfDigest") {
        let current = stored_server(s, &id)
            .filter(|current| compute_proposal_digest(ProposalKind::McpSave, current) == expected)
            .ok_or_else(|| changed("MCP server", &name))?;
        // The payload's own flag is never enough: the saved server decides.
        same_destination = change.flag("sameDestinationEdit")
            && env_keys.is_none_or(Object::is_empty)
            && same_mcp_destination(&current, &Value::Object(record.clone()));
        if same_destination {
            for field in ["authServerMetadataUrl", "oauthClientId", "oauthClientSecret", "authProvider"] {
                match current.get(field) {
                    Some(value) => drop(record.insert(field, value.clone())),
                    None => drop(record.remove(field)),
                }
            }
        }
    }
    merge_secrets(&mut record, "headers", change.object("headerSecretKeys"), change);
    merge_secrets(&mut record, "env", env_keys, change);

    let only = change.text("workspaceOnlyId");
    if let Some(workspace) = only {
        // Without its workspace, "this workspace only" would turn the server on everywhere.
        if workspace_record(s, workspace)?.is_none() {
            return Err("The workspace for this MCP server no longer exists. Ask for a fresh card.".to_owned());
        }
        record.insert("allowedWorkspaceIds", json!([workspace]));
    }

    let saved = save_record(s, &Value::Object(record), same_destination)?;
    if let Some(key) = change.text("presetApiKeyField").and_then(|field| change.secrets.filled(field))
        && get_mcp_preset_for_server_id(&saved.id)
            .is_some_and(|preset| matches!(preset.auth, McpPresetAuth::ApiKey { .. }))
    {
        s.mcp_set_preset_key(&saved.id, key.trim())?;
    }
    if let Some(workspace) = only {
        turn_on_in_workspace(s, workspace, &saved.id)?;
    }
    if !saved.enabled {
        return done(format!("Saved \"{}\". It is still turned off.", saved.name));
    }
    if signs_in || saved.oauth {
        return Ok(CommitResult {
            outcome_message: format!("Saved \"{}\". Sign in below to authorize OAuth access.", saved.name),
            oauth_server_id: Some(saved.id),
        });
    }
    if awaits_launch_approval(s, &saved) {
        return done(format!("Saved \"{}\". {APPROVE_COMMAND}", saved.name));
    }
    done(format!("Saved and prewarmed \"{}\" live — ready for the next turn.", saved.name))
}

/// A server added for one workspace is not left switched off there.
fn turn_on_in_workspace(s: &mut App, workspace_id: &str, server_id: &str) -> Result<(), String> {
    let Some(workspace) = workspace_record(s, workspace_id)? else { return Ok(()) };
    let mut disabled = strings(workspace.get("disabledMcpServerIds"));
    if !disabled.iter().any(|id| id == server_id) {
        return Ok(());
    }
    disabled.retain(|id| id != server_id);
    super::workspaces::update(s, workspace_id, "disabledMcpServerIds", disabled)
}

pub fn enable(s: &mut App, change: &Approved) -> Committed {
    let id = change.need("serverId")?;
    let mut target = stored_server(s, id).ok_or_else(|| format!("MCP server \"{id}\" was not found."))?;
    let name = target.get("name").and_then(Value::as_str).unwrap_or(id).to_owned();
    if !unchanged(&target, change) {
        return Err(changed("MCP server", &name));
    }
    if let Some(record) = target.as_object_mut() {
        record.insert("enabled", true.into());
    }
    let saved = save_record(s, &target, false)?;
    if saved.oauth {
        return Ok(CommitResult {
            outcome_message: format!("Enabled \"{}\". Sign in below if needed.", saved.name),
            oauth_server_id: Some(saved.id),
        });
    }
    if awaits_launch_approval(s, &saved) {
        return done(format!("Enabled \"{}\". {APPROVE_COMMAND}", saved.name));
    }
    done(format!("Enabled and prewarmed \"{}\" live.", saved.name))
}

/// The server still connects to, and starts, exactly what the card showed.
fn unchanged(server: &Value, change: &Approved) -> bool {
    let text = |name: &str| server.get(name).and_then(Value::as_str);
    let group = |name: &str| server.get(name).filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({}));
    let digest = |name: &str| compute_proposal_digest(ProposalKind::McpEnable, &group(name));
    let mut env_keys: Vec<String> =
        group("env").as_object().map(|env| env.keys().cloned().collect()).unwrap_or_default();
    env_keys.sort();
    let mut expected_keys = strings(change.payload.get("expectedEnvKeys"));
    expected_keys.sort();
    text("transport") == change.text("expectedTransport")
        && text("url") == change.text("expectedUrl")
        && text("command") == change.text("expectedCommand")
        && strings(server.get("args")) == strings(change.payload.get("expectedArgs"))
        && env_keys == expected_keys
        && change.text("expectedEnvDigest") == Some(digest("env").as_str())
        && change.text("expectedHeadersDigest").is_none_or(|expected| expected == digest("headers"))
}

pub fn remove(s: &mut App, change: &Approved) -> Committed {
    let id = change.need("serverId")?;
    s.mcp_remove(id)?;
    done(format!("Removed MCP server \"{id}\"."))
}
