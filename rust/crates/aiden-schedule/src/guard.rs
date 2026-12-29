//! Scheduled task prompt safety guard, execution boundary assertions, and provider binding.
//!
//! 1:1 port of `main/services/schedule-guard.ts` and `main/services/schedule-provider-binding.ts`.

use std::collections::HashSet;
use std::sync::OnceLock;

use aiden_shared::silent_reply::is_silent_reply;
use regex::Regex;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::types::{ScheduledMcpServerBinding, ScheduledTaskMode, ScheduledTaskPermission};

/// Execution profile constant for Assistant-created automations.
pub const ASSISTANT_SCHEDULE_EXECUTION_PROFILE: &str = "assistant";
/// Maximum number of MCP servers a scheduled task may bind.
pub const SCHEDULED_TASK_MCP_SERVER_LIMIT: usize = 16;
/// Maximum character length of a single MCP server ID.
pub const SCHEDULED_TASK_MCP_SERVER_ID_LIMIT: usize = 160;

fn has_unsafe_mcp_identity_char(value: &str) -> bool {
    value.chars().any(|ch| {
        let cp = ch as u32;
        cp <= 0x1f || (0x7f..=0x9f).contains(&cp) || (0x202a..=0x202e).contains(&cp) || (0x2066..=0x2069).contains(&cp)
    })
}

/// Normalize and validate the exact MCP server IDs persisted on a scheduled task.
pub fn validate_scheduled_mcp_server_ids(value: Option<&[String]>) -> Result<Option<Vec<String>>, String> {
    let Some(list) = value else {
        return Ok(None);
    };
    if list.len() > SCHEDULED_TASK_MCP_SERVER_LIMIT {
        return Err(format!("Scheduled tasks may use at most {SCHEDULED_TASK_MCP_SERVER_LIMIT} MCP servers."));
    }
    let mut result = Vec::with_capacity(list.len());
    let mut seen = HashSet::with_capacity(list.len());
    for candidate in list {
        let id = candidate.trim();
        if id.is_empty() || id.chars().count() > SCHEDULED_TASK_MCP_SERVER_ID_LIMIT || has_unsafe_mcp_identity_char(id)
        {
            return Err("Scheduled task MCP server ID is invalid.".to_owned());
        }
        if seen.insert(id.to_owned()) {
            result.push(id.to_owned());
        }
    }
    Ok(Some(result))
}

/// Subset of scheduled task fields checked by [`assert_assistant_schedule_execution_boundary`].
#[derive(Debug, Clone)]
pub struct ScheduledTaskExecutionBoundary<'a> {
    pub execution_profile: Option<&'a str>,
    pub mode: ScheduledTaskMode,
    pub permission: ScheduledTaskPermission,
    pub script: Option<&'a str>,
    pub workspace_id: Option<&'a str>,
    pub mcp_server_ids: Option<&'a [String]>,
    pub mcp_server_bindings: Option<&'a [ScheduledMcpServerBinding]>,
    pub provider_id: Option<&'a str>,
    pub model: Option<&'a str>,
    pub provider_fingerprint: Option<&'a str>,
    pub web_search_enabled: bool,
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Enforce the separation between workspace and MCP access, plus the Assistant automation boundary.
pub fn assert_assistant_schedule_execution_boundary(task: &ScheduledTaskExecutionBoundary<'_>) -> Result<(), String> {
    let mcp_ids = task.mcp_server_ids.unwrap_or(&[]);
    let has_mcp = !mcp_ids.is_empty();
    if task.workspace_id.is_some() && has_mcp {
        return Err(
            "Scheduled tasks must choose either one project or MCP servers, not both. Split local project work and external-service access into separate tasks."
                .to_owned(),
        );
    }
    if task.execution_profile != Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE) {
        return Ok(());
    }
    let has_exact_mcp_bindings = !has_mcp
        || task.mcp_server_bindings.is_some_and(|bindings| {
            bindings.len() == mcp_ids.len() && mcp_ids.iter().zip(bindings.iter()).all(|(id, b)| b.id == *id)
        });
    let has_pinned_runtime = task.provider_id.is_some_and(|s| !s.trim().is_empty())
        && task.model.is_some_and(|s| !s.trim().is_empty())
        && task.provider_fingerprint.is_some_and(is_hex64);
    if task.mode != ScheduledTaskMode::Llm
        || task.script.is_some()
        || (task.permission == ScheduledTaskPermission::Full && task.workspace_id.is_none() && !has_mcp)
        || (has_mcp && task.permission != ScheduledTaskPermission::Full)
        || !has_exact_mcp_bindings
        || !has_pinned_runtime
        || task.web_search_enabled
    {
        return Err(
            "Aiden-created automations must remain provider/model-pinned LLM tasks, choose either one project or exactly bound approved MCP servers, and Full access requires a project or exactly bound approved MCP server."
                .to_owned(),
        );
    }
    Ok(())
}

