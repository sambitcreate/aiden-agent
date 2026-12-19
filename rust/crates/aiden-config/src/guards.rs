//! Shape guards over raw documents (`portable-config-core.ts:163-460`,
//! `skill-config-limits.ts`, `workspace-capabilities.ts`).
//!
//! Provider, MCP and skill semantics belong to the providers and settings specs; storage ports
//! the guards that decide what a store loads and whether a write is safe. Validators this port
//! does not carry yet (`validateMcpServerMetadata`, `validateLocalClassifierPreference`,
//! `parseCustomModelOptions`, `normalizeProviderArtwork`) are not approximated: a value that would
//! need one is reported as [`Guard::Unported`], and callers treat it as "do not write".

use std::collections::HashSet;

use aiden_json::guards::as_string;
use aiden_json::{Object, Value};
use aiden_shared::js;
use aiden_shared::skill_provenance::normalize_safe_skill_text;

/// `MAX_CONFIG_ID_LENGTH` (UTF-16 units).
pub const MAX_CONFIG_ID_LENGTH: usize = 256;
/// `MAX_PROVIDER_ALIAS_COUNT`.
pub const MAX_PROVIDER_ALIAS_COUNT: usize = 4_096;
/// `MAX_PROVIDER_ALIAS_DEPTH`.
pub const MAX_PROVIDER_ALIAS_DEPTH: usize = 256;
/// `SLASH_LIMITS.catalogEntries` (`CONFIGURED_SKILL_LIMITS.entries`).
pub const CONFIGURED_SKILL_ENTRIES: usize = 500;
/// `CONFIGURED_SKILL_LIMITS.aggregateBytes`.
pub const CONFIGURED_SKILL_AGGREGATE_BYTES: usize = 16 * 1024 * 1024;
/// `SLASH_LIMITS.instructionBytes`.
pub const SKILL_INSTRUCTION_BYTES: usize = 256 * 1024;
/// `SLASH_LIMITS.safeNameCharacters`.
pub const SAFE_NAME_CHARACTERS: usize = 80;
/// `SLASH_LIMITS.safeDescriptionCharacters`.
pub const SAFE_DESCRIPTION_CHARACTERS: usize = 240;
/// `WORKSPACE_OFF_LIST_LIMIT`.
pub const WORKSPACE_OFF_LIST_LIMIT: usize = 500;

/// A three-way guard result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// The value passes.
    Valid,
    /// The value fails.
    Invalid,
    /// Deciding needs a validator this port does not carry yet.
    Unported,
}

impl Guard {
    fn and(self, other: impl FnOnce() -> Guard) -> Guard {
        match self {
            Guard::Invalid => Guard::Invalid,
            Guard::Valid => other(),
            Guard::Unported => match other() {
                Guard::Invalid => Guard::Invalid,
                _ => Guard::Unported,
            },
        }
    }
}

fn from_bool(ok: bool) -> Guard {
    if ok { Guard::Valid } else { Guard::Invalid }
}

/// JS `string.length`.
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn str_of<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.get(key).and_then(Value::as_str)
}

fn optional_is(o: &Object, key: &str, check: impl Fn(&Value) -> bool) -> bool {
    o.get(key).is_none_or(check)
}

/// `isStringMap`.
pub fn is_string_map(value: &Value) -> bool {
    value.as_object().is_some_and(|o| o.values().all(|v| v.as_str().is_some()))
}

fn is_finite_number(value: &Value) -> bool {
    value.as_f64().is_some_and(f64::is_finite)
}

/// `isWorktreeIndex`.
pub fn is_worktree_index(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| js::is_safe_integer(n) && n >= 0.0)
}

fn is_absolute(value: &Value) -> bool {
    value.as_str().is_some_and(|s| s.starts_with('/'))
}

