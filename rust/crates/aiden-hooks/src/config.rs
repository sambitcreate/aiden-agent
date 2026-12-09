//! Parse and validate Claude-compatible hook configuration
//! (`main/services/hooks/hook-config.ts`).

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};

use crate::matcher::compile_hook_matcher;
use crate::types::{
    HookCommandHandler, HookDefinition, HookEvent, HookListing, HookScope, HookScopeKind, HookSource, HookStatus,
    ListingEvent,
};

pub const DEFAULT_HOOK_TIMEOUT_SECONDS: f64 = 30.0;
pub const MAX_HOOK_TIMEOUT_SECONDS: f64 = 120.0;
/// `async: true` hooks run in the background, so they may run longer.
pub const MAX_ASYNC_HOOK_TIMEOUT_SECONDS: f64 = 600.0;
pub const MAX_AGENT_HOOK_TIMEOUT_SECONDS: f64 = 30.0;
pub const MAX_HOOK_COMMAND_LENGTH: usize = 4096;
pub const MAX_HOOK_ENV_ALLOW: usize = 32;
/// Hooks per configuration file; more are reported, not loaded.
pub const MAX_HOOKS_PER_FILE: usize = 200;

static ENV_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_]{0,127}$").unwrap_or_else(|e| unreachable!("valid regex: {e}"))
});

/// Variables Aiden sets for every run; `envAllow` can not override them.
pub const RESERVED_HOOK_ENV_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "USER",
    "SHELL",
    "AIDEN_PROJECT_DIR",
    "AIDEN_HOOK_EVENT",
    "AIDEN_SESSION_ID",
    "AIDEN_HOOK_FILE",
    "CLAUDE_PROJECT_DIR",
];

const HANDLER_KEYS: &[&str] = &["type", "command", "timeout", "async", "failClosed", "envAllow", "statusMessage"];
const GROUP_KEYS: &[&str] = &["matcher", "hooks"];

const RUNNERS: &[&str] = &[
    "npx", "bunx", "node", "bun", "deno", "bash", "sh", "zsh", "python", "python3", "uv", "uvx", "ruby", "perl",
    "pnpm", "npm", "yarn", "exec", "env",
];

/// True when `value` is a known hook event name.
pub fn is_hook_event(value: &str) -> bool {
    HookEvent::parse(value).is_some()
}

fn scope_phrase(kind: HookScopeKind) -> &'static str {
    match kind {
        HookScopeKind::Global => "everywhere",
        HookScopeKind::Workspace => "a workspace",
        HookScopeKind::Chat => "a chat",
        HookScopeKind::Bot => "a Bot",
    }
}

/// Why `event` never fires for a hook saved in `scope`, or `None` when it can.
pub fn hook_event_scope_problem(event: HookEvent, scope_kind: HookScopeKind) -> Option<String> {
    let kinds = event.scope_kinds();
    if kinds.contains(&scope_kind) {
        return None;
    }
    let where_list: Vec<&str> =
        kinds.iter().copied().filter(|&k| k != HookScopeKind::Global).map(scope_phrase).collect();
    let list = if where_list.len() <= 1 {
        where_list.join("")
    } else {
        format!("{} or {}", where_list[..where_list.len() - 1].join(", "), where_list[where_list.len() - 1])
    };
    Some(format!("{event} hooks never run for {}; save it globally or for {list}.", scope_phrase(scope_kind)))
}

/// Normalize a path lexically (like Node's `path.resolve` on an absolute path, without filesystem access).
pub fn normalize_lexical_path(raw: &str) -> String {
    let path = Path::new(raw);
    let mut parts: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                } else if !matches!(parts.first(), Some(Component::RootDir | Component::Prefix(_))) {
                    parts.push(comp);
                }
            }
            other => parts.push(other),
        }
    }
    let mut out = PathBuf::new();
    for p in parts {
        out.push(p.as_os_str());
    }
    let s = out.to_string_lossy().into_owned();
    if s.is_empty() { ".".to_owned() } else { s }
}

