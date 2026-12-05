//! Turns the app's own identifiers into values the registry can carry (`analytics-ids.ts`,
//! `normalizeKnownId` / `countBucket` / `uptimeBucket` of `analytics-sanitize.ts`). Anything a
//! person could have typed (a custom provider, a local model, their own connector) leaves as
//! `custom`.

use crate::event::{Thinking, WorkspaceKind};
use crate::events::is_valid_id;

/// The value every unknown id is reported as.
pub const CUSTOM: &str = "custom";

/// The ids that ship in this build: the bundled providers and models plus the providers Aiden
/// registers itself. Models fetched later never count, because a live list can carry whatever an
/// endpoint returns. Implemented by the provider registry (providers.md).
pub trait BundledCatalog {
    /// Whether `provider_id` is a bundled provider.
    fn has_provider(&self, provider_id: &str) -> bool;
    /// Whether `model_id` is a bundled model of `provider_id`.
    fn has_model(&self, provider_id: &str, model_id: &str) -> bool;
}

/// `isCustomProviderId`: `custom:<something>`.
pub fn is_custom_provider_id(provider_id: &str) -> bool {
    provider_id.strip_prefix("custom:").is_some_and(|rest| !rest.is_empty())
}

/// A registry id is lowercase, so a catalog id like `Qwen/Qwen3` is sent folded.
fn registry_id(value: &str) -> String {
    let folded = value.to_lowercase();
    if is_valid_id(&folded) { folded } else { CUSTOM.to_owned() }
}

/// `analyticsProviderId`.
pub fn analytics_provider_id(provider_id: &str, catalog: &dyn BundledCatalog) -> String {
    if is_custom_provider_id(provider_id) || !catalog.has_provider(provider_id) {
        return CUSTOM.to_owned();
    }
    registry_id(provider_id)
}

/// `analyticsModelId`.
pub fn analytics_model_id(provider_id: &str, model_id: &str, catalog: &dyn BundledCatalog) -> String {
    if is_custom_provider_id(provider_id) || !catalog.has_model(provider_id, model_id) {
        return CUSTOM.to_owned();
    }
    registry_id(model_id)
}

/// `normalizeKnownId`: a known id as is, anything else `custom`.
pub fn normalize_known_id(value: Option<&str>, known: &[&str]) -> String {
    match value {
        Some(v) if known.contains(&v) => v.to_owned(),
        _ => CUSTOM.to_owned(),
    }
}

/// `analyticsThinking`: the level, or `other` when unknown.
pub fn analytics_thinking(level: Option<&str>) -> Thinking {
    match level {
        Some("off") => Thinking::Off,
        Some("minimal") => Thinking::Minimal,
        Some("low") => Thinking::Low,
        Some("medium") => Thinking::Medium,
        Some("high") => Thinking::High,
        Some("xhigh") => Thinking::Xhigh,
        Some("max") => Thinking::Max,
        _ => Thinking::Other,
    }
}

/// The workspace flags `analyticsWorkspaceKind` reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkspaceFlags {
    /// A managed worktree.
    pub managed_worktree: bool,
    /// A scratch workspace.
    pub scratch: bool,
    /// The hidden folder of a "No workspace" chat.
    pub no_workspace: bool,
}

/// `analyticsWorkspaceKind`: a chat on the hidden folder of a "No workspace" chat is not in a
/// workspace.
pub fn analytics_workspace_kind(workspace: Option<WorkspaceFlags>) -> WorkspaceKind {
    match workspace {
        None => WorkspaceKind::None,
        Some(w) if w.no_workspace => WorkspaceKind::None,
        Some(w) if w.managed_worktree => WorkspaceKind::Worktree,
        Some(w) if w.scratch => WorkspaceKind::Scratch,
        Some(_) => WorkspaceKind::Folder,
    }
}

/// `countBucket`.
pub fn count_bucket(count: f64) -> &'static str {
    if !count.is_finite() || count <= 0.0 {
        "0"
    } else if count < 2.0 {
        "1"
    } else if count <= 3.0 {
        "2-3"
    } else if count <= 10.0 {
        "4-10"
    } else {
        "11+"
    }
}

/// `uptimeBucket`.
pub fn uptime_bucket(seconds: f64) -> &'static str {
    if !seconds.is_finite() || seconds < 60.0 {
        "<1m"
    } else if seconds < 600.0 {
        "1-10m"
    } else if seconds < 3_600.0 {
        "10-60m"
    } else {
        "1h+"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Catalog;
    impl BundledCatalog for Catalog {
        fn has_provider(&self, provider_id: &str) -> bool {
            matches!(provider_id, "anthropic" | "huggingface")
        }
        fn has_model(&self, provider_id: &str, model_id: &str) -> bool {
            matches!((provider_id, model_id), ("anthropic", "claude-sonnet") | ("huggingface", "Qwen/Qwen3"))
        }
    }

    #[test]
    fn only_bundled_ids_leave_and_are_folded() {
        assert_eq!(analytics_provider_id("anthropic", &Catalog), "anthropic");
        assert_eq!(analytics_provider_id("custom:my-gateway", &Catalog), "custom");
        assert_eq!(analytics_provider_id("my-company-gateway", &Catalog), "custom");
        assert_eq!(analytics_model_id("huggingface", "Qwen/Qwen3", &Catalog), "qwen/qwen3");
        assert_eq!(analytics_model_id("anthropic", "private-model", &Catalog), "custom");
        assert_eq!(analytics_thinking(None), Thinking::Other);
        assert_eq!(
            analytics_workspace_kind(Some(WorkspaceFlags { no_workspace: true, ..Default::default() })),
            WorkspaceKind::None
        );
        assert_eq!(count_bucket(3.0), "2-3");
        assert_eq!(uptime_bucket(120.0), "1-10m");
        assert_eq!(normalize_known_id(Some("x"), &["y"]), "custom");
    }
}
