//! MCP client (`main/services/mcp*.ts`): server model, stdio and Streamable HTTP transports,
//! discovery, inventory, tool identity, exposure, results, resources, launch approvals, status
//! and diagnostics.
//!
//! - [`identity`]: `mcp-tool-identity.ts` (model-facing `<server>__<tool>` names).
//! - [`schema`]: `mcp-tool-schema.ts` (provider-safe input schema normalisation).
//! - [`selection`]: `mcp-selection.ts` (an approved scope resolves against configured servers).
//! - [`admission`]: `mcp-admission-queue.ts` (ordering for credential cleanup and admission).
//! - [`config_lease`]: `mcp-config-lease.ts` (per-server epoch fences).
//! - [`dependents`]: `mcp-dependents.ts` (what a server removal breaks).
#![forbid(unsafe_code)]

pub mod admission;
pub mod approvals;
pub mod assistant;
pub mod catalog;
pub mod client_boundary;
pub mod config_lease;
pub mod connection;
pub mod controls;
pub mod credentials;
pub mod dependents;
pub mod diagnostics;
pub mod discovery;
pub mod exposure;
pub mod failure_diagnostics;
pub mod fetch_policy;
pub mod handlers;
pub mod http_transport;
pub mod identity;
pub mod inventory;
pub mod launch_review;
pub mod mac_apps;
pub mod preset_state;
pub mod presets;
pub mod resources;
pub mod result;
pub mod rpc;
pub mod schema;
pub mod secrets;
pub mod selection;
pub mod server;
pub mod status;
pub mod status_events;
pub mod testing;
pub mod transport;
pub mod turn;