/// Normalized workspace root: absolute, no trailing separator (except `/`).
pub fn normalize_workspace_root(root: &str) -> String {
    let resolved = normalize_lexical_path(root);
    if resolved.len() > 1 && resolved.ends_with('/') { resolved[..resolved.len() - 1].to_owned() } else { resolved }
}

pub fn normalize_hook_scope(scope: &HookScope) -> HookScope {
    match scope {
        HookScope::Workspace { workspace_root } => {
            HookScope::Workspace { workspace_root: normalize_workspace_root(workspace_root) }
        }
        other => other.clone(),
    }
}

/// Exact, stable key for persistence and digests.
pub fn hook_scope_key(scope: &HookScope) -> String {
    match scope {
        HookScope::Global => "global".to_owned(),
        HookScope::Workspace { workspace_root } => {
            format!("workspace:{}", normalize_workspace_root(workspace_root))
        }
        HookScope::Chat { chat_id } => format!("chat:{chat_id}"),
        HookScope::Bot { bot_id } => format!("bot:{bot_id}"),
    }
}

pub fn hook_scopes_equal(a: &HookScope, b: &HookScope) -> bool {
    hook_scope_key(a) == hook_scope_key(b)
}

/// The scopes that apply to one run, in dispatch order global -> workspace -> bot -> chat.
pub fn hook_scopes_for(workspace_root: Option<&str>, bot_id: Option<&str>, chat_id: Option<&str>) -> Vec<HookScope> {
    let mut scopes = vec![HookScope::Global];
    if let Some(root) = workspace_root
        && !root.is_empty()
    {
        scopes.push(HookScope::Workspace { workspace_root: normalize_workspace_root(root) });
    }
    if let Some(bot_id) = bot_id
        && !bot_id.is_empty()
    {
        scopes.push(HookScope::Bot { bot_id: bot_id.to_owned() });
    }
    if let Some(chat_id) = chat_id
        && !chat_id.is_empty()
    {
        scopes.push(HookScope::Chat { chat_id: chat_id.to_owned() });
    }
    scopes
}

fn sha256_hex(input: &[u8]) -> String {
    let digest = Sha256::digest(input);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        if write!(&mut out, "{b:02x}").is_err() {}
    }
    out
}

/// Short id-safe token for a scope, used in hook ids.
pub fn hook_scope_id_part(scope: &HookScope) -> String {
    if matches!(scope, HookScope::Global) {
        return "global".to_owned();
    }
    let kind = match scope.kind() {
        HookScopeKind::Global => "global",
        HookScopeKind::Workspace => "workspace",
        HookScopeKind::Chat => "chat",
        HookScopeKind::Bot => "bot",
    };
    let hash = sha256_hex(hook_scope_key(scope).as_bytes());
    format!("{kind}-{}", &hash[..12])
}

/// The longest a handler may run: 600 seconds for `async` hooks, 120 otherwise.
pub fn max_hook_timeout_seconds(runs_async: Option<bool>) -> f64 {
    if runs_async == Some(true) { MAX_ASYNC_HOOK_TIMEOUT_SECONDS } else { MAX_HOOK_TIMEOUT_SECONDS }
}

pub fn clamp_hook_timeout(seconds: Option<f64>, runs_async: Option<bool>) -> f64 {
    match seconds {
        Some(s) if s.is_finite() && s > 0.0 => s.min(max_hook_timeout_seconds(runs_async)),
        _ => DEFAULT_HOOK_TIMEOUT_SECONDS,
    }
}

