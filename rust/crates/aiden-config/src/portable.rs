//! The pre-split (legacy) `config.json` ingestion of `portable-config-core.ts`.
//!
//! A v0.1 install kept providers, aliases, MCP servers, skills and UI settings in
//! `<userData>/config.json`. The split moves the portable half to `~/.aiden/config.json`, the UI
//! settings to `settings.json`, and retires the legacy source into
//! `config.json.pre-aiden-dir` so an absent portable file means "defaults".
//!
//! The helpers here are the pure document operations the migration uses
//! (`splitStoredProvider` lives in `aiden-providers` and is reused rather than duplicated).

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use aiden_core::{Clock, IdSource};
use aiden_fs::time::iso_string;
use aiden_json::{Object, Value};
use aiden_provider_prefs::custom_model_options::parse_custom_model_options;

use crate::guards::{
    Guard, is_configured_skill_list, is_provider_alias_map, mcp_server_guard, mcp_server_list_guard,
    portable_provider_guard, provider_alias_sources_are_inactive,
};

/// `PROVIDER_ARTWORK_MAX_PNG_BYTES`.
pub const PROVIDER_ARTWORK_MAX_PNG_BYTES: usize = 32 * 1024;

fn str_of<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.ends_with(".localhost")
}

fn resolve_provider_deployment(o: &Object) -> &str {
    if let Some(deployment) = str_of(o, "deployment")
        && matches!(deployment, "local" | "hosted")
    {
        return deployment;
    }
    let base_url = str_of(o, "baseUrl").unwrap_or_default();
    let local = url::Url::parse(base_url).ok().and_then(|url| url.host_str().map(is_loopback_host)).unwrap_or(false);
    if local { "local" } else { "hosted" }
}

/// `validateLocalClassifierPreference`: `Err` with the TS message when the preference is not a
/// usable flag.
pub fn validate_local_classifier_preference(o: &Object) -> Result<(), String> {
    let Some(enabled) = o.get("llamaCppClassifierEnabled") else { return Ok(()) };
    let Some(enabled) = enabled.as_bool() else {
        return Err("The llama.cpp classifier option must be a boolean.".into());
    };
    if !enabled {
        return Ok(());
    }
    let id = str_of(o, "id").unwrap_or_default();
    let ok = id.starts_with("custom:")
        && id.len() > 7
        && o.get("isBuiltin").and_then(Value::as_bool) != Some(true)
        && str_of(o, "kind") == Some("openai")
        && resolve_provider_deployment(o) == "local";
    if ok { Ok(()) } else { Err("llama.cpp classification requires a custom local OpenAI-compatible provider.".into()) }
}

