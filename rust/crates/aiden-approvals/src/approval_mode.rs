//! The global approval mode and a workspace's policy (port of `renderer/shared/approval-mode.ts`).

use std::collections::BTreeSet;

use aiden_json::{Object, Value};
use serde::{Deserialize, Serialize};

/// `ApprovalMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalMode {
    /// A model approves routine actions (v0.1: no judge, behaves as Ask, D8).
    Auto,
    /// Asks before sending, spending or changing anything.
    Ask,
    /// Never ask.
    Never,
}

/// `APPROVAL_MODES`.
pub const APPROVAL_MODES: [ApprovalMode; 3] = [ApprovalMode::Auto, ApprovalMode::Ask, ApprovalMode::Never];

impl ApprovalMode {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }

    /// `APPROVAL_MODE_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Ask => "Ask",
            Self::Never => "Never ask",
        }
    }
}

/// `parseApprovalMode`.
pub fn parse_approval_mode(value: Option<&Value>) -> Option<ApprovalMode> {
    match value?.as_str()? {
        "auto" => Some(ApprovalMode::Auto),
        "ask" => Some(ApprovalMode::Ask),
        "never" => Some(ApprovalMode::Never),
        _ => None,
    }
}

/// `approvalModeHelp`. `computer` is the local computer noun ("Mac" or "computer").
pub fn approval_mode_help(mode: ApprovalMode, computer: &str) -> String {
    match mode {
        ApprovalMode::Auto => "A model approves routine actions and asks you about the rest.".to_owned(),
        ApprovalMode::Ask => "Asks before sending, spending or changing anything.".to_owned(),
        ApprovalMode::Never => format!(
            "Runs commands on your {computer}, changes files, uses Computer Use and goes ahead with purchases without asking. Passwords and codes still come to you, and your block rules, hand-off rules and approval hooks apply."
        ),
    }
}

/// `MacGrantClass`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MacGrantClass {
    /// Run commands.
    Shell,
    /// Change files.
    Files,
    /// Computer Use.
    ComputerUse,
}

/// `MAC_GRANT_CLASSES` in order.
pub const MAC_GRANT_CLASSES: [MacGrantClass; 3] =
    [MacGrantClass::Shell, MacGrantClass::Files, MacGrantClass::ComputerUse];

impl MacGrantClass {
    /// The TS string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Files => "files",
            Self::ComputerUse => "computer-use",
        }
    }

    /// `MAC_GRANT_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Shell => "Run commands",
            Self::Files => "Change files",
            Self::ComputerUse => "Use your Mac with Computer Use",
        }
    }

    /// Parse the TS string.
    pub fn parse(value: &str) -> Option<Self> {
        MAC_GRANT_CLASSES.into_iter().find(|c| c.as_str() == value)
    }
}

/// `parseWorkspaceMacGrants`: unknown keys dropped; empty is `None`.
pub fn parse_workspace_mac_grants(value: Option<&Value>) -> Option<BTreeSet<MacGrantClass>> {
    let o = value?.as_object()?;
    let grants: BTreeSet<MacGrantClass> =
        MAC_GRANT_CLASSES.into_iter().filter(|k| o.get(k.as_str()) == Some(&Value::Bool(true))).collect();
    (!grants.is_empty()).then_some(grants)
}

/// Grants as the stored object (`{ shell: true, files: true }` in class order).
pub fn mac_grants_value(grants: &BTreeSet<MacGrantClass>) -> Value {
    let mut o = Object::new();
    for kind in MAC_GRANT_CLASSES {
        if grants.contains(&kind) {
            o.insert(kind.as_str(), Value::Bool(true));
        }
    }
    Value::Object(o)
}

/// `effectiveApprovalMode`. `settings` holds `approvalMode` and `approvalModeOrigin`.
pub fn effective_approval_mode(settings: Option<&Value>, usable_model: bool) -> ApprovalMode {
    let raw = settings.and_then(|s| s.get("approvalMode"));
    let mode = match raw {
        None => {
            if settings.and_then(|s| s.get("approvalModeOrigin")).and_then(Value::as_str) == Some("fresh") {
                ApprovalMode::Auto
            } else {
                ApprovalMode::Ask
            }
        }
        Some(v) => parse_approval_mode(Some(v)).unwrap_or(ApprovalMode::Ask),
    };
    if mode == ApprovalMode::Auto && !usable_model { ApprovalMode::Ask } else { mode }
}

