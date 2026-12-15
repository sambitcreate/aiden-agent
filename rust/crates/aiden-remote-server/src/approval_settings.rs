//! Port of `main/services/aiden-remote-approval-settings.ts` (contract revision 61,
//! `approvals:settings`): the Mac's approval mode and its rules page, for paired devices.
//!
//! Fails closed: an unreadable rules file refuses every change with `revision_conflict` (409)
//! and generic messages that never leak host filesystem paths.

use std::sync::Arc;

use aiden_approvals::approval_rules::{
    ApprovalRuleAddInput, ApprovalRuleChangeInput, ApprovalRuleRowRef, ApprovalRuleTarget,
    parse_approval_rule_add_input, parse_approval_rule_change_input, parse_approval_rule_decision,
    parse_approval_rule_row_ref, parse_approval_rule_target,
};
use aiden_json::{Object, Value};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::ports::ApprovalSettingsPort;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::ux::{parse_approval_mode_request, parse_approval_mode_view};
use aiden_remote_proto::{ErrorCode, ProtoError};

const ROWS_MAX: usize = 2_000;
const PICKER_MAX: usize = 2_000;
const TITLE_MAX: usize = 400;
const KIND_MAX: usize = 80;
const LABEL_MAX: usize = 200;
const GROUPS: [&str; 4] = ["allow", "ask", "block", "mac"];
const SCOPES: [&str; 4] = ["mac", "workspace", "bot", "chat"];
const UNREADABLE_MESSAGE: &str = "Your approval rules couldn’t be read. Fix them on your Mac first.";
const REFUSED_MESSAGE: &str = "That rule couldn’t be changed. Refresh and try again.";

fn assert_allowed_keys(obj: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(ProtoError::new(format!("{label} has an unknown field.")));
        }
    }
    Ok(())
}

fn bounded_text(value: Option<&Value>, label: &str, max: usize) -> Result<String, ProtoError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(ProtoError::new(format!("{label} is invalid.")));
    };
    if s.is_empty() || s.encode_utf16().count() > max {
        return Err(ProtoError::new(format!("{label} is invalid.")));
    }
    Ok(s.to_owned())
}

fn parse_row(value: &Value) -> Result<(), ProtoError> {
    let obj = value.as_object().ok_or_else(|| ProtoError::new("Rule row must be an object."))?;
    assert_allowed_keys(
        obj,
        &["ref", "group", "title", "kind", "scope", "legacy", "decisions", "handOff", "createdAt"],
        "Rule row",
    )?;
    if !obj.get("group").and_then(Value::as_str).is_some_and(|g| GROUPS.contains(&g)) {
        return Err(ProtoError::new("Rule row group is invalid."));
    }
    let scope =
        obj.get("scope").and_then(Value::as_object).ok_or_else(|| ProtoError::new("Rule row scope is invalid."))?;
    if !scope.get("kind").and_then(Value::as_str).is_some_and(|k| SCOPES.contains(&k)) {
        return Err(ProtoError::new("Rule row scope is invalid."));
    }
    assert_allowed_keys(scope, &["kind", "label"], "Rule row scope")?;
    if scope.contains_key("label") {
        bounded_text(scope.get("label"), "Rule row scope label", LABEL_MAX)?;
    }
    let decisions = obj
        .get("decisions")
        .and_then(Value::as_array)
        .ok_or_else(|| ProtoError::new("Rule row decisions are invalid."))?;
    if decisions.len() > 3 {
        return Err(ProtoError::new("Rule row decisions are invalid."));
    }
    for d in decisions {
        if parse_approval_rule_decision(d).is_none() {
            return Err(ProtoError::new("Rule row decisions are invalid."));
        }
    }
    if let Some(legacy) = obj.get("legacy")
        && legacy.as_bool() != Some(true)
    {
        return Err(ProtoError::new("Rule row legacy is invalid."));
    }
    if let Some(ho) = obj.get("handOff") {
        let Some(ho_obj) = ho.as_object() else {
            return Err(ProtoError::new("Rule row handOff is invalid."));
        };
        if ho_obj.len() != 1 || ho_obj.get("on").and_then(Value::as_bool).is_none() {
            return Err(ProtoError::new("Rule row handOff is invalid."));
        }
    }
    if let Some(ca) = obj.get("createdAt") {
        let Some(s) = ca.as_str() else {
            return Err(ProtoError::new("Rule row createdAt is invalid."));
        };
        aiden_remote_proto::time::parse_rfc3339(s, "Rule row createdAt")?;
    }
    let ref_val = obj.get("ref").ok_or_else(|| ProtoError::new("Rule row ref is invalid."))?;
    parse_approval_rule_row_ref(ref_val).map_err(ProtoError::new)?;
    bounded_text(obj.get("title"), "Rule row title", TITLE_MAX)?;
    bounded_text(obj.get("kind"), "Rule row kind", KIND_MAX)?;
    Ok(())
}