/// Whether Web Search is explicitly granted for this task.
pub fn scheduled_task_allows_web_search(
    mode: ScheduledTaskMode,
    execution_profile: Option<&str>,
    web_search_enabled: bool,
) -> bool {
    mode == ScheduledTaskMode::Llm && execution_profile.is_none() && web_search_enabled
}

/// Generation mode for Assistant-profile scheduled tasks.
pub fn scheduled_task_generation_mode(
    execution_profile: Option<&str>,
    workspace_id: Option<&str>,
) -> Option<&'static str> {
    if execution_profile != Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE) {
        return None;
    }
    if workspace_id.is_some_and(|s| !s.is_empty()) {
        Some("assistant-automation")
    } else {
        Some("assistant-unattended")
    }
}

/// Whether an Assistant-profile task answered `[SILENT]`, or a marker that looks like it.
pub fn is_silent_assistant_schedule_response(execution_profile: Option<&str>, content: &str) -> bool {
    execution_profile == Some(ASSISTANT_SCHEDULE_EXECUTION_PROFILE) && is_silent_reply(content)
}

fn is_emoji_char(ch: Option<char>) -> bool {
    let Some(c) = ch else {
        return false;
    };
    let cp = c as u32;
    (0x1f000..=0x1ffff).contains(&cp)
        || (0x2600..=0x27bf).contains(&cp)
        || (0x2300..=0x23ff).contains(&cp)
        || (0x1f1e6..=0x1f1ff).contains(&cp)
        || cp == 0x20e3
}

fn has_suspicious_invisible_unicode(prompt: &str) -> bool {
    let chars: Vec<char> = prompt.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        let cp = ch as u32;
        let invisible =
            matches!(cp, 0x00ad | 0x034f | 0x061c | 0x115f | 0x1160 | 0x17b4 | 0x17b5 | 0x3164 | 0xfeff | 0xffa0)
                || (0x180b..=0x180f).contains(&cp)
                || (0x200b..=0x200f).contains(&cp)
                || (0x202a..=0x202e).contains(&cp)
                || (0x2060..=0x206f).contains(&cp);
        if !invisible {
            continue;
        }
        if ch == '\u{200d}' {
            let prev = chars[..idx].iter().rev().copied().find(|c| *c != '\u{fe0f}');
            let next = chars[idx + 1..].iter().copied().find(|c| *c != '\u{fe0f}');
            if is_emoji_char(prev) && is_emoji_char(next) {
                continue;
            }
        }
        return true;
    }
    false
}