fn json_number_from_f64(value: f64) -> Value {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Value::Number(Number::from(value as i64))
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// The dispatch key of a tool call's hooks.
pub fn tool_call_idempotency_key(prefix: &str, tool_call_id: &str, args: Option<&Value>) -> String {
    let serialized = args.and_then(|v| serde_json::to_string(v).ok()).unwrap_or_default();
    let hash = sha256_hex(serialized.as_bytes());
    format!("{prefix}:{tool_call_id}:{}", &hash[..16])
}

/// sha256 over everything that decides what a hook does.
pub fn hook_digest(
    event: &str,
    matcher: &str,
    handler: &HookCommandHandler,
    scope: &HookScope,
    configured_type: Option<&str>,
) -> String {
    let mut env_allow: Vec<String> =
        handler.env_allow.as_deref().unwrap_or(&[]).iter().cloned().collect::<BTreeSet<_>>().into_iter().collect();
    env_allow.sort();

    let mut obj = Map::new();
    obj.insert("v".to_owned(), Value::Number(Number::from(1)));
    obj.insert("event".to_owned(), Value::String(event.to_owned()));
    obj.insert("matcher".to_owned(), Value::String(matcher.to_owned()));
    obj.insert("type".to_owned(), Value::String(configured_type.unwrap_or(&handler.kind).to_owned()));
    obj.insert("command".to_owned(), Value::String(handler.command.clone()));
    obj.insert("timeout".to_owned(), json_number_from_f64(clamp_hook_timeout(handler.timeout, handler.runs_async)));
    obj.insert("failClosed".to_owned(), Value::Bool(handler.fail_closed == Some(true)));
    if handler.runs_async == Some(true) {
        obj.insert("async".to_owned(), Value::Bool(true));
    }
    obj.insert("envAllow".to_owned(), Value::Array(env_allow.into_iter().map(Value::String).collect()));
    obj.insert("scope".to_owned(), Value::String(hook_scope_key(scope)));

    let canonical = serde_json::to_string(&Value::Object(obj)).unwrap_or_default();
    sha256_hex(canonical.as_bytes())
}

/// Control and text-direction characters (tabs and newlines aside).
pub fn is_unsafe_display_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(cp,
        0x0000..=0x0008
        | 0x000b
        | 0x000c
        | 0x000e..=0x001f
        | 0x007f..=0x009f
        | 0x061c
        | 0x200e
        | 0x200f
        | 0x202a..=0x202e
        | 0x2028
        | 0x2029
        | 0x2066..=0x2069
    )
}

fn displayable_name(name: Option<&str>) -> Option<String> {
    let raw = name?;
    let cleaned: String =
        raw.chars().filter(|&c| !is_unsafe_display_char(c)).collect::<String>().trim().chars().take(60).collect();
    if cleaned.is_empty() { None } else { Some(cleaned) }
}

fn basename(token: &str) -> &str {
    Path::new(token).file_name().and_then(|s| s.to_str()).unwrap_or(token)
}

/// A short display name from the command: `~/.aiden/hooks/guard-shell.sh` -> `guard-shell`.
pub fn default_hook_name(command: &str) -> String {
    let tokens: Vec<String> = command.split_whitespace().map(|t| t.trim_matches(['"', '\'']).to_owned()).collect();
    let mut token = tokens.first().cloned().unwrap_or_default();
    let mut index = 0usize;
    while index + 1 < tokens.len() && (RUNNERS.contains(&basename(&token)) || token.contains('=')) {
        let next = &tokens[index + 1];
        if next.is_empty() || next.starts_with('-') {
            break;
        }
        token = next.clone();
        index += 1;
    }
    let base = basename(&token);
    let stripped = strip_short_extension(base);
    let mut name = String::new();
    let mut last_dash = false;
    for ch in stripped.chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '.' || ch == '-' {
            name.push(ch);
            last_dash = false;
        } else if !last_dash {
            name.push('-');
            last_dash = true;
        }
    }
    let trimmed = name.trim_matches('-');
    let chosen = if trimmed.is_empty() { "hook" } else { trimmed };
    chosen.chars().take(40).collect()
}

fn strip_short_extension(base: &str) -> &str {
    if let Some(dot) = base.rfind('.') {
        let ext = &base[dot + 1..];
        if (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            return &base[..dot];
        }
    }
    base
}