/// `isProvisionedWorktreeFile`.
pub fn is_provisioned_worktree_file(value: &Value) -> bool {
    let Some(entry) = value.as_str() else { return false };
    let len = js_len(entry);
    len > 0
        && len <= 512
        && !entry.starts_with('/')
        && !entry.contains('\\')
        && !entry.contains('\0')
        && posix_normalize(entry) == entry
        && entry != "."
        && entry != ".."
        && !entry.starts_with("../")
}

/// `path.posix.normalize` for a relative path.
fn posix_normalize(path: &str) -> String {
    let trailing = path.ends_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|p| *p != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            p => out.push(p),
        }
    }
    let mut joined = out.join("/");
    if joined.is_empty() {
        joined.push('.');
    }
    if trailing && joined != "." {
        joined.push('/');
    }
    joined
}

/// `isManagedWorktree`.
pub fn is_managed_worktree(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return false };
    is_absolute(o.get("repositoryPath").unwrap_or(&Value::Null))
        && is_absolute(o.get("worktreePath").unwrap_or(&Value::Null))
        && str_of(o, "branch").is_some()
        && str_of(o, "createdFromHead").is_some()
        && optional_is(o, "worktreeGitDir", is_absolute)
        && optional_is(o, "ownershipToken", |v| v.as_str().is_some())
        && optional_is(o, "worktreeDevice", is_worktree_index)
        && optional_is(o, "worktreeInode", is_worktree_index)
        && optional_is(o, "provisionedFiles", |v| {
            v.as_array().is_some_and(|a| a.len() <= 4_096 && a.iter().all(is_provisioned_worktree_file))
        })
}

/// `isWorkspace` (`portable-config-core.ts:314`).
pub fn is_workspace(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return false };
    str_of(o, "id").is_some_and(|id| !js::trim(id).is_empty())
        && str_of(o, "name").is_some()
        && matches!(str_of(o, "permission"), Some("full" | "ask" | "none"))
        && optional_is(o, "memoryEnabled", |v| v.as_bool().is_some())
        && o.get("createdAt").is_some_and(is_finite_number)
        && o.get("updatedAt").is_some_and(is_finite_number)
        && optional_is(o, "folderPath", is_absolute)
        && optional_is(o, "managedWorktree", is_managed_worktree)
}

/// `hasUniqueIds` over records with a string `id`.
pub fn has_unique_ids(values: &[Value]) -> bool {
    let mut seen = HashSet::new();
    values.iter().all(|v| seen.insert(v.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()))
}

/// `isConfiguredSkill`.
pub fn is_configured_skill(value: &Value) -> bool {
    let Some(o) = value.as_object() else { return false };
    let (Some(id), Some(name), Some(description), Some(instructions)) =
        (str_of(o, "id"), str_of(o, "name"), str_of(o, "description"), str_of(o, "instructions"))
    else {
        return false;
    };
    if js::trim(id).is_empty()
        || js_len(id) > MAX_CONFIG_ID_LENGTH
        || o.get("enabled").and_then(Value::as_bool).is_none()
        || instructions.len() > SKILL_INSTRUCTION_BYTES
    {
        return false;
    }
    normalize_safe_skill_text(Some(name), "skill name", SAFE_NAME_CHARACTERS, false).is_ok()
        && normalize_safe_skill_text(Some(description), "skill description", SAFE_DESCRIPTION_CHARACTERS, true).is_ok()
}

