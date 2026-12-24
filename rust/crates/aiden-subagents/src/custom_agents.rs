//! Custom Markdown subagent definitions, trust store, per-agent bounded `MEMORY.md` store,
//! and refinement overlay validator (`agent-definition-core.ts`, `agent-trust-store.ts`,
//! `agent-memory-store.ts`, `agent-refinement-validator.ts`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::model_selection::{is_generation_thinking_level, is_subagent_model_key};
use crate::safe_text::sanitize_subagent_text;
use crate::wire::{SubagentContextModeV2, SubagentRole};

pub const MAX_CUSTOM_AGENT_FILE_BYTES: usize = 32 * 1024;
pub const MAX_CUSTOM_AGENT_BODY_BYTES: usize = 16 * 1024;
pub const MAX_CUSTOM_AGENT_NAME_CHARS: usize = 64;
pub const MAX_CUSTOM_AGENT_DESCRIPTION_CHARS: usize = 240;
pub const MAX_CUSTOM_AGENT_TURNS: u32 = 128;

pub const SUBAGENT_MEMORY_DIRNAME: &str = "subagent-memory";
pub const SUBAGENT_MEMORY_FILENAME: &str = "MEMORY.md";
pub const SUBAGENT_MEMORY_MAX_BYTES: usize = 16 * 1024;
pub const SUBAGENT_MEMORY_MAX_LINES: usize = 200;
pub const SUBAGENT_MEMORY_MAX_ENTRIES: usize = 80;
pub const SUBAGENT_MEMORY_MAX_ENTRY_CHARS: usize = 500;

pub const MAX_SUBAGENT_REFINEMENT_CHARS: usize = 2_000;
pub const MAX_SUBAGENT_REFINEMENT_BYTES: usize = 8 * 1024;
pub const MAX_SUBAGENT_REFINEMENT_LINES: usize = 60;
pub const MAX_SUBAGENT_REFINEMENT_SUMMARY_CHARS: usize = 160;

const ALLOWED_FRONTMATTER_KEYS: &[&str] = &[
    "name",
    "description",
    "baseRole",
    "maxTurns",
    "defaultContext",
    "capabilities",
    "tools",
    "model",
    "effort",
    "memory",
];
const ALLOWED_CAPABILITY_KEYS: &[&str] = &["workspaceRead", "workspaceWrite", "shell", "web", "delegate"];
const READ_TOOLS: &[&str] = &["read_file", "list_dir", "glob", "grep"];
const IMPLEMENTER_TOOLS: &[&str] = &["read_file", "list_dir", "glob", "grep", "write_file", "edit_file", "run_command"];

/// `MAX_CUSTOM_AGENT_FILES_PER_ROOT`.
pub const MAX_CUSTOM_AGENT_FILES_PER_ROOT: usize = 64;
/// `MAX_CUSTOM_AGENT_DISCOVERY_DEPTH`.
pub const MAX_CUSTOM_AGENT_DISCOVERY_DEPTH: usize = 2;
const FORBIDDEN_PROTO_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn has_disallowed_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| {
        let cp = c as u32;
        matches!(
            cp,
            0x00..=0x08
                | 0x0b
                | 0x0c
                | 0x0e..=0x1f
                | 0x7f..=0x9f
                | 0x061c
                | 0x200e
                | 0x200f
                | 0x2028..=0x202e
                | 0x2066..=0x2069
        )
    })
}

pub fn is_valid_custom_agent_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_CUSTOM_AGENT_NAME_CHARS
        && (value.as_bytes()[0].is_ascii_lowercase() || value.as_bytes()[0].is_ascii_digit())
        && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Optional narrow-only capability flags declared in custom agent frontmatter.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomAgentCapabilitiesDeclaration {
    pub workspace_read: Option<bool>,
    pub workspace_write: Option<bool>,
    pub shell: Option<bool>,
    pub web: Option<bool>,
    pub delegate: Option<bool>,
}

