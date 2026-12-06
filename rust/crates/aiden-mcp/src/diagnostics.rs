//! `main/services/mcp-failure-diagnostics.ts` (classification and events) over the Rust MCP
//! error taxonomy: only fixed vocabularies leave this module, never URLs, paths, tokens or a
//! stdio server's command line.

use aiden_analytics::diagnostic_contract::{DiagnosticError, ErrorProjection, project_error};

use crate::rpc::{McpError, McpErrorKind};

/// The journal's projection of one MCP error (`projectDiagnosticError`).
pub fn diagnostic_error_from_mcp_error(error: &McpError) -> DiagnosticError {
    DiagnosticError {
        name: Some(error.class_name().to_owned()),
        code: error.code().map(str::to_owned),
        status: error.status().map(i64::from),
        cause: error.cause().map(|cause| Box::new(diagnostic_error_from_mcp_error(cause))),
        structural: false,
    }
}

/// `projectDiagnosticError(error)`.
pub fn project_diagnostic_error(error: &McpError) -> ErrorProjection {
    project_error(&diagnostic_error_from_mcp_error(error))
}

/// The journal code for an error (`projectDiagnosticError(error).code`).
pub fn diagnostic_code(error: &McpError) -> &'static str {
    project_diagnostic_error(error).code
}

/// `asMcpDeadlineError`: a request timeout is presented as a `TimeoutError` so diagnostics
/// classify the skipped server as timed out.
pub fn as_mcp_deadline_error(error: McpError) -> McpError {
    if *error.kind() != McpErrorKind::Timeout {
        return error;
    }
    let message = error.message().to_owned();
    McpError::deadline("The MCP request", 0).with_message(message)
}