/// `parseSkill` (`main/handlers/phase2-parse.ts`): a skill from the editor as the record to save,
/// with its optional fields defaulted and unknown ones dropped.
pub fn parse_skill(value: &Value) -> Result<Value, String> {
    let Some(input) = value.as_object() else { return Err("Invalid skill payload.".to_owned()) };
    let required = |key: &str| as_string(input.get(key), key).map_err(|error| error.to_string());
    let id = required("id")?;
    if js::trim(id).is_empty() {
        return Err("Expected non-empty string for \"id\".".to_owned());
    }
    if js_len(id) > MAX_CONFIG_ID_LENGTH {
        return Err(format!("Expected \"id\" to be at most {MAX_CONFIG_ID_LENGTH} characters."));
    }
    let skill = aiden_json::json!({
        "id": id,
        "name": required("name")?,
        "description": str_of(input, "description").unwrap_or_default(),
        "instructions": str_of(input, "instructions").unwrap_or_default(),
        "enabled": input.get("enabled").and_then(Value::as_bool).unwrap_or(true)
    });
    if !is_configured_skill(&skill) {
        return Err("Skill payload exceeds Aiden's configured-skill safety limits.".to_owned());
    }
    Ok(skill)
}

/// `isConfiguredSkillList`.
pub fn is_configured_skill_list(value: &Value) -> bool {
    let Some(list) = value.as_array() else { return false };
    if list.len() > CONFIGURED_SKILL_ENTRIES {
        return false;
    }
    let mut ids = HashSet::new();
    let mut aggregate = 0usize;
    for candidate in list {
        if !is_configured_skill(candidate) {
            return false;
        }
        let o = candidate
            .as_object()
            .map(|o| ["id", "name", "description", "instructions"].map(|k| str_of(o, k).unwrap_or_default()));
        let Some([id, name, description, instructions]) = o else { return false };
        if !ids.insert(id.to_owned()) {
            return false;
        }
        aggregate += id.len() + name.len() + description.len() + instructions.len();
        if aggregate > CONFIGURED_SKILL_AGGREGATE_BYTES {
            return false;
        }
    }
    true
}

fn alias_resolutions_ok(aliases: &Object) -> bool {
    use std::collections::HashMap;
    fn visit(
        aliases: &Object,
        source: &str,
        depth: usize,
        resolved: &mut HashMap<String, usize>,
        resolving: &mut HashSet<String>,
    ) -> Option<usize> {
        if let Some(d) = resolved.get(source) {
            return Some(*d);
        }
        if depth > MAX_PROVIDER_ALIAS_DEPTH || resolving.contains(source) {
            return None;
        }
        let Some(target) = aliases.get(source).and_then(Value::as_str) else { return Some(0) };
        resolving.insert(source.to_owned());
        let downstream = visit(aliases, target, depth + 1, resolved, resolving);
        resolving.remove(source);
        let d = downstream?;
        if d + 1 > MAX_PROVIDER_ALIAS_DEPTH {
            return None;
        }
        resolved.insert(source.to_owned(), d + 1);
        Some(d + 1)
    }
    let mut resolved = HashMap::new();
    let mut resolving = HashSet::new();
    aliases.keys().all(|source| visit(aliases, source, 0, &mut resolved, &mut resolving).is_some())
}

/// `resolvedProviderAliasRoutes`: every alias source with its terminal target and depth, in
/// the order the resolver settles them (deepest links of a chain first); empty when the graph
/// loops or runs too deep.
pub fn resolved_provider_alias_routes(aliases: &Object) -> Vec<(String, String, usize)> {
    fn visit(
        aliases: &Object,
        source: &str,
        depth: usize,
        resolved: &mut Vec<(String, String, usize)>,
        resolving: &mut HashSet<String>,
    ) -> Option<(String, usize)> {
        if let Some((_, terminal, d)) = resolved.iter().find(|(s, _, _)| s == source) {
            return Some((terminal.clone(), *d));
        }
        if depth > MAX_PROVIDER_ALIAS_DEPTH || resolving.contains(source) {
            return None;
        }
        let Some(target) = aliases.get(source).and_then(Value::as_str) else { return Some((source.to_owned(), 0)) };
        resolving.insert(source.to_owned());
        let downstream = visit(aliases, target, depth + 1, resolved, resolving);
        resolving.remove(source);
        let (terminal, d) = downstream?;
        if d + 1 > MAX_PROVIDER_ALIAS_DEPTH {
            return None;
        }
        resolved.push((source.to_owned(), terminal.clone(), d + 1));
        Some((terminal, d + 1))
    }
    let mut resolved = Vec::new();
    let mut resolving = HashSet::new();
    for source in aliases.keys() {
        if visit(aliases, source, 0, &mut resolved, &mut resolving).is_none() {
            return Vec::new();
        }
    }
    resolved
}