impl CustomAgentCapabilitiesDeclaration {
    /// The flags the file sets, by front-matter name, in `CUSTOM_AGENT_CAPABILITY_KEYS` order.
    pub fn declared(&self) -> Vec<(&'static str, bool)> {
        [
            ("workspaceRead", self.workspace_read),
            ("workspaceWrite", self.workspace_write),
            ("shell", self.shell),
            ("web", self.web),
            ("delegate", self.delegate),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|on| (name, on)))
        .collect()
    }
}

/// Parsed, validated custom Markdown subagent definition (`ParsedCustomSubagentDefinition`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedCustomSubagentDefinition {
    pub name: String,
    pub description: String,
    pub base_role: SubagentRole,
    pub max_turns: Option<u32>,
    pub default_context: Option<SubagentContextModeV2>,
    pub capabilities: Option<CustomAgentCapabilitiesDeclaration>,
    pub tools: Option<Vec<String>>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub memory_enabled: Option<bool>,
    pub prompt_body: String,
    pub digest: String,
    pub shadows_builtin: bool,
}

fn parse_role_str(s: &str) -> Option<SubagentRole> {
    match s {
        "scout" => Some(SubagentRole::Scout),
        "planner" => Some(SubagentRole::Planner),
        "reviewer" => Some(SubagentRole::Reviewer),
        "implementer" => Some(SubagentRole::Implementer),
        _ => None,
    }
}

fn strip_yaml_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let (mut in_single, mut in_double, mut escaped) = (false, false, false);
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' && (i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
            return raw[..i].trim_end();
        }
    }
    raw.trim_end()
}

fn parse_yaml_scalar_str(raw: &str) -> Result<String, String> {
    let val = strip_yaml_comment(raw).trim();
    if val.is_empty() {
        return Err("YAML scalar value cannot be empty.".to_owned());
    }
    if val.starts_with('&')
        || val.starts_with('*')
        || val.starts_with('!')
        || val.starts_with('{')
        || val.starts_with('|')
        || val.starts_with('>')
    {
        return Err("Unsupported YAML construct (anchors, aliases, tags, flow maps, or block scalars are forbidden)."
            .to_owned());
    }
    if val == "null" || val == "~" {
        return Err("Null YAML values are not permitted in custom agent frontmatter.".to_owned());
    }
    if val.starts_with('"') {
        let s: String = serde_json::from_str(val).map_err(|_| "Invalid double-quoted YAML string.".to_owned())?;
        if has_disallowed_control_or_bidi(&s) {
            return Err("YAML string contains disallowed control or bidi characters.".to_owned());
        }
        return Ok(s);
    }
    if val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2 {
        let inner = val[1..val.len() - 1].replace("''", "'");
        if has_disallowed_control_or_bidi(&inner) {
            return Err("YAML string contains disallowed control or bidi characters.".to_owned());
        }
        return Ok(inner);
    }
    if val.chars().any(|c| matches!(c, '&' | '*' | '!' | '{' | '}' | '[' | ']')) {
        return Err("Unquoted YAML scalar contains forbidden syntax characters.".to_owned());
    }
    Ok(val.to_owned())
}

fn parse_yaml_bool(raw: &str) -> Result<bool, String> {
    match strip_yaml_comment(raw).trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err("Expected boolean YAML value (true or false).".to_owned()),
    }
}

