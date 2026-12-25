//! `aiden mcp` (`mcpCommand` in `packages/cli/src/mcp.ts`): the servers in `aiden-mcp.json` and the
//! credentials that belong to them.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use aiden_mcp::catalog::McpPresetAuth;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::secrets::is_mcp_field_secret_marker;
use aiden_remote_crypto::{OsRandom, RandomSource as _};
use serde_json::{Value, json};

use super::super::credentials::InsightCredentials;
use super::super::hex_encode;
use super::super::state::{acquire_lease, atomic_json, read_json_value};
use super::migration::{is_retired, migrate_aiden_mcp_config_once, validate_mcp_server};
use super::sign_in::{delete_shared_sign_in, delete_sign_in};
use super::{
    MCP_FIELD_SECRET_PREFIX, McpLoginOptions, cli_mcp_presets, client_secret_credential_id, is_mac_app_connector,
    mcp_credential_id, mcp_login,
};

const USAGE: &str = "Usage: mcp list|presets|add <file>|preset <id>|login <id>|logout <id>|remove <id>";
const NOT_FOUND: &str = "MCP server not found.";

fn text<'v>(server: &'v Value, key: &str) -> Option<&'v str> {
    server.get(key).and_then(Value::as_str)
}

fn has_id(server: &Value, id: &str) -> bool {
    text(server, "id") == Some(id)
}

/// Every server in the file, retired ones too.
fn saved_servers(agent_dir: &Path) -> Result<Vec<Value>, String> {
    match read_json_value(&agent_dir.join("aiden-mcp.json"), json!([]))? {
        Value::Array(servers) => Ok(servers),
        _ => Err("aiden-mcp.json does not hold a list of MCP servers. It was not changed.".to_owned()),
    }
}

/// The servers Aiden can use. Reading never drops a retired one from the file.
fn servers(agent_dir: &Path) -> Result<Vec<Value>, String> {
    Ok(saved_servers(agent_dir)?.into_iter().filter(|server| !is_retired(server)).collect())
}

fn server(agent_dir: &Path, id: &str) -> Result<Value, String> {
    servers(agent_dir)?.into_iter().find(|server| has_id(server, id)).ok_or_else(|| NOT_FOUND.to_owned())
}

/// Changes the servers under the file's lease. Retired ones stay, at the end.
fn update_servers<T>(agent_dir: &Path, change: impl FnOnce(&mut Vec<Value>) -> Result<T, String>) -> Result<T, String> {
    let file = agent_dir.join("aiden-mcp.json");
    let _lease = acquire_lease(&file, None)?;
    let (retired, mut live): (Vec<_>, Vec<_>) = saved_servers(agent_dir)?.into_iter().partition(is_retired);
    let changed = change(&mut live)?;
    live.extend(retired);
    atomic_json(&file, &live)?;
    Ok(changed)
}

/// Deletes the client secret of a server that left the file, unless `keep` has the same one.
async fn delete_client_secret(agent_dir: &Path, server: &Value, keep: Option<&Value>) -> Result<(), String> {
    let marker = text(server, "oauthClientSecret").filter(|marker| is_mcp_field_secret_marker(marker));
    match marker {
        Some(marker) if keep.and_then(|keep| text(keep, "oauthClientSecret")) != Some(marker) => {
            InsightCredentials::new(agent_dir).delete(&client_secret_credential_id(marker)).await
        }
        _ => Ok(()),
    }
}

/// Keeps a client secret out of `aiden-mcp.json` (`storeClientSecret`).
async fn store_client_secret(agent_dir: &Path, server: &mut Value, previous: Option<&Value>) -> Result<(), String> {
    let Some(secret) = text(server, "oauthClientSecret").map(str::to_owned) else { return Ok(()) };
    if is_mcp_field_secret_marker(&secret) {
        let unchanged = previous.is_some_and(|previous| {
            text(previous, "oauthClientSecret") == Some(&secret)
                && previous.get("oauthClientId") == server.get("oauthClientId")
        });
        return if unchanged {
            Ok(())
        } else {
            Err("Enter the OAuth client secret itself, not a saved marker.".to_owned())
        };
    }
    let random = OsRandom.bytes(16).map_err(|error| error.to_string())?;
    let marker = format!("{MCP_FIELD_SECRET_PREFIX}{}", hex_encode(&random));
    InsightCredentials::new(agent_dir).write(&client_secret_credential_id(&marker), &secret).await?;
    server["oauthClientSecret"] = Value::from(marker);
    Ok(())
}

