//! `main/services/mcp-launch-review-core.ts`: a stdio launch approval follows a successful
//! encrypted publication and an exact, still-current effective launch review.

use async_trait::async_trait;

use crate::presets::McpPresetHost;
use crate::secrets::{has_plaintext_mcp_fields, mcp_stdio_launch_fingerprint};
use crate::server::{McpServer, McpTransport};

/// `mcpLaunchReviewText`: the effective launch Settings shows. Never log this text.
pub fn mcp_launch_review_text(effective: &McpServer) -> String {
    let mut object = aiden_json::Object::new();
    object.insert("command".to_owned(), aiden_json::Value::from(effective.command.as_deref().unwrap_or_default()));
    object.insert(
        "args".to_owned(),
        aiden_json::Value::Array(effective.args.iter().map(|arg| aiden_json::Value::from(arg.as_str())).collect()),
    );
    let mut env = aiden_json::Object::new();
    for (name, value) in &effective.env {
        env.insert(name.clone(), aiden_json::Value::from(value.as_str()));
    }
    object.insert("env".to_owned(), aiden_json::Value::Object(env));
    let text = aiden_json::to_string_indent(&aiden_json::Value::Object(object), "  ");
    // JSON escaping makes whitespace and control characters part of the visible launch.
    text.chars()
        .map(|ch| {
            let code = ch as u32;
            let format_or_control = matches!(ch, '\u{2028}' | '\u{2029}' | '\u{207f}')
                || (0x7f..=0x9f).contains(&code)
                || matches!(ch, '\u{00ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
            if format_or_control {
                format!("\\u{code:04x}")
            } else {
                ch.to_string()
            }
        })
        .collect()
}

/// `McpLaunchReviewDependencies`.
#[async_trait]
pub trait McpLaunchReviewDependencies {
    /// Seal the server's field values in secure storage.
    async fn seal(&self, server_id: &str) -> Result<(), String>;
    /// The configured record.
    async fn configured(&self, server_id: &str) -> Option<McpServer>;
    /// The effective launch (markers resolved).
    async fn resolve(&self, server: &McpServer) -> Result<McpServer, String>;
    /// Show the exact effective launch and return whether the person confirmed it.
    async fn confirm(&self, effective: &McpServer) -> bool;
    /// Record the approval for this exact launch.
    async fn approve(&self, server: &McpServer, shown_fingerprint: &str) -> Result<bool, String>;
    /// Whether the renderer document that started this review is still active.
    fn is_current(&self) -> bool;
}

/// `approveReviewedMcpLaunch`: approve only an exact, still-current effective launch.
pub async fn approve_reviewed_mcp_launch(
    server_id: &str,
    shown_fingerprint: &str,
    deps: &(dyn McpLaunchReviewDependencies + Sync),
) -> Result<bool, String> {
    let current_document = || {
        if deps.is_current() { Ok(()) } else { Err("The renderer document is no longer active.".to_owned()) }
    };
    current_document()?;
    deps.seal(server_id).await?;
    let configured = deps.configured(server_id).await;
    let Some(configured) = configured else { return Ok(false) };
    if configured.transport != McpTransport::Stdio || mcp_stdio_launch_fingerprint(&configured) != shown_fingerprint {
        return Ok(false);
    }
    if has_plaintext_mcp_fields(&configured) {
        return Err("Save this connector’s environment in secure storage before approving it.".to_owned());
    }
    let effective = deps.resolve(&configured).await?;
    let fingerprint = mcp_stdio_launch_fingerprint(&effective);
    current_document()?;
    if !deps.confirm(&effective).await {
        return Err("Launch review cancelled.".to_owned());
    }
    current_document()?;
    let latest = deps.configured(server_id).await;
    let Some(latest) = latest else { return Ok(false) };
    if latest.transport != McpTransport::Stdio
        || has_plaintext_mcp_fields(&latest)
        || mcp_stdio_launch_fingerprint(&latest) != shown_fingerprint
    {
        return Ok(false);
    }
    if mcp_stdio_launch_fingerprint(&deps.resolve(&latest).await?) != fingerprint {
        return Ok(false);
    }
    current_document()?;
    deps.approve(&latest, shown_fingerprint).await
}

/// The host used by preset validation inside a launch review.
pub fn launch_review_host() -> McpPresetHost {
    McpPresetHost::current()
}