/// `parseAidenRemoteApprovalRulesView(value)`.
pub fn parse_approval_rules_view(value: &Value) -> Result<Value, ProtoError> {
    let obj = value.as_object().ok_or_else(|| ProtoError::new("Rules view must be an object."))?;
    assert_allowed_keys(obj, &["rows", "unreadable"], "Rules view")?;
    let rows =
        obj.get("rows").and_then(Value::as_array).ok_or_else(|| ProtoError::new("Rules view rows are invalid."))?;
    if rows.len() > ROWS_MAX {
        return Err(ProtoError::new("Rules view rows are invalid."));
    }
    if let Some(u) = obj.get("unreadable")
        && u.as_bool() != Some(true)
    {
        return Err(ProtoError::new("Rules view unreadable is invalid."));
    }
    for row in rows {
        parse_row(row)?;
    }
    Ok(value.clone())
}

/// `parseAidenRemoteApprovalRulePicker(value)`.
pub fn parse_approval_rule_picker(value: &Value) -> Result<Value, ProtoError> {
    let obj = value.as_object().ok_or_else(|| ProtoError::new("Rule picker must be an object."))?;
    assert_allowed_keys(obj, &["options"], "Rule picker")?;
    let options = obj
        .get("options")
        .and_then(Value::as_array)
        .ok_or_else(|| ProtoError::new("Rule picker options are invalid."))?;
    if options.len() > PICKER_MAX {
        return Err(ProtoError::new("Rule picker options are invalid."));
    }
    for opt in options {
        let o = opt.as_object().ok_or_else(|| ProtoError::new("Rule picker option must be an object."))?;
        assert_allowed_keys(o, &["target", "label", "group", "description"], "Rule picker option")?;
        let target_val = o.get("target").ok_or_else(|| ProtoError::new("Rule picker target is invalid."))?;
        let target =
            parse_approval_rule_target(target_val).ok_or_else(|| ProtoError::new("Rule picker target is invalid."))?;
        if matches!(target, ApprovalRuleTarget::Text { .. }) {
            return Err(ProtoError::new("Rule picker target is invalid."));
        }
        bounded_text(o.get("label"), "Rule picker label", LABEL_MAX)?;
        bounded_text(o.get("group"), "Rule picker group", LABEL_MAX)?;
        if o.contains_key("description") {
            bounded_text(o.get("description"), "Rule picker description", TITLE_MAX)?;
        }
    }
    Ok(value.clone())
}

/// Desktop ports backing [`AidenRemoteApprovalSettingsService`].
pub trait ApprovalSettingsPorts: Send + Sync {
    /// Read `{ mode, autoAvailable }`.
    fn read_mode(&self) -> BoxFut<'_, HostResult<Value>>;
    /// Persist mode (`"ask"`, `"auto"`, or `"never"`).
    fn write_mode(&self, mode: &str) -> BoxFut<'_, HostResult<()>>;
    /// List rules view (`{ rows, unreadable? }`).
    fn list_rules(&self) -> BoxFut<'_, HostResult<Value>>;
    /// List picker options (`Vec<Value>`).
    fn picker_options(&self) -> BoxFut<'_, HostResult<Vec<Value>>>;
    /// Add one rule.
    fn add_rule(&self, input: ApprovalRuleAddInput) -> BoxFut<'_, Result<(), String>>;
    /// Change one rule; returns `true` when changed, `false` if not found.
    fn change_rule(&self, input: ApprovalRuleChangeInput) -> BoxFut<'_, Result<bool, String>>;
    /// Remove one rule; returns `true` when removed, `false` if not found.
    fn remove_rule(&self, target: ApprovalRuleRowRef) -> BoxFut<'_, Result<bool, String>>;
    /// Record why a change was refused; the phone only hears a generic refusal.
    fn log(&self, _message: &str, _error: &str) {}
}

/// `AidenRemoteApprovalSettingsService`.
pub struct AidenRemoteApprovalSettingsService {
    ports: Arc<dyn ApprovalSettingsPorts>,
}

fn invalid(msg: &str) -> HostError {
    HostError::service(ErrorCode::InvalidRequest, msg, 400)
}

/// A port answer that breaks the contract is this host's fault: logged, and a generic 500.
fn unexpected(error: ProtoError) -> HostError {
    HostError::msg(error.message())
}