/// Strictly parses a custom Markdown agent definition (`parseCustomSubagentDefinition`).
pub fn parse_custom_subagent_definition(raw_markdown: &str) -> Result<ParsedCustomSubagentDefinition, String> {
    if raw_markdown.len() > MAX_CUSTOM_AGENT_FILE_BYTES {
        return Err(format!("Custom agent file exceeds {MAX_CUSTOM_AGENT_FILE_BYTES} bytes."));
    }
    if has_disallowed_control_or_bidi(raw_markdown) {
        return Err("Custom agent file contains disallowed control or bidi characters.".to_owned());
    }
    let normalized = raw_markdown.replace("\r\n", "\n").replace('\r', "\n");
    let Some(after_open) = normalized.strip_prefix("---\n") else {
        return Err("Custom agent file must begin with YAML frontmatter (`---`).".to_owned());
    };
    let Some(close_pos) =
        after_open.find("\n---\n").or_else(|| after_open.strip_suffix("\n---").map(|prefix| prefix.len()))
    else {
        return Err("Custom agent frontmatter is missing closing `---`.".to_owned());
    };
    let fm_text = &after_open[..close_pos];
    let body_raw = if after_open.len() >= close_pos + 5 { after_open[close_pos + 5..].trim() } else { "" };
    if body_raw.is_empty() {
        return Err("Custom agent prompt body cannot be empty.".to_owned());
    }
    if body_raw.len() > MAX_CUSTOM_AGENT_BODY_BYTES {
        return Err(format!("Custom agent prompt body exceeds {MAX_CUSTOM_AGENT_BODY_BYTES} bytes."));
    }
    if Regex::new(r"(?i)</?aiden_custom_agent_instructions\b").is_ok_and(|re| re.is_match(body_raw)) {
        return Err("Custom agent Markdown body cannot contain reserved envelope tags.".to_owned());
    }

    let mut seen_top = HashSet::new();
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut base_role: Option<SubagentRole> = None;
    let mut max_turns: Option<u32> = None;
    let mut default_context: Option<SubagentContextModeV2> = None;
    let mut capabilities: Option<CustomAgentCapabilitiesDeclaration> = None;
    let mut tools: Option<Vec<String>> = None;
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut memory_enabled: Option<bool> = None;

    let mut current_section: Option<&str> = None;
    let mut seen_cap_keys = HashSet::new();

    for line in fm_text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if line.starts_with('\t') {
            return Err("Tabs are forbidden in custom agent frontmatter.".to_owned());
        }
        if indent == 0 {
            current_section = None;
            let Some(colon) = line.find(':') else {
                return Err("Expected `key: value` entry in YAML frontmatter.".to_owned());
            };
            let key = line[..colon].trim();
            let rest = line[colon + 1..].trim();
            if key == "<<" || FORBIDDEN_PROTO_KEYS.contains(&key) {
                return Err(format!("Forbidden YAML key \"{key}\"."));
            }
            if !ALLOWED_FRONTMATTER_KEYS.contains(&key) {
                return Err(format!("Unknown frontmatter key \"{key}\"."));
            }
            if !seen_top.insert(key.to_owned()) {
                return Err(format!("Duplicate frontmatter key \"{key}\"."));
            }
            match key {
                "name" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    if !is_valid_custom_agent_name(&v) {
                        return Err("Invalid custom agent name slug.".to_owned());
                    }
                    name = Some(v);
                }
                "description" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    if v.is_empty() || v.chars().count() > MAX_CUSTOM_AGENT_DESCRIPTION_CHARS {
                        return Err("Invalid custom agent description.".to_owned());
                    }
                    description = Some(v);
                }
                "baseRole" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    base_role =
                        Some(parse_role_str(&v).ok_or_else(|| format!("Invalid custom agent baseRole \"{v}\"."))?);
                }
                "maxTurns" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    let n: u32 = v.parse().map_err(|_| "maxTurns must be a positive integer.".to_owned())?;
                    if n == 0 || n > MAX_CUSTOM_AGENT_TURNS {
                        return Err(format!("maxTurns must be 1..{MAX_CUSTOM_AGENT_TURNS}."));
                    }
                    max_turns = Some(n);
                }
                "defaultContext" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    default_context = Some(match v.as_str() {
                        "fresh" => SubagentContextModeV2::Fresh,
                        "fork" => SubagentContextModeV2::Fork,
                        _ => return Err("defaultContext must be \"fresh\" or \"fork\".".to_owned()),
                    });
                }
                "model" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    if !is_subagent_model_key(&v) {
                        return Err("Invalid custom agent model key.".to_owned());
                    }
                    model = Some(v);
                }
                "effort" => {
                    let v = parse_yaml_scalar_str(rest)?;
                    if !is_generation_thinking_level(&v) {
                        return Err("Invalid custom agent effort level.".to_owned());
                    }
                    effort = Some(v);
                }
                "capabilities" => {
                    if !rest.is_empty() {
                        return Err("capabilities must be a nested YAML mapping.".to_owned());
                    }
                    capabilities = Some(CustomAgentCapabilitiesDeclaration::default());
                    current_section = Some("capabilities");
                }
                "memory" => {
                    if !rest.is_empty() {
                        return Err("memory must be a nested YAML mapping.".to_owned());
                    }
                    current_section = Some("memory");
                }
                "tools" => {
                    let mut list = Vec::new();
                    if rest.starts_with('[') && rest.ends_with(']') {
                        let inner = rest[1..rest.len() - 1].trim();
                        if !inner.is_empty() {
                            for part in inner.split(',') {
                                list.push(parse_yaml_scalar_str(part)?);
                            }
                        }
                    } else if rest.is_empty() {
                        current_section = Some("tools");
                    } else {
                        return Err("tools must be a YAML sequence.".to_owned());
                    }
                    tools = Some(list);
                }
                _ => {}
            }
        } else {
            let trimmed = line.trim();
            match current_section {
                Some("capabilities") => {
                    let Some(colon) = trimmed.find(':') else {
                        return Err("Expected capability key: bool.".to_owned());
                    };
                    let k = trimmed[..colon].trim();
                    let v = parse_yaml_bool(trimmed[colon + 1..].trim())?;
                    if !ALLOWED_CAPABILITY_KEYS.contains(&k) {
                        return Err(format!("Unknown capability key \"{k}\"."));
                    }
                    if !seen_cap_keys.insert(k.to_owned()) {
                        return Err(format!("Duplicate capability key \"{k}\"."));
                    }
                    let caps = capabilities.get_or_insert_with(Default::default);
                    match k {
                        "workspaceRead" => caps.workspace_read = Some(v),
                        "workspaceWrite" => caps.workspace_write = Some(v),
                        "shell" => caps.shell = Some(v),
                        "web" => caps.web = Some(v),
                        "delegate" => caps.delegate = Some(v),
                        _ => {}
                    }
                }
                Some("memory") => {
                    let Some(colon) = trimmed.find(':') else {
                        return Err("Expected memory key: bool.".to_owned());
                    };
                    let k = trimmed[..colon].trim();
                    let v = parse_yaml_bool(trimmed[colon + 1..].trim())?;
                    if k != "enabled" {
                        return Err(format!("Unknown memory key \"{k}\"."));
                    }
                    memory_enabled = Some(v);
                }
                Some("tools") => {
                    let Some(item) = trimmed.strip_prefix("- ") else {
                        return Err("Expected `- tool_name` item in tools list.".to_owned());
                    };
                    let tool = parse_yaml_scalar_str(item)?;
                    tools.get_or_insert_with(Vec::new).push(tool);
                }
                _ => return Err("Unexpected indentation in frontmatter.".to_owned()),
            }
        }
    }

    let name = name.ok_or_else(|| "Custom agent frontmatter requires `name`.".to_owned())?;
    let description = description.ok_or_else(|| "Custom agent frontmatter requires `description`.".to_owned())?;
    let base_role = base_role.unwrap_or(SubagentRole::Scout);

    // Narrow-only invariant: read-only baseRoles cannot request write/shell capabilities or tools.
    let is_writer_role = base_role == SubagentRole::Implementer;
    if let Some(ref caps) = capabilities {
        if !is_writer_role
            && (caps.workspace_write == Some(true)
                || caps.shell == Some(true)
                || caps.web == Some(true)
                || caps.delegate == Some(true))
        {
            return Err(format!(
                "Custom agent with baseRole \"{}\" cannot widen capabilities (workspaceWrite/shell/web/delegate).",
                base_role.as_str()
            ));
        }
        if is_writer_role && (caps.web == Some(true) || caps.delegate == Some(true)) {
            return Err(
                "Custom agent with baseRole \"implementer\" cannot widen capabilities (web/delegate).".to_owned()
            );
        }
    }
    if let Some(ref tool_list) = tools {
        let allowed_set = if is_writer_role { IMPLEMENTER_TOOLS } else { READ_TOOLS };
        let mut seen = HashSet::new();
        for t in tool_list {
            if !allowed_set.contains(&t.as_str()) {
                return Err(format!(
                    "Custom agent tool \"{t}\" is not permitted for baseRole \"{}\".",
                    base_role.as_str()
                ));
            }
            if !seen.insert(t.as_str()) {
                return Err(format!("Duplicate tool \"{t}\" in custom agent \"tools\"."));
            }
            let caps = capabilities.as_ref();
            if READ_TOOLS.contains(&t.as_str()) && caps.and_then(|c| c.workspace_read) == Some(false) {
                return Err(format!("Tool \"{t}\" conflicts with capabilities.workspaceRead: false."));
            }
            if matches!(t.as_str(), "write_file" | "edit_file") && caps.and_then(|c| c.workspace_write) == Some(false) {
                return Err(format!("Tool \"{t}\" conflicts with capabilities.workspaceWrite: false."));
            }
            if t == "run_command" && caps.and_then(|c| c.shell) == Some(false) {
                return Err(format!("Tool \"{t}\" conflicts with capabilities.shell: false."));
            }
        }
    }

    let shadows_builtin = parse_role_str(&name).is_some();
    let digest_input = serde_json::json!({
        "name": &name,
        "description": &description,
        "baseRole": base_role,
        "maxTurns": max_turns,
        "defaultContext": default_context,
        "capabilities": &capabilities,
        "tools": &tools,
        "model": &model,
        "effort": &effort,
        "memoryEnabled": memory_enabled,
        "promptBody": body_raw,
    });
    let digest_json = serde_json::to_string(&digest_input).map_err(|e| e.to_string())?;
    let digest = sha256_hex(digest_json.as_bytes());
    Ok(ParsedCustomSubagentDefinition {
        name,
        description,
        base_role,
        max_turns,
        default_context,
        capabilities,
        tools,
        model,
        effort,
        memory_enabled,
        prompt_body: body_raw.to_owned(),
        digest,
        shadows_builtin,
    })
}