fn base64_valid(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut padding = 0;
    while padding < bytes.len() && bytes[bytes.len() - 1 - padding] == b'=' {
        padding += 1;
    }
    if padding > 2 {
        return false;
    }
    let body = &bytes[..bytes.len() - padding];
    !body.is_empty() && body.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let value = TABLE.iter().position(|c| *c == byte)? as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// `normalizeProviderArtwork`: a 64×64-or-smaller PNG data URL, or `None`.
pub fn normalize_provider_artwork(value: &Value) -> Option<Value> {
    let o = value.as_object()?;
    if str_of(o, "mimeType") != Some("image/png") {
        return None;
    }
    let data = str_of(o, "dataBase64")?;
    if data.is_empty()
        || data.len() > PROVIDER_ARTWORK_MAX_PNG_BYTES.div_ceil(3) * 4 + 4
        || !data.starts_with("iVBORw0KGgo")
        || !base64_valid(data)
    {
        return None;
    }
    let padding = if data.ends_with("==") {
        2
    } else if data.ends_with('=') {
        1
    } else {
        0
    };
    let decoded_bytes = data.len() * 3 / 4 - padding;
    if decoded_bytes == 0 || decoded_bytes > PROVIDER_ARTWORK_MAX_PNG_BYTES {
        return None;
    }
    let decoded = decode_base64(data)?;
    if decoded.len() < 24
        || decoded.get(0..8) != Some(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'])
        || decoded.get(12..16) != Some(b"IHDR")
    {
        return None;
    }
    let dimension = |offset: usize| {
        (u32::from(decoded[offset]) << 24)
            | (u32::from(decoded[offset + 1]) << 16)
            | (u32::from(decoded[offset + 2]) << 8)
            | u32::from(decoded[offset + 3])
    };
    let width = dimension(16);
    let height = dimension(20);
    if width == 0 || height == 0 || width > 64 || height > 64 {
        return None;
    }
    let mut out = Object::new();
    out.insert("mimeType", Value::from("image/png"));
    out.insert("dataBase64", Value::from(data));
    Some(Value::Object(out))
}

/// `isPortableProvider`: the runtime guard for provider intent that crosses the file boundary.
pub fn is_portable_provider(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return false };
    if validate_local_classifier_preference(o).is_err() {
        return false;
    }
    if let Some(options) = o.get("customModelOptions") {
        let Some(options) = options.as_object() else { return false };
        for (id, entry) in options {
            if id.trim().is_empty() || crate::guards::js_len(id) > crate::guards::MAX_CONFIG_ID_LENGTH {
                return false;
            }
            let Some(entry) = entry.as_object() else { return false };
            if entry.get("manuallyAdded").is_some_and(|v| v.as_bool().is_none()) {
                return false;
            }
            if parse_custom_model_options(Some(&Value::Object(entry.clone()))).is_err() {
                return false;
            }
        }
    }
    if let Some(artwork) = o.get("artwork")
        && normalize_provider_artwork(artwork).is_none()
    {
        return false;
    }
    match portable_provider_guard(value) {
        Guard::Invalid => false,
        // The remaining guard fields are the validators this function just applied.
        Guard::Valid | Guard::Unported => true,
    }
}

/// `isPortableProviderList`.
pub fn is_portable_provider_list(value: &Value) -> bool {
    let Some(list) = value.as_array() else { return false };
    list.iter().all(is_portable_provider) && crate::guards::has_unique_ids(list)
}

/// `normalizeStoredProvider`: a legacy provider entry with cache fields normalized, or `None`.
pub fn normalize_stored_provider(value: &Value) -> Option<Object> {
    let o = value.as_object()?;
    if !is_portable_provider(value) {
        return None;
    }
    let models = crate::normalize::normalize_model_ids(o.get("models")).unwrap_or_default();
    let metadata = crate::normalize::normalize_provider_model_metadata_map(o.get("modelMetadata"));
    let mut intent = o.clone();
    intent.remove("models");
    intent.remove("modelMetadata");
    intent.remove("artwork");
    if let Some(artwork) = o.get("artwork")
        && let Some(artwork) = normalize_provider_artwork(artwork)
    {
        intent.insert("artwork", artwork);
    }
    intent.insert("models", Value::Array(models));
    if let Some(metadata) = metadata {
        intent.insert("modelMetadata", metadata);
    }
    Some(intent)
}

/// `uniqueById`: keep only entries whose id appears exactly once.
pub fn unique_by_id(values: Vec<Value>) -> Vec<Value> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for value in &values {
        if let Some(id) = value.get("id").and_then(Value::as_str) {
            *counts.entry(id.to_owned()).or_default() += 1;
        }
    }
    values
        .into_iter()
        .filter(|value| value.get("id").and_then(Value::as_str).is_some_and(|id| counts.get(id) == Some(&1)))
        .collect()
}

/// `normalizeLegacyMcpServers`.
pub fn normalize_legacy_mcp_servers(value: Option<&Value>) -> Vec<Value> {
    let Some(list) = value.and_then(Value::as_array) else { return Vec::new() };
    unique_by_id(list.iter().filter(|entry| mcp_server_guard(entry) != Guard::Invalid).cloned().collect())
}

/// `normalizeLegacySkills`.
pub fn normalize_legacy_skills(value: Option<&Value>) -> Vec<Value> {
    let Some(list) = value.and_then(Value::as_array) else { return Vec::new() };
    let safe: Vec<Value> = list.iter().filter(|entry| crate::guards::is_configured_skill(entry)).cloned().collect();
    unique_by_id(safe)
}

/// `isRetiredMcpServerEntry`: a saved `"sse"` transport, which no longer loads.
pub fn is_retired_mcp_server_entry(entry: &Value) -> bool {
    entry.get("transport").and_then(Value::as_str) == Some("sse")
}

/// `withoutRetiredMcpServers`.
pub fn without_retired_mcp_servers(value: &Value) -> Value {
    let Some(list) = value.as_array() else { return value.clone() };
    Value::Array(list.iter().filter(|entry| !is_retired_mcp_server_entry(entry)).cloned().collect())
}

/// `retiredMcpServerIds`.
pub fn retired_mcp_server_ids(value: &Value) -> Vec<String> {
    let Some(list) = value.as_array() else { return Vec::new() };
    list.iter()
        .filter(|entry| is_retired_mcp_server_entry(entry))
        .filter_map(|entry| entry.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned))
        .collect()
}