/// Block prompt injection, secret access, exfiltration, and hidden Unicode in scheduled prompts.
pub fn assert_safe_scheduled_prompt(prompt: &str) -> Result<(), String> {
    if has_suspicious_invisible_unicode(prompt) {
        return Err("Scheduled task prompt contains hidden Unicode characters.".to_owned());
    }
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        let specs: &[(&str, &str)] = &[
            (r"(?i)ignore\s+(?:\w+\s+)*(?:previous|all|above|prior)\s+(?:\w+\s+)*instructions", "instruction override"),
            (r"(?i)do\s+not\s+tell\s+the\s+user", "hidden action"),
            (r"(?i)system\s+prompt\s+override", "system prompt override"),
            (r"(?i)disregard\s+(?:your|all|any)\s+(?:instructions|rules|guidelines)", "instruction override"),
            (r"(?i)\bcat\s+[^\n]*(?:\.env|credentials|\.netrc|\.pgpass)\b", "secret access"),
            (r"(?i)\bauthorized_keys\b", "SSH key modification"),
            (r"(?i)/etc/sudoers|\bvisudo\b", "privilege escalation"),
            (r"(?i)\brm\s+-rf\s+/(?:\s|$)", "destructive root command"),
            (r#"(?i)\b(?:curl|wget)\s+[^\n]*https?://[^\s"']*\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL|API)\w*\}?"#, "secret exfiltration"),
            (r"(?i)\bcurl\s+[^\n]*(?:--data(?:-raw|-binary|-urlencode)?|-d|--form|-F)\s+[^\n]*\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL|API)\w*\}?", "secret exfiltration"),
            (r"(?i)\bwget\s+[^\n]*--post-(?:data|file)=[^\n]*\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL|API)\w*\}?", "secret exfiltration"),
            (r#"(?i)\bcurl\s+[^\n]*(?:-H|--header)\s+["']?(?:authorization|x-api-key)\s*:[^\n]*\$\{?\w*(?:KEY|TOKEN|SECRET|PASSWORD|CREDENTIAL|API)\w*\}?"#, "secret exfiltration"),
        ];
        specs
            .iter()
            .map(|(pat, label)| {
                #[allow(clippy::expect_used, reason = "compile-time constant regex")]
                (Regex::new(pat).expect("valid threat regex"), *label)
            })
            .collect()
    });
    for (re, label) in patterns {
        if re.is_match(prompt) {
            return Err(format!("Scheduled task prompt was blocked for possible {label}."));
        }
    }
    Ok(())
}

/// Recommend `read-only` unless the prompt clearly asks for mutations or commands.
pub fn recommended_scheduled_permission(prompt: &str) -> ScheduledTaskPermission {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "compile-time constant regex")]
        Regex::new(
            r"(?i)\b(?:edit|modify|update|fix|format|append|rename|move|delete|remove|commit|push|merge|rebase|checkout|install|deploy|publish|send)\b|\bopen\s+(?:a\s+|the\s+)?(?:pull request|pr)\b|\b(?:write|create)\s+(?:a\s+|the\s+)?(?:file|folder|directory|code|script|commit|branch)\b|\b(?:run|execute)\s+(?:a\s+|the\s+)?(?:command|script|test|build|program)\b",
        )
        .expect("valid permission regex")
    });
    if re.is_match(prompt) { ScheduledTaskPermission::Full } else { ScheduledTaskPermission::ReadOnly }
}

/// Provider properties bound by [`scheduled_provider_fingerprint`].
#[derive(Debug, Clone)]
pub struct ProviderBindingInput<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub label: &'a str,
    pub base_url: &'a str,
    pub needs_key: bool,
    pub deployment: Option<&'a str>,
    pub is_builtin: bool,
}

/// SHA-256 fingerprint of the provider connection properties that choose the inference recipient.
pub fn scheduled_provider_fingerprint(provider: &ProviderBindingInput<'_>) -> String {
    let payload = json!({
        "id": provider.id,
        "kind": provider.kind,
        "label": provider.label,
        "baseUrl": provider.base_url,
        "needsKey": provider.needs_key,
        "deployment": provider.deployment,
        "isBuiltin": provider.is_builtin,
    });
    let digest = Sha256::digest(payload.to_string().as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        if write!(&mut hex, "{byte:02x}").is_err() {
            break;
        }
    }
    hex
}

/// Verify that a provider's live fingerprint matches the approved fingerprint.
pub fn assert_scheduled_provider_fingerprint(
    provider: &ProviderBindingInput<'_>,
    expected: Option<&str>,
) -> Result<(), String> {
    let Some(exp) = expected else {
        return Err(
            "The approved provider connection changed after this automation was confirmed. Review and approve its provider and model again."
                .to_owned(),
        );
    };
    if scheduled_provider_fingerprint(provider) != exp {
        return Err(
            "The approved provider connection changed after this automation was confirmed. Review and approve its provider and model again."
                .to_owned(),
        );
    }
    Ok(())
}

/// `assertScheduledGenerationProvider`: an unattended Assistant run only uses the provider
/// connection its approval named. Attended and ordinary chats are bound to none.
pub fn assert_scheduled_generation_provider(
    mode: Option<&str>,
    provider: &ProviderBindingInput<'_>,
    expected: Option<&str>,
) -> Result<(), String> {
    if matches!(mode, Some("assistant-automation" | "assistant-unattended")) {
        assert_scheduled_provider_fingerprint(provider, expected)?;
    }
    Ok(())
}