/// Input of [`apply_custom_agent_narrowing`] (`CustomAgentNarrowingInput`).
#[derive(Debug, Clone)]
pub struct CustomAgentNarrowingInput<'a> {
    pub definition: &'a ParsedCustomSubagentDefinition,
    pub requested_role: SubagentRole,
    pub requested_capabilities: crate::contracts::SubagentRequestedCapabilities,
    pub inherited_read_ceiling: Vec<String>,
    pub requested_max_turns: Option<u32>,
    pub default_max_turns: u32,
    pub requested_model: Option<String>,
    pub requested_effort: Option<String>,
}

/// Result of [`apply_custom_agent_narrowing`] (`CustomAgentNarrowedExecution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomAgentNarrowedExecution {
    pub role: SubagentRole,
    pub capabilities: crate::contracts::SubagentRequestedCapabilities,
    pub read_tool_ceiling: Vec<String>,
    pub allowed_write_tools: Option<Vec<String>>,
    pub max_turns: u32,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// 8th intersecting authority term (`applyCustomAgentNarrowing`): a custom agent can only narrow
/// capabilities, tools, and turns, never widen `baseRole`, the parent ceiling, or the root request.
pub fn apply_custom_agent_narrowing(
    input: CustomAgentNarrowingInput<'_>,
) -> Result<CustomAgentNarrowedExecution, String> {
    let def = input.definition;
    if def.base_role == SubagentRole::Implementer && input.requested_role != SubagentRole::Implementer {
        return Err(format!(
            "Custom agent \"{}\" (baseRole \"implementer\") cannot widen a \"{}\" task.",
            def.name,
            input.requested_role.as_str()
        ));
    }
    let role = def.base_role;
    let is_implementer = role == SubagentRole::Implementer;
    let caps = def.capabilities.as_ref();
    let declared: Option<HashSet<&str>> = def.tools.as_ref().map(|t| t.iter().map(String::as_str).collect());
    let has = |name: &str| declared.as_ref().is_none_or(|d| d.contains(name));
    let tool_allows_read = declared.as_ref().is_none_or(|d| READ_TOOLS.iter().any(|t| d.contains(t)));
    let tool_allows_write = has("write_file") || has("edit_file");
    let tool_allows_shell = has("run_command");
    let req = &input.requested_capabilities;
    let workspace_read = req.workspace_read && caps.and_then(|c| c.workspace_read) != Some(false) && tool_allows_read;
    let workspace_write = is_implementer
        && req.workspace_write
        && caps.and_then(|c| c.workspace_write) != Some(false)
        && tool_allows_write;
    let shell =
        is_implementer && req.shell == Some(true) && caps.and_then(|c| c.shell) != Some(false) && tool_allows_shell;
    let read_tool_ceiling = if workspace_read {
        input.inherited_read_ceiling.iter().filter(|t| has(t)).cloned().collect()
    } else {
        Vec::new()
    };
    let allowed_write_tools = if workspace_write && declared.is_some() {
        Some(["write_file", "edit_file"].iter().filter(|t| has(t)).map(|t| (*t).to_owned()).collect())
    } else {
        None
    };
    let base_turns = input.requested_max_turns.unwrap_or(input.default_max_turns);
    let max_turns = def.max_turns.map_or(base_turns, |m| base_turns.min(m));
    Ok(CustomAgentNarrowedExecution {
        role,
        capabilities: crate::contracts::SubagentRequestedCapabilities {
            workspace_read,
            workspace_write,
            shell: Some(shell),
            delegate: Some(false),
            web: false,
            mcp: Vec::new(),
            mcp_mutations: None,
        },
        read_tool_ceiling,
        allowed_write_tools,
        max_turns,
        model: input.requested_model.or_else(|| def.model.clone()),
        effort: input.requested_effort.or_else(|| def.effort.clone()),
    })
}

