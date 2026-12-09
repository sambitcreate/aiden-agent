//! The per-app token variable and the client setup snippets Settings shows once.
//!
//! 1:1 port of `renderer/shared/aiden-mcp-token-env.ts` and `aidenMcpClientSnippets` in
//! `renderer/shared/aiden-mcp.ts`.

/// `aidenMcpTokenEnvName(app)`: `AIDEN_MCP_TOKEN_<NAME>_<ID>`, named after the app and a slice of
/// its id, so two apps set up in one shell profile never overwrite each other's token.
pub fn aiden_mcp_token_env_name(app_id: &str, app_name: &str) -> String {
    // `.toUpperCase().replace(/[^A-Z0-9]+/gu, "_")`.
    let mut collapsed = String::new();
    let mut in_run = false;
    for ch in app_name.to_uppercase().chars() {
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            collapsed.push(ch);
            in_run = false;
        } else if !in_run {
            collapsed.push('_');
            in_run = true;
        }
    }
    // `.slice(0, 24)` counts UTF-16 units; every character left is ASCII.
    let sliced: String = collapsed.chars().take(24).collect();
    let words = sliced.trim_matches('_');
    let stripped = app_id.strip_prefix("device_").unwrap_or(app_id);
    let suffix: String =
        stripped.chars().filter(char::is_ascii_alphanumeric).take(6).collect::<String>().to_ascii_uppercase();
    ["AIDEN_MCP_TOKEN", words, suffix.as_str()]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("_")
}

/// `AidenMcpClientSnippet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AidenMcpClientSnippet {
    /// `claude` or `codex`.
    pub id: &'static str,
    pub client: &'static str,
    /// Run once in the shell that starts the client, or add it to the shell profile.
    pub export_line: String,
    /// Registers Aiden with the client, reading the token from the environment.
    pub command: String,
}

/// `aidenMcpClientSnippets(url, credential, app)`: ready-to-paste setup for Claude Code and Codex.
/// Both read the token from the app's own variable rather than storing it in their config.
pub fn aiden_mcp_client_snippets(
    url: &str,
    credential: &str,
    app_id: &str,
    app_name: &str,
) -> Vec<AidenMcpClientSnippet> {
    let variable = aiden_mcp_token_env_name(app_id, app_name);
    let export_line = format!("export {variable}='{}'", credential.replace('\'', "'\\''"));
    vec![
        AidenMcpClientSnippet {
            id: "claude",
            client: "Claude Code",
            export_line: export_line.clone(),
            // Claude Code stores the header as written and expands ${VAR} each time it connects.
            command: format!(
                "claude mcp add --transport http aiden {url} --header 'Authorization: Bearer ${{{variable}}}'"
            ),
        },
        AidenMcpClientSnippet {
            id: "codex",
            client: "Codex",
            export_line,
            command: format!("codex mcp add aiden --url {url} --bearer-token-env-var {variable}"),
        },
    ]
}