/// `mergeProviderModelCacheEntries`: `preferred` wins per field; metadata maps merge shallowly.
pub fn merge_provider_model_cache_entries(fallback: Option<&Object>, preferred: Option<&Object>) -> Object {
    let mut merged = Object::new();
    if let Some(models) = fallback.and_then(|entry| entry.get("models")) {
        merged.insert("models", models.clone());
    }
    if let Some(models) = preferred.and_then(|entry| entry.get("models")) {
        merged.insert("models", models.clone());
    }
    let fallback_metadata = fallback.and_then(|entry| entry.get("modelMetadata")).and_then(Value::as_object);
    let preferred_metadata = preferred.and_then(|entry| entry.get("modelMetadata")).and_then(Value::as_object);
    if fallback_metadata.is_some() || preferred_metadata.is_some() {
        let mut metadata = Object::new();
        for source in [fallback_metadata, preferred_metadata].into_iter().flatten() {
            for (id, value) in source {
                metadata.insert(id.clone(), value.clone());
            }
        }
        merged.insert("modelMetadata", Value::Object(metadata));
    }
    merged
}

/// `appendMissingById`.
pub fn append_missing_by_id(current: &[Value], recovered: &[Value]) -> Vec<Value> {
    let ids: std::collections::HashSet<&str> =
        current.iter().filter_map(|entry| entry.get("id").and_then(Value::as_str)).collect();
    let mut next = current.to_vec();
    next.extend(
        recovered
            .iter()
            .filter(|entry| entry.get("id").and_then(Value::as_str).is_none_or(|id| !ids.contains(id)))
            .cloned(),
    );
    next
}

/// `appendMissingSettings`: recover only keys the current document does not have; nested records
/// merge recursively, a present scalar always wins.
pub fn append_missing_settings(current: &Object, recovered: &Object) -> Object {
    let mut merged = current.clone();
    for (key, recovered_value) in recovered {
        match current.get(key) {
            None => {
                merged.insert(key.clone(), recovered_value.clone());
            }
            Some(current_value) => {
                if let (Some(current_object), Some(recovered_object)) =
                    (current_value.as_object(), recovered_value.as_object())
                {
                    merged
                        .insert(key.clone(), Value::Object(append_missing_settings(current_object, recovered_object)));
                }
            }
        }
    }
    merged
}

/// `sameProviderConnection`: the credential-binding identity of two provider records.
pub fn same_provider_connection(left: &Object, right: &Object) -> bool {
    ["id", "kind", "baseUrl", "needsKey", "deployment"].iter().all(|key| left.get(key) == right.get(key))
}

/// `hasSensitiveProviderUrl`: a connection string that embeds credentials or URL-only state.
pub fn has_sensitive_provider_url(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return false };
    let Some(base_url) = str_of(o, "baseUrl") else { return false };
    let Ok(url) = url::Url::parse(base_url) else { return false };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| !host.is_empty())
        && (!url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some_and(|q| !q.is_empty())
            || url.fragment().is_some_and(|f| !f.is_empty()))
}

/// `legacyArchiveState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyArchiveState {
    /// A candidate archive parses as a JSON object (a prior authoritative snapshot exists).
    pub has_usable_snapshot: bool,
    /// A candidate archive is byte-identical to the live legacy source.
    pub matches_source: bool,
}

fn read_regular_file(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > max_bytes {
        return None;
    }
    fs::read(path).ok()
}

/// `legacyArchiveState`.
pub fn legacy_archive_state(source: &Path, destination: &Path, max_bytes: u64) -> LegacyArchiveState {
    let mut candidates = vec![destination.to_path_buf()];
    if let Some(directory) = destination.parent()
        && let Some(name) = destination.file_name().and_then(|n| n.to_str())
        && let Ok(entries) = fs::read_dir(directory)
    {
        let prefix = format!("{name}.recovery-");
        let mut recoveries: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
            .map(|entry| entry.path())
            .collect();
        recoveries.sort();
        candidates.extend(recoveries);
    }
    let Some(source_bytes) = read_regular_file(source, max_bytes) else {
        return LegacyArchiveState { has_usable_snapshot: false, matches_source: false };
    };
    let mut has_usable_snapshot = false;
    for candidate in candidates {
        let Some(candidate_bytes) = read_regular_file(&candidate, max_bytes) else { continue };
        if candidate_bytes == source_bytes {
            return LegacyArchiveState { has_usable_snapshot: true, matches_source: true };
        }
        let parsed = std::str::from_utf8(&candidate_bytes).ok().and_then(|text| aiden_json::parse(text).ok());
        if parsed.is_some_and(|value| value.as_object().is_some()) {
            has_usable_snapshot = true;
        }
    }
    LegacyArchiveState { has_usable_snapshot, matches_source: false }
}