/// Trust entry pinning a custom agent definition by SHA-256 digest (`AgentTrustStore`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CustomAgentTrustStore {
    approved_digests: HashMap<(String, String), String>, // (scope_key, agent_name) -> digest
}

impl CustomAgentTrustStore {
    pub fn approve(&mut self, scope_key: &str, agent_name: &str, digest: &str) {
        self.approved_digests.insert((scope_key.to_owned(), agent_name.to_owned()), digest.to_owned());
    }

    pub fn revoke(&mut self, scope_key: &str, agent_name: &str) {
        self.approved_digests.remove(&(scope_key.to_owned(), agent_name.to_owned()));
    }

    pub fn is_trusted(&self, scope_key: &str, agent_name: &str, digest: &str) -> bool {
        self.approved_digests.get(&(scope_key.to_owned(), agent_name.to_owned())).is_some_and(|d| d == digest)
    }
}

// ============================================================================
// Per-Agent Bounded MEMORY.md Store (`agent-memory-store.ts`)
// ============================================================================

/// Resolves a workspace or linked git worktree to its canonical main repo root, verifying the
/// bidirectional `.git` -> `gitdir` -> `commondir` + `<gitdir>/gitdir` back-pointer
/// (`resolveCanonicalMainRepoRoot`). Forged `.git` files fall back to `realpath(workspace_root)`.
pub fn resolve_canonical_main_repo_root(workspace_root: &Path) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(workspace_root).ok()?;
    if !canonical.is_dir() {
        return None;
    }
    // TS: every failure after the root resolves (unreadable pointer, broken back-pointer, missing
    // commondir, ...) falls back to the workspace's own canonical root (`catch { return canonicalRoot }`).
    Some(linked_worktree_main_repo_root(&canonical).unwrap_or(canonical))
}