/// `isProviderAliasMap`.
pub fn is_provider_alias_map(value: &Value) -> bool {
    if !is_string_map(value) {
        return false;
    }
    let Some(aliases) = value.as_object() else { return false };
    if aliases.len() > MAX_PROVIDER_ALIAS_COUNT {
        return false;
    }
    for (source, target) in aliases.iter() {
        let target = target.as_str().unwrap_or_default();
        if js::trim(source).is_empty()
            || js::trim(target).is_empty()
            || js_len(source) > MAX_CONFIG_ID_LENGTH
            || js_len(target) > MAX_CONFIG_ID_LENGTH
            || source == target
        {
            return false;
        }
    }
    alias_resolutions_ok(aliases)
}

/// `resolveProviderAlias`: the terminal id for `provider_id`, or `None` when it is not aliased
/// (or the chain loops or runs too deep).
pub fn resolve_provider_alias(aliases: &Object, provider_id: &str) -> Option<String> {
    let mut cursor = provider_id.to_owned();
    let mut visited = HashSet::new();
    let mut depth = 0;
    while let Some(target) = aliases.get(&cursor).and_then(Value::as_str) {
        if !visited.insert(cursor.clone()) || depth >= MAX_PROVIDER_ALIAS_DEPTH {
            return None;
        }
        cursor = target.to_owned();
        depth += 1;
    }
    (cursor != provider_id).then_some(cursor)
}

/// `providerAliasSourcesAreInactive`.
pub fn provider_alias_sources_are_inactive(aliases: &Object, providers: &[Value]) -> bool {
    let active: HashSet<&str> = providers.iter().filter_map(|p| p.get("id").and_then(Value::as_str)).collect();
    aliases.keys().all(|source| !active.contains(source.as_str()))
}

/// `MAX_PROVIDER_BASE_URL_LENGTH`.
pub const MAX_PROVIDER_BASE_URL_LENGTH: usize = 4_096;

/// `isProviderBaseUrl`: http(s), a host, and no credentials, query or fragment.
pub fn is_provider_base_url(value: &Value) -> bool {
    let Some(text) = value.as_str() else { return false };
    if js::trim(text).is_empty() || js_len(text) > MAX_PROVIDER_BASE_URL_LENGTH {
        return false;
    }
    let Ok(url) = url::Url::parse(text) else { return false };
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty)
}

/// `isPortableProvider`. Fields that need an unported validator report [`Guard::Unported`].
pub fn portable_provider_guard(value: &Value) -> Guard {
    let Some(o) = value.as_object() else { return Guard::Invalid };
    let base = from_bool(
        str_of(o, "id").is_some_and(|id| !js::trim(id).is_empty() && js_len(id) <= MAX_CONFIG_ID_LENGTH)
            && matches!(str_of(o, "kind"), Some("openai" | "anthropic"))
            && str_of(o, "label").is_some_and(|l| !js::trim(l).is_empty())
            && o.get("baseUrl").is_some_and(is_provider_base_url)
            && o.get("needsKey").and_then(Value::as_bool).is_some()
            && optional_is(o, "defaultModel", |v| v.as_str().is_some())
            && optional_is(o, "deployment", |v| matches!(v.as_str(), Some("local" | "hosted")))
            && optional_is(o, "isPreset", |v| v.as_bool().is_some())
            && optional_is(o, "isBuiltin", |v| v.as_bool().is_some()),
    );
    base.and(|| {
        let needs_validator =
            ["customModelOptions", "artwork", "llamaCppClassifierEnabled"].iter().any(|k| o.contains_key(k));
        if needs_validator { Guard::Unported } else { Guard::Valid }
    })
}

