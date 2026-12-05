//! Workspaces, models and usage.

use serde::{Deserialize, Serialize};

use super::Value;

/// `Workspace.git`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGit {
    /// The folder is a repository.
    pub is_repo: bool,
    /// Current branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Uncommitted file count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<u64>,
}

/// `Workspace`: never carries a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    /// Workspace id (`default` for No workspace).
    pub id: String,
    /// Display name.
    pub name: String,
    /// `full`, `ask` or `none`.
    pub permission: String,
    /// Memory on.
    pub memory_enabled: bool,
    /// Has a folder.
    pub has_folder: bool,
    /// An Aiden-managed worktree.
    pub is_managed_worktree: bool,
    /// Revision 51: present only as `true` on No workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_workspace: Option<bool>,
    /// Managed worktree branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    /// Managed worktree repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_name: Option<String>,
    /// Git status.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<WorkspaceGit>,
    /// Created.
    pub created_at: String,
    /// Updated.
    pub updated_at: String,
    /// Opaque revision.
    pub revision: String,
}

/// `GET /workspaces`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceList {
    /// Workspaces.
    pub workspaces: Vec<Workspace>,
}

/// `Provider` in `GET /models`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProvider {
    /// Provider id.
    pub id: String,
    /// Label.
    pub label: String,
    /// Artwork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artwork: Option<Value>,
    /// Models.
    pub models: Vec<Value>,
}

/// `GET /models`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelsResponse {
    /// Providers.
    pub providers: Vec<ModelProvider>,
    /// `providerId`, `modelId` and (revision 70) `thinkingLevel` of a new chat.
    pub defaults: Value,
    /// Revision 70.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_slider: Option<Value>,
}

/// `UsageTokens`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageTokens {
    /// Input.
    pub input: u64,
    /// Output.
    pub output: u64,
    /// Cache reads.
    pub cache_read: u64,
    /// Cache writes.
    pub cache_write: u64,
    /// One-hour cache writes.
    #[serde(default, rename = "cacheWrite1h", skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<u64>,
    /// Reasoning.
    pub reasoning: u64,
    /// Total.
    pub total: u64,
}

/// `UsageSummary.totals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageTotals {
    /// Requests.
    pub requests: u64,
    /// Completed.
    pub completed_requests: u64,
    /// Failed.
    pub failed_requests: u64,
    /// Cancelled.
    pub cancelled_requests: u64,
    /// With reported tokens.
    pub reported_token_requests: u64,
    /// Unmetered.
    pub unmetered_requests: u64,
    /// Local.
    pub local_requests: u64,
    /// Costed.
    pub costed_requests: u64,
    /// Hosted without a price.
    pub unpriced_hosted_requests: u64,
    /// Hosted cost (display only).
    pub hosted_cost_usd: f64,
    /// Active days.
    pub active_days: u64,
    /// Current streak.
    pub current_streak: u64,
    /// Longest streak.
    pub longest_streak: u64,
    /// Tokens.
    pub tokens: UsageTokens,
}

/// `GET /usage` (`UsageSummary`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageSummary {
    /// `7d`, `30d`, `90d`, `1y`, `month` or `all`.
    pub range: String,
    /// `YYYY-MM-DD`.
    pub start_date: String,
    /// `YYYY-MM-DD`.
    pub end_date: String,
    /// Totals.
    pub totals: UsageTotals,
    /// Day rows.
    pub days: Vec<Value>,
    /// Model rows.
    pub models: Vec<Value>,
}