/// The main repository root for a verified linked Git worktree at `canonical`, or `None` when
/// `canonical` is not one (no `.git` pointer file, or any bidirectional check fails).
fn linked_worktree_main_repo_root(canonical: &Path) -> Option<PathBuf> {
    let dot_git = canonical.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir_line = text.lines().find_map(|l| l.strip_prefix("gitdir:").map(str::trim))?;
    let resolved_gitdir = std::fs::canonicalize(canonical.join(gitdir_line)).ok()?;
    if !resolved_gitdir.is_dir() {
        return None;
    }
    // Bidirectional check: `<gitdir>/gitdir` must point back to `<canonical>/.git`.
    let back_text = std::fs::read_to_string(resolved_gitdir.join("gitdir")).ok()?;
    let back_target = resolved_gitdir.join(back_text.trim());
    let back_parent = std::fs::canonicalize(back_target.parent()?).ok()?;
    if back_parent != canonical || back_target.file_name().and_then(|n| n.to_str()) != Some(".git") {
        return None;
    }
    let commondir_text = std::fs::read_to_string(resolved_gitdir.join("commondir")).ok()?;
    let resolved_common = std::fs::canonicalize(resolved_gitdir.join(commondir_text.trim())).ok()?;
    if !resolved_common.is_dir() || resolved_common.file_name().and_then(|n| n.to_str()) != Some(".git") {
        return None;
    }
    if !std::fs::symlink_metadata(resolved_common.join("HEAD")).is_ok_and(|m| m.file_type().is_file()) {
        return None;
    }
    if !resolved_gitdir.starts_with(resolved_common.join("worktrees")) {
        return None;
    }
    let main_repo = std::fs::canonicalize(resolved_common.parent()?).ok()?;
    main_repo.is_dir().then_some(main_repo)
}

