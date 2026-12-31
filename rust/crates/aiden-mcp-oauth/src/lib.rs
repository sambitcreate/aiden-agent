//! MCP OAuth for remote servers (`main/services/mcp-oauth*.ts`, `mcp-provider-auth*.ts`,
//! `mcp-credential-cleanup-core.ts`, `mcp-field-secrets-core.ts`):
//!
//! - [`urls`]: `renderer/shared/mcp-oauth-config.ts` endpoint and metadata URL checks, reusing
//!   `aiden_mcp::server` for the loopback/private-host predicates.
//! - [`metadata`]: authorization-server and protected-resource discovery documents
//!   (`mcp-oauth-metadata.ts`), with an explicit metadata-document override.
//! - [`client`]: PKCE, dynamic client registration, the code exchange and refresh, and the
//!   readable failure lines (`mcp-oauth-client-metadata.ts`).
//! - [`session`]: the stored session model, bindings, grant identity, step-up scopes, the
//!   authorization flow state machine and the sign-in state (`mcp-oauth-session.ts`).
//! - [`issuer`]: which issuer may answer for the selected authorization server, and the
//!   `{tenantid}` template of Microsoft Entra (`matchesMcpOAuthTenantTemplate`).
//! - [`store`]: `commitOwnedMutation`, the read cache and the encrypted file store
//!   (`mcp-oauth-store-core.ts`, `mcp-oauth-session-cache.ts`, `mcp-oauth-store.ts`).
//! - [`operation`]: OAuth generations per server (`mcp-oauth-operation.ts`).
//! - [`loopback`]: the RFC 8252 loopback redirect listener (`mcp-oauth-loopback.ts`).
//! - [`provider`]: the background/interactive/verify provider and the attended sign-in
//!   (`mcp-oauth-provider-core.ts`).
//! - [`renewals`]: token refreshes on their way, which the end of the process waits for.
//! - [`cleanup`]: credential cleanup journals (`mcp-credential-cleanup-core.ts`).
//! - [`journal`]: the durable pending-cleanup journal (`mcp-credential-cleanup.ts`).
//! - [`provider_auth`] and [`handlers`]: sharing a built-in provider's API key with a custom
//!   connector (`mcp-provider-auth-core.ts`, `main/handlers/mcp-provider-auth.ts`).
//! - [`app`]: the process's wiring (`mcp-oauth.ts`): per-server runtimes, Authorize, Sign out and
//!   the background transport of an OAuth server.
//! - [`hook`]: the OAuth provider the Streamable HTTP transport asks for its bearer token, and the
//!   production MCP connection a sign-in probes and verifies over (`mcp-remote-transport.ts`).
//!
//! Nothing here reads the process environment, the real clock or the network on its own: callers
//! inject the clock, the HTTP client and the encrypted store, and every test runs against
//! loopback fakes.

#![forbid(unsafe_code)]

pub mod app;
pub mod cleanup;
pub mod client;
pub mod grant_fence;
pub mod handlers;
pub mod hook;
pub mod http;
pub mod identity;
pub mod issuer;
pub mod journal;
pub mod loopback;
pub mod metadata;
pub mod operation;
pub mod provider;
pub mod provider_auth;
pub mod renewals;
mod rt;
pub mod session;
pub mod signal;
pub mod store;
pub mod urls;

pub use client::{McpOAuthFailure, explain_mcp_oauth_failure};
pub use session::{McpOAuthSession, OAuthTokens};