/// `isPortableProviderList`.
pub fn portable_provider_list_guard(value: &Value) -> Guard {
    let Some(list) = value.as_array() else { return Guard::Invalid };
    let mut result = from_bool(has_unique_ids(list));
    for provider in list {
        result = result.and(|| portable_provider_guard(provider));
    }
    result
}

/// `isMcpServer`, minus `validateMcpServerMetadata` (reported as [`Guard::Unported`] when a
/// field it checks is present).
pub fn mcp_server_guard(value: &Value) -> Guard {
    let Some(o) = value.as_object() else { return Guard::Invalid };
    let base = from_bool(
        str_of(o, "id").is_some_and(|id| !js::trim(id).is_empty() && js_len(id) <= MAX_CONFIG_ID_LENGTH)
            && str_of(o, "name").is_some()
            && matches!(str_of(o, "transport"), Some("stdio" | "http"))
            && o.get("enabled").and_then(Value::as_bool).is_some()
            && optional_is(o, "command", |v| v.as_str().is_some())
            && optional_is(o, "args", |v| v.as_array().is_some_and(|a| a.iter().all(|x| x.as_str().is_some())))
            && optional_is(o, "env", is_string_map)
            && optional_is(o, "url", |v| v.as_str().is_some())
            && optional_is(o, "headers", is_string_map)
            && optional_is(o, "oauth", |v| v.as_bool().is_some())
            && optional_is(o, "presetId", |v| v.as_str().is_some()),
    );
    base.and(|| {
        if let Some(metadata) = o.get("authServerMetadataUrl")
            && !mcp_oauth_metadata_url_valid(o, metadata)
        {
            return Guard::Invalid;
        }
        let needs_validator =
            ["oauthClientId", "oauthClientSecret", "description", "authProvider", "exposure", "hiddenTools"]
                .iter()
                .any(|k| o.contains_key(k));
        match o.get("oauth").and_then(Value::as_bool) {
            Some(true) if needs_validator => Guard::Unported,
            _ if needs_validator => Guard::Unported,
            _ => Guard::Valid,
        }
    })
}

fn is_mcp_loopback_host(host: &str) -> bool {
    if matches!(host, "localhost") || host.ends_with(".localhost") {
        return true;
    }
    let Some(rest) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).or(Some(host)) else {
        return false;
    };
    if rest == "::1" {
        return true;
    }
    let octets: Vec<u8> = rest.split('.').filter_map(|part| part.parse().ok()).collect();
    octets.len() == 4 && (octets[0] == 127 || octets[0] == 0)
}

fn is_mcp_loopback_service_url(text: &str) -> bool {
    url::Url::parse(text).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(is_mcp_loopback_host)
    })
}

/// `mcpOAuthMetadataUrlForServer` + `parseMcpOAuthMetadataUrl`: an explicit OAuth authority for a
/// custom remote OAuth server, HTTPS (or HTTP on a loopback service).
fn mcp_oauth_metadata_url_valid(server: &Object, value: &Value) -> bool {
    if server.get("transport").and_then(Value::as_str) == Some("stdio")
        || server.get("oauth").and_then(Value::as_bool) != Some(true)
        || server.get("presetId").is_some()
    {
        return false;
    }
    let Some(text) = value.as_str() else { return false };
    if text.is_empty()
        || js_len(text) > 2048
        || js::trim(text) != text
        || text.chars().any(|c| c <= ' ' || c == '\u{7f}')
    {
        return false;
    }
    let Ok(url) = url::Url::parse(text) else { return false };
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return false;
    }
    let allow_loopback = server
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|service| !service.trim().is_empty() && is_mcp_loopback_service_url(service));
    if allow_loopback {
        url.scheme() == "https" || (url.scheme() == "http" && url.host_str().is_some_and(is_mcp_loopback_host))
    } else {
        url.scheme() == "https" && url.host_str().is_some_and(|host| !is_mcp_loopback_host(host))
    }
}

