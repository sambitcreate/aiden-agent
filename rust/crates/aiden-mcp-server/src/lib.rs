//! Aiden local MCP server (`Apps using Aiden`, `docs/aiden-mcp-server.md`).
//!
//! Ports `main/services/aiden-mcp-server.ts`, `main/services/aiden-mcp-tools.ts`,
//! `main/services/chat-orchestration/run-core.ts`, `main/services/aiden-mcp-provenance.ts`, and
//! `renderer/shared/aiden-mcp-token-env.ts`.

#![forbid(unsafe_code)]

pub mod handlers;
pub mod provenance;
pub mod run_core;
pub mod server;
pub mod token_env;
pub mod tools;

pub use handlers::{
    AIDEN_MCP_CHANNELS, AidenMcpAppInput, AidenMcpAppView, AidenMcpChatProvenanceView, AidenMcpHandlerService,
    AidenMcpHandlers, AidenMcpIssuedAppView, AidenMcpOwnerDocument, AidenMcpOwnerGuard, MAX_APP_NAME_LENGTH,
    parse_aiden_mcp_app_id, parse_aiden_mcp_app_input, parse_chat_id, validate_aiden_mcp_app_id,
};

pub use provenance::{
    AIDEN_MCP_PROVENANCE_LIMIT, AidenMcpChatProvenance, AidenMcpProvenanceDocument, AidenMcpProvenanceEntry,
    AidenMcpProvenanceLog, empty_aiden_mcp_provenance_document, parse_aiden_mcp_provenance_document,
};
pub use server::{
    AIDEN_MCP_BODY_LIMIT, AIDEN_MCP_DEVELOPMENT_PORT, AIDEN_MCP_MAX_APPS, AIDEN_MCP_PATH, AIDEN_MCP_PRODUCTION_PORT,
    AidenMcpAppProjection, AidenMcpHost, AidenMcpHostOptions, AidenMcpServerProblem, AidenMcpServerSettings,
    AidenMcpServerStatus, AidenMcpStateStore, AuthenticatedMcpDevice, IssuedAidenMcpApp, RegistryMcpStateStore,
    RevokeDevice, aiden_mcp_port_candidates,
};
pub use token_env::{AidenMcpClientSnippet, aiden_mcp_client_snippets, aiden_mcp_token_env_name};
pub use tools::{
    AidenMcpAccessLevel, AidenMcpApp, AidenMcpLimits, AidenMcpServices, AidenMcpToolDependencies, AidenMcpToolRunner,
    McpCallToolResult, McpError, McpPendingApproval, McpResult, McpStreamStatus, RecordedTarget, RemoteMcpServices,
};