/// Result of validating one hook handler object.
#[derive(Debug, Clone)]
pub enum HandlerValidation {
    Ok { handler: HookCommandHandler, warnings: Vec<String> },
    Err { reason: String, configured_type: String, command: String },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ValidateHandlerOptions {
    pub max_timeout_seconds: Option<f64>,
}

fn describe_type(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => "unknown".to_owned(),
    }
}

/// Validate one raw JSON handler object.
pub fn validate_hook_handler(raw: &Value, options: ValidateHandlerOptions) -> HandlerValidation {
    let Some(record) = raw.as_object() else {
        return HandlerValidation::Err {
            reason: "The hook is not an object.".to_owned(),
            configured_type: "unknown".to_owned(),
            command: String::new(),
        };
    };
    let configured_type = describe_type(record.get("type"));
    let command_text = record.get("command").and_then(Value::as_str).unwrap_or("").to_owned();
    let fail = |reason: String| HandlerValidation::Err {
        reason,
        configured_type: configured_type.clone(),
        command: command_text.clone(),
    };

    if record.get("type").and_then(Value::as_str) != Some("command") {
        let reason = if record.get("type").is_none() {
            "The hook has no type; Aiden runs only \"command\" hooks.".to_owned()
        } else {
            format!("\"{configured_type}\" hooks are not supported in Aiden; only \"command\" hooks run.")
        };
        return fail(reason);
    }

    let is_async = match record.get("async") {
        None | Some(Value::Null) if !record.contains_key("async") => false,
        Some(Value::Bool(b)) => *b,
        _ => return fail("async must be true or false.".to_owned()),
    };

    let unknown: Vec<&str> = record.keys().map(String::as_str).filter(|k| !HANDLER_KEYS.contains(k)).collect();
    if !unknown.is_empty() {
        let s = if unknown.len() == 1 { "" } else { "s" };
        return fail(format!("Unsupported field{s}: {}.", unknown.join(", ")));
    }

    if command_text.trim().is_empty() {
        return fail("The hook has no command.".to_owned());
    }
    if command_text.chars().count() > MAX_HOOK_COMMAND_LENGTH {
        return fail(format!("The command is longer than {MAX_HOOK_COMMAND_LENGTH} characters."));
    }
    if command_text.contains('\0') {
        return fail("The command contains a NUL character.".to_owned());
    }
    if command_text.chars().any(is_unsafe_display_char) {
        return fail(
            "The command contains a control or text-direction character, which could hide what it runs.".to_owned(),
        );
    }

    let mut warnings = Vec::new();
    let mut timeout: Option<f64> = None;
    if let Some(raw_timeout) = record.get("timeout") {
        let Some(t) = raw_timeout.as_f64() else {
            return fail("The timeout must be a positive number of seconds.".to_owned());
        };
        if !t.is_finite() || t <= 0.0 {
            return fail("The timeout must be a positive number of seconds.".to_owned());
        }
        let maximum = max_hook_timeout_seconds(Some(is_async));
        let ceiling = options.max_timeout_seconds.map_or(maximum, |m| m.min(maximum));
        if options.max_timeout_seconds.is_some() && t > ceiling {
            return fail(format!("The timeout can be at most {ceiling} seconds."));
        }
        timeout = Some(t.min(maximum));
        if t > maximum {
            let suffix = if is_async { " for async hooks" } else { "" };
            warnings.push(format!("The timeout was lowered to Aiden's maximum of {maximum} seconds{suffix}."));
        }
    }

    let fail_closed = match record.get("failClosed") {
        None => false,
        Some(Value::Bool(b)) => *b,
        _ => return fail("failClosed must be true or false.".to_owned()),
    };
    if is_async && fail_closed {
        return fail("An async hook can not be failClosed: Aiden does not wait for it.".to_owned());
    }

    let mut env_allow: Option<Vec<String>> = None;
    if let Some(raw_env) = record.get("envAllow") {
        let Some(arr) = raw_env.as_array() else {
            return fail("envAllow must be a list of environment variable names.".to_owned());
        };
        let mut set = BTreeSet::new();
        for item in arr {
            let Some(name) = item.as_str() else {
                return fail("envAllow must be a list of environment variable names.".to_owned());
            };
            if !ENV_NAME.is_match(name) {
                return fail("envAllow must be a list of environment variable names.".to_owned());
            }
            set.insert(name.to_owned());
        }
        if set.len() > MAX_HOOK_ENV_ALLOW {
            return fail(format!("envAllow can name at most {MAX_HOOK_ENV_ALLOW} variables."));
        }
        let reserved: Vec<&str> =
            set.iter().map(String::as_str).filter(|name| RESERVED_HOOK_ENV_NAMES.contains(name)).collect();
        if !reserved.is_empty() {
            return fail(format!("envAllow can not name variables Aiden sets: {}.", reserved.join(", ")));
        }
        if !set.is_empty() {
            env_allow = Some(set.into_iter().collect());
        }
    }

    let handler = HookCommandHandler {
        kind: "command".to_owned(),
        command: command_text,
        timeout,
        runs_async: if is_async { Some(true) } else { None },
        fail_closed: if fail_closed { Some(true) } else { None },
        env_allow,
    };
    HandlerValidation::Ok { handler, warnings }
}