fn gone() -> HostError {
    HostError::service(ErrorCode::NotFound, "That rule is no longer there.", 404)
}

impl AidenRemoteApprovalSettingsService {
    /// Construct a new approval settings service over `ports`.
    #[must_use]
    pub fn new(ports: Arc<dyn ApprovalSettingsPorts>) -> Self {
        Self { ports }
    }

    /// `GET /approvals/mode`.
    pub async fn mode(&self) -> HostResult<Value> {
        let view = self.ports.read_mode().await?;
        parse_approval_mode_view(&view).map_err(unexpected)?;
        Ok(view)
    }

    /// `PUT /approvals/mode`.
    pub async fn set_mode(&self, input: &Value) -> HostResult<Value> {
        let mode = parse_approval_mode_request(input).map_err(|_| invalid("The approval mode is invalid."))?;
        if mode == "auto" {
            let current = self.ports.read_mode().await?;
            if current.get("autoAvailable").and_then(Value::as_bool) != Some(true) {
                return Err(invalid("Auto needs a model. Connect one on your Mac first."));
            }
        }
        self.ports.write_mode(mode).await?;
        self.mode().await
    }

    /// `GET /approvals/rules`.
    pub async fn rules(&self) -> HostResult<Value> {
        let view = self.ports.list_rules().await?;
        parse_approval_rules_view(&view).map_err(unexpected)
    }

    /// `GET /approvals/rules/picker`.
    pub async fn picker(&self) -> HostResult<Value> {
        let options = self.ports.picker_options().await?;
        let wrapped = aiden_json::json!({ "options": options });
        parse_approval_rule_picker(&wrapped).map_err(unexpected)
    }

    /// `POST /approvals/rules`.
    pub async fn add_rule(&self, input: &Value) -> HostResult<Value> {
        let parsed = parse_approval_rule_add_input(input).map_err(|_| invalid("The rule is invalid."))?;
        self.write(|| self.ports.add_rule(parsed)).await
    }

    /// `POST /approvals/rules/change`.
    pub async fn change_rule(&self, input: &Value) -> HostResult<Value> {
        let parsed = parse_approval_rule_change_input(input).map_err(|_| invalid("The rule change is invalid."))?;
        self.write_found(|| self.ports.change_rule(parsed)).await
    }

    /// `POST /approvals/rules/remove`.
    pub async fn remove_rule(&self, input: &Value) -> HostResult<Value> {
        let obj = input.as_object().ok_or_else(|| invalid("The rule is invalid."))?;
        if obj.len() != 1 || !obj.contains_key("ref") {
            return Err(invalid("The rule is invalid."));
        }
        let target = parse_approval_rule_row_ref(obj.get("ref").ok_or_else(|| invalid("Missing rule ref."))?)
            .map_err(|_| invalid("The rule is invalid."))?;
        self.write_found(|| self.ports.remove_rule(target)).await
    }

    fn refused(&self, error: &str) -> HostError {
        self.ports.log("A rules change from a paired device was refused.", error);
        HostError::service(ErrorCode::RevisionConflict, REFUSED_MESSAGE, 409)
    }

    async fn check_readable(&self) -> HostResult<()> {
        let before = self.ports.list_rules().await?;
        if before.get("unreadable").and_then(Value::as_bool) == Some(true) {
            return Err(HostError::service(ErrorCode::RevisionConflict, UNREADABLE_MESSAGE, 409));
        }
        Ok(())
    }

    async fn write<'a, F>(&'a self, change: F) -> HostResult<Value>
    where
        F: FnOnce() -> BoxFut<'a, Result<(), String>>,
    {
        self.check_readable().await?;
        change().await.map_err(|error| self.refused(&error))?;
        self.rules().await
    }

    async fn write_found<'a, F>(&'a self, change: F) -> HostResult<Value>
    where
        F: FnOnce() -> BoxFut<'a, Result<bool, String>>,
    {
        self.check_readable().await?;
        let changed = change().await.map_err(|error| self.refused(&error))?;
        if !changed {
            return Err(gone());
        }
        self.rules().await
    }
}

impl ApprovalSettingsPort for AidenRemoteApprovalSettingsService {
    fn mode(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(Self::mode(self))
    }

    fn set_mode<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(Self::set_mode(self, body))
    }

    fn rules(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(Self::rules(self))
    }

    fn add_rule<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(Self::add_rule(self, body))
    }

    fn picker(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(Self::picker(self))
    }

    fn change_rule<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(Self::change_rule(self, body))
    }

    fn remove_rule<'a>(&'a self, body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(Self::remove_rule(self, body))
    }
}