/// `ApprovalModeMigrationEvidence`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalModeMigrationEvidence {
    /// A mode is stored.
    pub stored: bool,
    /// Written by an earlier release.
    pub upgraded_profile: bool,
    /// Any chat, non-default workspace or Bot exists.
    pub in_use: bool,
}

/// `approvalModeAfterUpgrade`: never returns Auto.
pub fn approval_mode_after_upgrade(evidence: ApprovalModeMigrationEvidence) -> Option<ApprovalMode> {
    if evidence.stored {
        return None;
    }
    (evidence.upgraded_profile || evidence.in_use).then_some(ApprovalMode::Ask)
}

/// `WorkspaceApprovalPolicy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceApprovalPolicy {
    /// Mode.
    pub mode: ApprovalMode,
    /// Customized.
    pub customized: bool,
    /// Chat only.
    pub chat_only: bool,
    /// Mac grants.
    pub mac_grants: BTreeSet<MacGrantClass>,
    /// A legacy Full workspace, unchanged since.
    pub legacy_full: bool,
}

/// `workspaceApprovalPolicy`. `workspace` holds `permission`, `approvalMode`, `macGrants`.
pub fn workspace_approval_policy(workspace: Option<&Value>, global_mode: ApprovalMode) -> WorkspaceApprovalPolicy {
    let own = parse_approval_mode(workspace.and_then(|w| w.get("approvalMode")));
    let mut grants = parse_workspace_mac_grants(workspace.and_then(|w| w.get("macGrants"))).unwrap_or_default();
    let permission = workspace.and_then(|w| w.get("permission")).and_then(Value::as_str);
    let chat_only = permission == Some("none");
    if own.is_none() && permission == Some("full") {
        grants.insert(MacGrantClass::Shell);
        grants.insert(MacGrantClass::Files);
        return WorkspaceApprovalPolicy {
            mode: ApprovalMode::Never,
            customized: true,
            chat_only,
            mac_grants: grants,
            legacy_full: true,
        };
    }
    WorkspaceApprovalPolicy {
        mode: own.unwrap_or(global_mode),
        customized: own.is_some(),
        chat_only,
        mac_grants: grants,
        legacy_full: false,
    }
}

/// A requested change (`mode: Some(None)` = follow the global mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkspaceApprovalChange {
    /// `Some(None)` goes back to the global mode.
    pub mode: Option<Option<ApprovalMode>>,
    /// Remove one grant.
    pub revoke_mac: Option<MacGrantClass>,
    /// Add one grant (only from answering a Mac card).
    pub grant_mac: Option<MacGrantClass>,
    /// Remove every grant.
    pub clear_mac: bool,
}

/// `workspaceApprovalPatch` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceApprovalPatch {
    /// `Some("ask")` for a legacy Full workspace.
    pub permission: Option<&'static str>,
    /// `None` = follow the global mode (`null`).
    pub approval_mode: Option<ApprovalMode>,
    /// `None` = `null`.
    pub mac_grants: Option<BTreeSet<MacGrantClass>>,
}

impl WorkspaceApprovalPatch {
    /// As the TS object.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        if let Some(p) = self.permission {
            o.insert("permission", Value::from(p));
        }
        o.insert("approvalMode", self.approval_mode.map_or(Value::Null, |m| Value::from(m.as_str())));
        o.insert("macGrants", self.mac_grants.as_ref().map_or(Value::Null, mac_grants_value));
        Value::Object(o)
    }
}