/// Result of parsing a hooks JSON file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedHooksFile {
    pub hooks: Vec<HookListing>,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
}

/// Options for parsing a hooks config document.
#[derive(Debug, Clone)]
pub struct ParseHooksOptions {
    pub scope: HookScope,
    pub source: HookSource,
    pub id_prefix: String,
}

fn unknown_event_reason(configured_event: &str) -> String {
    if configured_event == "WorktreeCreate" {
        return "Claude Code's WorktreeCreate replaces how a worktree is created, which Aiden doesn't support. Aiden's WorktreeSetup runs after it creates one.".to_owned();
    }
    format!("\"{configured_event}\" is not an event Aiden supports.")
}

/// Parse a whole `{ "hooks": { ... } }` JSON value.
pub fn parse_hooks_config(raw: &Value, options: &ParseHooksOptions) -> ParsedHooksFile {
    let mut result = ParsedHooksFile::default();
    let Some(document) = raw.as_object() else {
        result.problems.push("The hooks file must be a JSON object with a \"hooks\" field.".to_owned());
        return result;
    };
    let ignored: Vec<&str> = document.keys().map(String::as_str).filter(|&k| k != "hooks" && k != "$schema").collect();
    if !ignored.is_empty() {
        let s = if ignored.len() == 1 { "" } else { "s" };
        result.warnings.push(format!("Ignored top-level field{s}: {}.", ignored.join(", ")));
    }
    let Some(events_val) = document.get("hooks") else {
        return result;
    };
    let Some(events) = events_val.as_object() else {
        result.problems.push("\"hooks\" must be an object keyed by event name.".to_owned());
        return result;
    };
    let scope = normalize_hook_scope(&options.scope);
    for (configured_event, groups_val) in events {
        let known = HookEvent::parse(configured_event);
        let Some(groups) = groups_val.as_array() else {
            result.problems.push(format!("\"{configured_event}\" must be a list of matcher groups."));
            continue;
        };
        for (group_index, group) in groups.iter().enumerate() {
            let group_record = group.as_object();
            let matcher = group_record.and_then(|g| g.get("matcher")).and_then(Value::as_str).unwrap_or("").to_owned();
            let handlers = group_record.and_then(|g| g.get("hooks")).and_then(Value::as_array);
            let (Some(group_record), Some(handlers)) = (group_record, handlers) else {
                result
                    .problems
                    .push(format!("\"{configured_event}\" group {} needs a \"hooks\" list.", group_index + 1));
                continue;
            };
            let mut group_reason: Option<String> = None;
            if let Some(m) = group_record.get("matcher")
                && !m.is_string()
            {
                group_reason = Some("The matcher must be a string.".to_owned());
            }
            let extra_group_keys: Vec<&str> =
                group_record.keys().map(String::as_str).filter(|k| !GROUP_KEYS.contains(k)).collect();
            if group_reason.is_none() && !extra_group_keys.is_empty() {
                let s = if extra_group_keys.len() == 1 { "" } else { "s" };
                group_reason = Some(format!("Unsupported field{s}: {}.", extra_group_keys.join(", ")));
            }
            if group_reason.is_none()
                && let Some(err) = compile_hook_matcher(Some(&matcher)).reason()
            {
                group_reason = Some(err.to_owned());
            }
            for (handler_index, raw_handler) in handlers.iter().enumerate() {
                if result.hooks.len() >= MAX_HOOKS_PER_FILE {
                    if !result.problems.iter().any(|p| p.starts_with("More than")) {
                        result
                            .problems
                            .push(format!("More than {MAX_HOOKS_PER_FILE} hooks; the rest were not loaded."));
                    }
                    continue;
                }
                let id = format!("{}:{configured_event}:{group_index}.{handler_index}", options.id_prefix);
                let validation = validate_hook_handler(raw_handler, ValidateHandlerOptions::default());
                let (handler, configured_type, val_reason) = match validation {
                    HandlerValidation::Ok { handler, warnings } => {
                        result.warnings.extend(warnings);
                        (handler, "command".to_owned(), None)
                    }
                    HandlerValidation::Err { reason, configured_type, command } => {
                        (HookCommandHandler::command(command), configured_type, Some(reason))
                    }
                };
                let reason = match known {
                    None => Some(unknown_event_reason(configured_event)),
                    Some(ev) => group_reason
                        .clone()
                        .or_else(|| val_reason.or_else(|| hook_event_scope_problem(ev, scope.kind()))),
                };
                let name_seed =
                    if handler.command.is_empty() { configured_type.as_str() } else { handler.command.as_str() };
                let digest = hook_digest(configured_event, &matcher, &handler, &scope, Some(&configured_type));
                let status = if reason.is_some() { HookStatus::Unsupported } else { HookStatus::WaitingForApproval };
                result.hooks.push(HookListing {
                    id,
                    name: default_hook_name(name_seed),
                    event: known.map_or(ListingEvent::Unknown, ListingEvent::Known),
                    configured_event: configured_event.clone(),
                    configured_type,
                    matcher: matcher.clone(),
                    handler,
                    scope: scope.clone(),
                    source: options.source,
                    digest,
                    status,
                    unsupported_reason: reason,
                    last_run: None,
                    script_files: None,
                    script_coverage: None,
                });
            }
        }
    }
    result
}

/// Parse JSON text; a syntax error becomes a problem rather than a throw.
pub fn parse_hooks_config_text(text: &str, options: &ParseHooksOptions) -> ParsedHooksFile {
    match serde_json::from_str::<Value>(text) {
        Ok(raw) => parse_hooks_config(&raw, options),
        Err(error) => ParsedHooksFile {
            hooks: Vec::new(),
            problems: vec![format!("The hooks file is not valid JSON: {error}")],
            warnings: Vec::new(),
        },
    }
}

/// Build a definition for a single handler (Settings or agent entries).
pub fn hook_definition_for(
    id: impl Into<String>,
    name: Option<&str>,
    event: HookEvent,
    matcher: Option<&str>,
    handler: HookCommandHandler,
    scope: &HookScope,
    source: HookSource,
) -> HookDefinition {
    let scope = normalize_hook_scope(scope);
    let matcher = matcher.unwrap_or("").to_owned();
    let name = displayable_name(name).unwrap_or_else(|| default_hook_name(&handler.command));
    let digest = hook_digest(event.as_str(), &matcher, &handler, &scope, None);
    HookDefinition { id: id.into(), name, event, matcher, handler, scope, source, digest }
}