/// `isMcpServerList`.
pub fn mcp_server_list_guard(value: &Value) -> Guard {
    let Some(list) = value.as_array() else { return Guard::Invalid };
    let mut result = from_bool(has_unique_ids(list));
    for server in list {
        result = result.and(|| mcp_server_guard(server));
    }
    result
}

/// Maps an off-list entry to its canonical form, or rejects it.
pub type Canonicalize<'a> = &'a dyn Fn(&str) -> Option<String>;

/// `normalizeWorkspaceOffList`; `canonicalize` is `canonicalSkillIdentity` for skills.
pub fn normalize_off_list(value: Option<&Value>, canonicalize: Option<Canonicalize<'_>>) -> Option<Vec<String>> {
    let list = value?.as_array()?;
    let mut entries: Vec<String> = Vec::new();
    for raw in list {
        let Some(raw) = raw.as_str() else { continue };
        let candidate = if canonicalize.is_some() { js::trim(raw) } else { raw };
        if js::trim(candidate).is_empty() || js_len(candidate) > 256 {
            continue;
        }
        let entry = match canonicalize {
            Some(f) => match f(candidate) {
                Some(e) => e,
                None => continue,
            },
            None => candidate.to_owned(),
        };
        if !entry.is_empty() && !entries.contains(&entry) {
            entries.push(entry);
        }
        if entries.len() >= WORKSPACE_OFF_LIST_LIMIT {
            break;
        }
    }
    if entries.is_empty() {
        return None;
    }
    entries.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    Some(entries)
}

/// `canonicalSkillIdentity`: the safe skill name, NFKC, lower-cased.
pub fn canonical_skill_identity(value: &str) -> Option<String> {
    let safe = normalize_safe_skill_text(Some(value), "skill name", SAFE_NAME_CHARACTERS, false).ok()?;
    let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(&safe).into_owned();
    Some(nfkc.to_lowercase())
}

/// `typeof value === "string" && path.isAbsolute(value)`.
pub fn is_absolute_path(value: &Value) -> bool {
    is_absolute(value)
}

#[cfg(test)]
mod tests {
    use aiden_json::json;

    use super::*;

    #[test]
    fn alias_chains_resolve_and_cycles_fail() {
        assert!(is_provider_alias_map(&json!({ "a": "b", "b": "c" })));
        assert!(!is_provider_alias_map(&json!({ "a": "b", "b": "a" })));
        assert!(!is_provider_alias_map(&json!({ "a": "a" })));
        let aliases = json!({ "a": "b", "b": "c" });
        assert_eq!(resolve_provider_alias(aliases.as_object().unwrap(), "a").as_deref(), Some("c"));
        assert_eq!(resolve_provider_alias(aliases.as_object().unwrap(), "c"), None);
    }

    #[test]
    fn provider_urls_reject_credentials_and_url_state() {
        assert!(is_provider_base_url(&json!("http://10.0.0.4:8000/v1")));
        assert!(!is_provider_base_url(&json!("https://user:pw@example.com/v1")));
        assert!(!is_provider_base_url(&json!("https://example.com/v1?key=1")));
        assert!(!is_provider_base_url(&json!("https://example.com/v1#x")));
        assert!(!is_provider_base_url(&json!("ftp://example.com")));
    }

    #[test]
    fn posix_normalize_matches_node() {
        assert_eq!(posix_normalize("a/./b"), "a/b");
        assert_eq!(posix_normalize("a/../b"), "b");
        assert_eq!(posix_normalize("a//b/"), "a/b/");
        assert!(is_provisioned_worktree_file(&json!(".env.local")));
        assert!(!is_provisioned_worktree_file(&json!("a/../b")));
    }
}