/// The server a preset stands for.
fn preset_server(id: &str) -> Result<Value, String> {
    let preset = get_mcp_preset(id).ok_or("MCP preset not found.")?;
    let name = &preset.name;
    if preset.transport() == "stdio" {
        return Err(format!("Set up {name} in Settings → Connectors in Aiden Agent."));
    }
    let server = server_from_preset(&preset, None, &McpPresetHost::current())?;
    let mut server: Value =
        serde_json::from_str(&aiden_json::to_string(&server.to_value())).map_err(|error| error.to_string())?;
    // Without its key the server could never connect, and a key typed on the command line would
    // land in the shell's history: the key goes in a server file.
    if let McpPresetAuth::ApiKey { header_name, header_value_prefix, key_label, .. } = &preset.auth {
        let prefix = header_value_prefix.as_deref().unwrap_or_default();
        server["headers"] = json!({ header_name.as_str(): format!("{prefix}<key>") });
        return Err(format!(
            "{name}: {key_label} needed, and the CLI doesn't take keys on the command line. Save this in a file, replace <key> with yours, and run `aiden mcp add <file>`: {server}"
        ));
    }
    Ok(server)
}

/// `mcp add` and `mcp preset`: saves a server in place of the one with the same id.
async fn save_server(agent_dir: &Path, mut added: Value) -> Result<Value, String> {
    let id = validate_mcp_server(&added)?.id;
    if is_mac_app_connector(&added) {
        return Err("Set up Mac app connectors in Aiden Agent on your Mac.".to_owned());
    }
    let existing = servers(agent_dir)?.into_iter().find(|server| has_id(server, &id));
    store_client_secret(agent_dir, &mut added, existing.as_ref()).await?;
    let saved = update_servers(agent_dir, |servers| {
        Ok(match servers.iter_mut().find(|server| has_id(server, &id)) {
            Some(server) => Some(std::mem::replace(server, added.clone())),
            None => {
                servers.push(added.clone());
                None
            }
        })
    });
    let replaced = match saved {
        Ok(replaced) => replaced,
        Err(error) => {
            delete_client_secret(agent_dir, &added, existing.as_ref()).await?;
            return Err(error);
        }
    };
    if let Some(replaced) = replaced {
        // A sign-in belongs to the server's address and authorization server: an edit that moves
        // them orphans it. One made with another client stays, and counts as signed out.
        if mcp_credential_id(&replaced) == mcp_credential_id(&added) {
            delete_shared_sign_in(agent_dir, &replaced).await?;
        } else {
            delete_sign_in(agent_dir, &replaced).await?;
        }
        delete_client_secret(agent_dir, &replaced, Some(&added)).await?;
    }
    Ok(json!({ "saved": id }))
}

/// A server as `mcp list` prints it: no headers, environment or client secret.
fn listed(mut server: Value) -> Value {
    if let Some(fields) = server.as_object_mut() {
        fields.shift_remove("headers");
        fields.shift_remove("env");
        if fields.shift_remove("oauthClientSecret").is_some() {
            fields.insert("hasOAuthClientSecret".to_owned(), Value::Bool(true));
        }
    }
    server
}