/// `workspaceApprovalPatch`.
pub fn workspace_approval_patch(workspace: &Value, change: WorkspaceApprovalChange) -> WorkspaceApprovalPatch {
    let current = workspace_approval_policy(Some(workspace), ApprovalMode::Ask);
    let mut grants = current.mac_grants.clone();
    if change.clear_mac {
        grants.clear();
    }
    if let Some(k) = change.revoke_mac {
        grants.remove(&k);
    }
    if let Some(k) = change.grant_mac {
        grants.insert(k);
    }
    let mode = match change.mode {
        None => {
            if current.legacy_full {
                Some(ApprovalMode::Never)
            } else {
                parse_approval_mode(workspace.get("approvalMode"))
            }
        }
        Some(m) => m,
    };
    WorkspaceApprovalPatch {
        permission: current.legacy_full.then_some("ask"),
        approval_mode: mode,
        mac_grants: (!grants.is_empty()).then_some(grants),
    }
}

/// `parseWorkspaceApprovalChange`.
pub fn parse_workspace_approval_change(fields: &Value) -> Result<Option<WorkspaceApprovalChange>, String> {
    let mut change = WorkspaceApprovalChange::default();
    if let Some(v) = fields.get("approvalMode") {
        if v.is_null() {
            change.mode = Some(None);
        } else {
            change.mode = Some(Some(parse_approval_mode(Some(v)).ok_or_else(|| "Invalid approval mode.".to_owned())?));
        }
    }
    if let Some(v) = fields.get("clearMacGrants") {
        if v != &Value::Bool(true) {
            return Err("Invalid Mac permission.".to_owned());
        }
        change.clear_mac = true;
    }
    if let Some(v) = fields.get("revokeMacGrant") {
        change.revoke_mac =
            Some(v.as_str().and_then(MacGrantClass::parse).ok_or_else(|| "Invalid Mac permission.".to_owned())?);
    }
    Ok((change.mode.is_some() || change.revoke_mac.is_some() || change.clear_mac).then_some(change))
}

/// `ApprovalSettingsPatch`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApprovalSettingsPatch {
    /// The mode.
    pub approval_mode: Option<ApprovalMode>,
    /// The note was seen.
    pub approval_changes_seen: bool,
    /// `Some(None)` clears the approval model.
    pub approval_model: Option<Option<(String, String)>>,
}

const MAX_APPROVAL_MODEL_ID: usize = 512;

/// `parseApprovalSettingsPatch`: only present keys; malformed throws; the origin is never writable.
pub fn parse_approval_settings_patch(patch: &Value) -> Result<ApprovalSettingsPatch, String> {
    let mut next = ApprovalSettingsPatch::default();
    if let Some(v) = patch.get("approvalMode") {
        next.approval_mode = Some(parse_approval_mode(Some(v)).ok_or_else(|| "Invalid approval mode.".to_owned())?);
    }
    if let Some(v) = patch.get("approvalChangesSeen") {
        if v != &Value::Bool(true) {
            return Err("Invalid approvals note setting.".to_owned());
        }
        next.approval_changes_seen = true;
    }
    if let Some(v) = patch.as_object().and_then(|o| o.get("approvalModel")) {
        if v.is_null() {
            next.approval_model = Some(None);
        } else {
            let provider = v.get("providerId").and_then(Value::as_str);
            let model = v.get("model").and_then(Value::as_str);
            let ok = |s: &str| !s.is_empty() && s.encode_utf16().count() <= MAX_APPROVAL_MODEL_ID;
            match (provider, model) {
                (Some(p), Some(m)) if v.is_object() && ok(p) && ok(m) => {
                    next.approval_model = Some(Some((p.to_owned(), m.to_owned())));
                }
                _ => return Err("Invalid approval model.".to_owned()),
            }
        }
    }
    Ok(next)
}

/// `parseApprovalModel`.
pub fn parse_approval_model(value: &Value) -> Option<(String, String)> {
    let mut o = Object::new();
    o.insert("approvalModel", value.clone());
    parse_approval_settings_patch(&Value::Object(o)).ok().and_then(|p| p.approval_model.flatten())
}

/// `legacyWorkspaceTier`.
pub fn legacy_workspace_tier(workspace: &Value, global_mode: ApprovalMode) -> &'static str {
    let policy = workspace_approval_policy(Some(workspace), global_mode);
    if policy.chat_only {
        return "none";
    }
    if policy.mode == ApprovalMode::Ask && policy.mac_grants.is_empty() { "ask" } else { "full" }
}