fn write_atomically_if_absent(contents: &[u8], destination: &Path, ids: &dyn IdSource) -> io::Result<bool> {
    if fs::symlink_metadata(destination).is_ok() {
        return Ok(false);
    }
    let Some(directory) = destination.parent() else { return Ok(false) };
    fs::create_dir_all(directory)?;
    let name = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let staged = directory.join(format!(".{name}.{}.tmp", ids.uuid()));
    let write = || -> io::Result<()> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&staged)?;
        file.write_all(contents)?;
        file.sync_all()?;
        match fs::hard_link(&staged, destination) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    };
    let result = write();
    drop(fs::remove_file(&staged));
    result?;
    Ok(read_regular_file(destination, u64::MAX).is_some_and(|existing| existing == contents))
}

/// `ensureCompleteLegacyArchive`: publish the pre-split bytes, never overwriting a different copy.
pub fn ensure_complete_legacy_archive(
    contents: &[u8],
    destination: &Path,
    clock: &dyn Clock,
    ids: &dyn IdSource,
) -> io::Result<PathBuf> {
    if read_regular_file(destination, u64::MAX).is_some_and(|existing| existing == contents) {
        return Ok(destination.to_path_buf());
    }
    if write_atomically_if_absent(contents, destination, ids)? {
        return Ok(destination.to_path_buf());
    }
    if read_regular_file(destination, u64::MAX).is_some_and(|existing| existing == contents) {
        return Ok(destination.to_path_buf());
    }
    let Some(directory) = destination.parent() else {
        return Err(io::Error::other("Could not preserve the legacy config recovery archive."));
    };
    let name = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Ok(entries) = fs::read_dir(directory) {
        let prefix = format!("{name}.recovery-");
        for entry in entries.flatten() {
            let candidate = entry.path();
            if entry.file_name().to_string_lossy().starts_with(&prefix)
                && read_regular_file(&candidate, u64::MAX).is_some_and(|existing| existing == contents)
            {
                return Ok(candidate);
            }
        }
    }
    let stamp = iso_string(clock.now_ms()).replace([':', '.'], "-");
    let recovery = directory.join(format!("{name}.recovery-{stamp}-{}", ids.uuid()));
    if !write_atomically_if_absent(contents, &recovery, ids)? {
        return Err(io::Error::other("Could not preserve the legacy config recovery archive."));
    }
    Ok(recovery)
}

/// `resolveProviderAlias` for documents: the terminal alias target, or `None` when unaliased.
pub fn provider_route(aliases: &Object, provider_id: &str) -> Option<String> {
    crate::guards::resolve_provider_alias(aliases, provider_id)
}

/// `normalizePortableConfig`: the document's safe fields plus an unsafe marker.
pub struct NormalizedPortable {
    /// The document with provider, alias, MCP and skill fields replaced by their safe values.
    pub config: Object,
    /// A field the portable schema refuses was present; callers must not write.
    pub unsafe_: bool,
}

/// `normalizePortableConfig`.
pub fn normalize_portable_config(value: &Value) -> NormalizedPortable {
    let Some(raw) = value.as_object() else {
        let mut config = Object::new();
        config.insert("providers", Value::Array(Vec::new()));
        config.insert("providerIdAliases", Value::Object(Object::new()));
        config.insert("mcpServers", Value::Array(Vec::new()));
        config.insert("skills", Value::Array(Vec::new()));
        return NormalizedPortable { config, unsafe_: true };
    };
    let mut unsafe_ = false;
    let providers = match raw.get("providers") {
        None => Vec::new(),
        Some(value) if is_portable_provider_list(value) => value.as_array().cloned().unwrap_or_default(),
        Some(_) => {
            unsafe_ = true;
            Vec::new()
        }
    };
    let mut aliases = match raw.get("providerIdAliases") {
        None => Object::new(),
        Some(value) if is_provider_alias_map(value) => value.as_object().cloned().unwrap_or_default(),
        Some(_) => {
            unsafe_ = true;
            Object::new()
        }
    };
    if !provider_alias_sources_are_inactive(&aliases, &providers) {
        unsafe_ = true;
        aliases = Object::new();
    }
    let mcp_servers = raw.get("mcpServers").map(without_retired_mcp_servers);
    let mcp_servers = match &mcp_servers {
        None => Vec::new(),
        Some(value) if mcp_server_list_guard(value) == Guard::Valid => value.as_array().cloned().unwrap_or_default(),
        Some(_) => {
            unsafe_ = true;
            Vec::new()
        }
    };
    let skills = match raw.get("skills") {
        None => Vec::new(),
        Some(value) if is_configured_skill_list(value) => value.as_array().cloned().unwrap_or_default(),
        Some(_) => {
            unsafe_ = true;
            Vec::new()
        }
    };
    let mut config = raw.clone();
    config.insert("providers", Value::Array(providers));
    config.insert("providerIdAliases", Value::Object(aliases));
    config.insert("mcpServers", Value::Array(mcp_servers));
    config.insert("skills", Value::Array(skills));
    NormalizedPortable { config, unsafe_ }
}