/// Deletes the sign-ins and client secrets of the retired servers, then the servers. Under the
/// lease, so no server that needs one of them can be added in between.
async fn prune(agent_dir: &Path) -> Result<(), String> {
    let file = agent_dir.join("aiden-mcp.json");
    let _lease = acquire_lease(&file, None)?;
    let (retired, live): (Vec<_>, Vec<_>) = saved_servers(agent_dir)?.into_iter().partition(is_retired);
    let sign_ins: HashSet<_> = live.iter().map(mcp_credential_id).collect();
    let secrets: HashSet<_> = live.iter().filter_map(|server| text(server, "oauthClientSecret")).collect();
    let credentials = InsightCredentials::new(agent_dir);
    for server in retired.iter().filter(|server| text(server, "id").is_some_and(|id| !id.is_empty())) {
        let sign_in = mcp_credential_id(server);
        if !sign_ins.contains(&sign_in) {
            credentials.delete(&sign_in).await?;
        }
        delete_shared_sign_in(agent_dir, server).await?;
        let marker = text(server, "oauthClientSecret").filter(|marker| is_mcp_field_secret_marker(marker));
        if let Some(marker) = marker.filter(|marker| !secrets.contains(marker)) {
            credentials.delete(&client_secret_credential_id(marker)).await?;
        }
    }
    atomic_json(&file, &live)
}

/// Removes retired (SSE) servers with their credentials (`pruneRetiredMcpServers`). When that fails
/// they stay in the file, and the next read tries again. Returns warnings.
pub async fn prune_retired_mcp_servers(agent_dir: &Path) -> Vec<String> {
    // An unreadable file is the next reader's error.
    if !saved_servers(agent_dir).is_ok_and(|servers| servers.iter().any(is_retired)) {
        return Vec::new();
    }
    match prune(agent_dir).await {
        Ok(()) => Vec::new(),
        Err(error) => vec![format!("aiden: could not remove retired SSE MCP servers yet ({error}).")],
    }
}

/// Runs `aiden mcp <action>` and returns its answer and warnings.
///
/// # Errors
/// Returns an error for a wrong argument, an invalid server, or a file another process owns.
pub async fn mcp_command_with_warnings(agent_dir: &Path, args: &[String]) -> Result<(Value, Vec<String>), String> {
    let mut warnings = migrate_aiden_mcp_config_once(agent_dir)?;
    warnings.extend(prune_retired_mcp_servers(agent_dir).await);
    let action = args.first().map_or("list", String::as_str);
    let value = args.get(1).map_or("", String::as_str);
    let answer = match action {
        "presets" => Value::Array(cli_mcp_presets()),
        "list" => servers(agent_dir)?.into_iter().map(listed).collect(),
        "login" => {
            let server = server(agent_dir, value)?;
            let checked = validate_mcp_server(&server)?;
            if !checked.oauth || checked.url.is_none() {
                return Err("This server is not configured for OAuth.".to_owned());
            }
            mcp_login(agent_dir, &server, McpLoginOptions::default()).await?;
            json!({ "signedIn": value })
        }
        "logout" => {
            let server = server(agent_dir, value)?;
            delete_sign_in(agent_dir, &server).await?;
            json!({ "signedOut": value })
        }
        "remove" => {
            let removed = update_servers(agent_dir, |servers| {
                let index = servers.iter().position(|server| has_id(server, value)).ok_or(NOT_FOUND)?;
                Ok(servers.remove(index))
            })?;
            delete_sign_in(agent_dir, &removed).await?;
            delete_client_secret(agent_dir, &removed, None).await?;
            json!({ "removed": value })
        }
        "add" | "preset" if value.is_empty() => {
            return Err("Provide a server JSON file or preset id.".to_owned());
        }
        "add" => {
            let raw = fs::read_to_string(value).map_err(|error| format!("Cannot read {value}: {error}"))?;
            let server = serde_json::from_str(&raw).map_err(|error| format!("{value} is not valid JSON: {error}"))?;
            save_server(agent_dir, server).await?
        }
        "preset" => save_server(agent_dir, preset_server(value)?).await?,
        _ => return Err(USAGE.to_owned()),
    };
    Ok((answer, warnings))
}

/// [`mcp_command_with_warnings`] without the warnings.
///
/// # Errors
/// As [`mcp_command_with_warnings`].
pub async fn mcp_command(agent_dir: &Path, args: &[String]) -> Result<Value, String> {
    mcp_command_with_warnings(agent_dir, args).await.map(|(answer, _)| answer)
}