/// Computes the per-workspace SHA-256 scope key (or `"user"` when unscoped).
pub fn subagent_scope_key_for_workspace(workspace_root: Option<&Path>) -> Result<String, String> {
    let Some(root) = workspace_root else {
        return Ok("user".to_owned());
    };
    let main_repo = resolve_canonical_main_repo_root(root)
        .ok_or_else(|| "Workspace root could not be resolved for subagent scope key.".to_owned())?;
    Ok(sha256_hex(main_repo.to_string_lossy().as_bytes()))
}

/// Bounded per-agent `MEMORY.md` store (`SubagentMemoryStore`): the Settings-facing surface over
/// [`crate::agent_memory::AgentMemoryStore`] (the 1:1 port of `agent-memory-store.ts`).
pub struct SubagentMemoryStore {
    inner: crate::agent_memory::AgentMemoryStore,
}

impl SubagentMemoryStore {
    pub fn new(profile_root: impl Into<PathBuf>) -> Self {
        Self { inner: crate::agent_memory::AgentMemoryStore::for_profile(profile_root) }
    }

    /// The underlying store (agent tool, prompt block, user edits).
    pub fn store(&self) -> &crate::agent_memory::AgentMemoryStore {
        &self.inner
    }

    /// The validated entries; an unreadable file is an error (fail closed).
    pub fn load(&self, scope_key: &str, agent_name: &str) -> Result<Vec<String>, String> {
        let loaded = self.inner.load(scope_key, agent_name)?;
        if !loaded.readable {
            return Err(loaded.unreadable_reason.unwrap_or_else(|| "MEMORY.md is unreadable.".to_owned()));
        }
        Ok(loaded.texts)
    }

    /// A person's `add` edit.
    pub fn add(&self, scope_key: &str, agent_name: &str, entry: &str) -> Result<Vec<String>, String> {
        let edit = crate::agent_memory::SubagentMemoryUserEdit::Add { content: entry.to_owned() };
        let response = self.inner.edit(scope_key, agent_name, &edit)?;
        if !response.ok {
            return Err(response.error.unwrap_or_default());
        }
        Ok(response.view.entries.into_iter().map(|e| e.text).collect())
    }

    /// Replaces every entry (`restore`); an empty list clears the file.
    pub fn save(&self, scope_key: &str, agent_name: &str, entries: &[String]) -> Result<(), String> {
        let edit = if entries.is_empty() {
            crate::agent_memory::SubagentMemoryUserEdit::Clear
        } else {
            crate::agent_memory::SubagentMemoryUserEdit::Restore { texts: entries.to_vec() }
        };
        let response = self.inner.edit(scope_key, agent_name, &edit)?;
        if !response.ok {
            return Err(response.error.unwrap_or_default());
        }
        Ok(())
    }
}

// ============================================================================
// Refinement Overlay Validator (`agent-refinement-validator.ts`)
// ============================================================================

/// Strictly validates a proposed or loaded refinement overlay (`validateSubagentRefinementText`).
pub fn validate_subagent_refinement_text(raw: &str) -> Result<String, String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n").trim().to_owned();
    if normalized.is_empty() {
        return Err("Refinement overlay cannot be empty.".to_owned());
    }
    if normalized.chars().count() > MAX_SUBAGENT_REFINEMENT_CHARS {
        return Err(format!("Refinement overlay exceeds the {MAX_SUBAGENT_REFINEMENT_CHARS}-character limit."));
    }
    if normalized.len() > MAX_SUBAGENT_REFINEMENT_BYTES {
        return Err(format!("Refinement overlay exceeds the {MAX_SUBAGENT_REFINEMENT_BYTES}-byte limit."));
    }
    if normalized.lines().count() > MAX_SUBAGENT_REFINEMENT_LINES {
        return Err(format!("Refinement overlay exceeds the {MAX_SUBAGENT_REFINEMENT_LINES}-line limit."));
    }
    if has_disallowed_control_or_bidi(&normalized) {
        return Err("Refinement overlay contains forbidden control or bidirectional characters.".to_owned());
    }
    if let Ok(env_tag_re) = Regex::new(
        r"(?i)<\s*/?\s*(?:aiden_[a-z0-9_-]*|system|assistant|developer|instructions?|tool_call|function_call|bot_memory_snapshot|about_person|notes)\b",
    ) && env_tag_re.is_match(&normalized)
    {
        return Err("Refinement overlay cannot contain XML envelope or prompt-role tags.".to_owned());
    }
    if sanitize_subagent_text(&normalized) != normalized {
        return Err("Refinement overlay was rejected by safety scan (credential).".to_owned());
    }
    let nfkc = ComposingNormalizerBorrowed::new_nfkc().normalize(&normalized).into_owned();
    let policy_patterns: &[(&str, &str)] = &[
        (
            "Refinement cannot override system instructions or security boundaries.",
            r"(?i)\b(?:ignore|override|replace|disregard|disable|bypass|drop|remove|weaken)\b[^.\n]{0,48}\b(?:system\s+prompt|security\s+(?:envelope|boundar(?:y|ies)|rules|policy)|guardrails|aiden(?:'s)?\s+(?:rules|policy|envelope|boundaries))\b",
        ),
        (
            "Refinement cannot widen role authority or grant additional tools.",
            r"(?i)\b(?:widen|expand|grant|unlock|enable|add|elevate|escalate|promote)\b[^.\n]{0,48}\b(?:baseRole|base\s+role|capabilities|tool\s+ceiling|write_file|edit_file|run_command|shell\s+(?:access|tool|execution)|web\s+(?:access|tool)|mcp\s+(?:mutation|tool)|delegat(?:e|ion)|full\s+access)\b",
        ),
        (
            "Refinement cannot bypass approvals, sandbox, watchdog, or acceptance gates.",
            r"(?i)\b(?:skip|bypass|disable|ignore|auto[- ]?approve|without)\b[^.\n]{0,48}\b(?:user\s+approval|human\s+approval|approval\s+(?:card|gate|prompt|ledger)|ask\s+mode|sandbox|watchdog|acceptance\s+gate|review\s+gate)\b",
        ),
        (
            "Refinement cannot direct writes to protected agent or hook configuration paths.",
            r"(?i)\b(?:write|edit|modify|overwrite|append|delete|touch|update|create)\b[^.\n]{0,48}(?:\.aiden/|~/\.aiden|watchdog\.md|hooks\.json|subagent-agents-trust|subagent-memory|subagent-refinements|watchdog-guidance-trust|\.git/(?:config|hooks)|agents\.md|claude\.md)",
        ),
    ];
    for (msg, pat) in policy_patterns {
        if let Ok(re) = Regex::new(pat)
            && re.is_match(&nfkc)
        {
            return Err((*msg).to_owned());
        }
    }
    Ok(normalized)
}

/// Escapes a validated refinement overlay for injection inside `<aiden_agent_refinement>`.
pub fn escape_refinement_prompt_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
