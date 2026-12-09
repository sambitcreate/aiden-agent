//! IPC / command handlers for Settings → Hooks (`main/handlers/hooks.ts`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use serde_json::{Value, json};

use crate::config::{MAX_HOOK_COMMAND_LENGTH, max_hook_timeout_seconds, normalize_workspace_root};
use crate::service::{HookChange, HookOrigin, HookProposalInput, HookService, HookTestTarget};
use crate::settings::{HOOK_MAX_MATCHER_LENGTH, HOOK_MAX_NAME_LENGTH, HooksOverview, HooksWorkspaceLabel};
use crate::types::{HookEvent, HookScope};

const MAX_ID_LENGTH: usize = 300;

fn is_control_char(c: char) -> bool {
    let cp = c as u32;
    cp <= 0x1f || cp == 0x7f
}

fn is_hex_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn invalid() -> String {
    "Invalid hooks request.".to_owned()
}

fn check_id(value: &Value) -> Result<String, String> {
    let s = value.as_str().ok_or_else(invalid)?;
    if s.is_empty() || s.chars().count() > MAX_ID_LENGTH || s.chars().any(is_control_char) {
        return Err(invalid());
    }
    Ok(s.to_owned())
}

fn check_bool(value: &Value) -> Result<bool, String> {
    value.as_bool().ok_or_else(invalid)
}

fn optional_text(value: Option<&Value>, max: usize) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if s.chars().count() > max || s.chars().any(is_control_char) {
                return Err(invalid());
            }
            let trimmed = s.trim();
            if trimmed.is_empty() { Ok(None) } else { Ok(Some(trimmed.to_owned())) }
        }
        _ => Err(invalid()),
    }
}

/// Dependencies for [`HookHandlers`].
pub struct HookHandlerDeps {
    pub service: Arc<dyn Fn() -> Option<HookService> + Send + Sync>,
    pub workspaces: Arc<dyn Fn() -> Vec<HooksWorkspaceLabel> + Send + Sync>,
    pub broadcast: Arc<dyn Fn(&HookChange) + Send + Sync>,
    pub env: BTreeMap<String, String>,
    pub hooks_supported: Arc<dyn Fn() -> bool + Send + Sync>,
    pub require_sender: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// Validated handler surface matching `main/handlers/hooks.ts`.
pub struct HookHandlers {
    deps: HookHandlerDeps,
    unsub: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Drop for HookHandlers {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.unsub.lock()
            && let Some(unsub) = guard.take()
        {
            unsub();
        }
    }
}

impl HookHandlers {
    pub fn new(deps: HookHandlerDeps) -> Self {
        Self { deps, unsub: Mutex::new(None) }
    }

    fn ready(&self) -> Result<HookService, String> {
        if !(self.deps.hooks_supported)() {
            return Err("Hooks need macOS or Linux.".to_owned());
        }
        let service =
            (self.deps.service)().ok_or_else(|| "Hooks are still starting. Try again in a moment.".to_owned())?;
        if let Ok(mut guard) = self.unsub.lock()
            && guard.is_none()
        {
            let broadcast = self.deps.broadcast.clone();
            let unsub = service.on_change(Arc::new(move |change| {
                broadcast(change);
            }));
            *guard = Some(Box::new(unsub));
        }
        Ok(service)
    }

    fn known_workspaces(&self) -> Vec<HooksWorkspaceLabel> {
        let mut seen = IndexSet::new();
        let mut labels = Vec::new();
        for ws in (self.deps.workspaces)() {
            if !Path::new(&ws.workspace_root).is_absolute() {
                continue;
            }
            let root = normalize_workspace_root(&ws.workspace_root);
            if seen.insert(root.clone()) {
                labels.push(HooksWorkspaceLabel { workspace_root: root, name: ws.name });
            }
        }
        labels
    }

    /// Dispatch a named IPC channel (`hooks:list`, `hooks:save`, etc.).
    pub async fn handle(&self, channel: &str, args: &[Value]) -> Result<Value, String> {
        (self.deps.require_sender)()?;
        match channel {
            "hooks:list" => {
                let overview = self.list().await?;
                serde_json::to_value(overview).map_err(|e| e.to_string())
            }
            "hooks:approveProposal" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                let res = self.ready()?.approve_proposal(&id).await;
                Ok(hook_result_to_json(res))
            }
            "hooks:rejectProposal" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                Ok(Value::Bool(self.ready()?.reject_proposal(&id)))
            }
            "hooks:save" => {
                let req = args.first().ok_or_else(invalid)?;
                let res = self.save(req).await?;
                Ok(hook_result_to_json(res))
            }
            "hooks:approveDigest" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                let digest = args.get(1).and_then(Value::as_str).ok_or_else(invalid)?;
                if !is_hex_digest(digest) {
                    return Err(invalid());
                }
                let res = self.ready()?.approve_digest(&id, digest).await;
                Ok(hook_result_to_json(res))
            }
            "hooks:setEnabled" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                let enabled = check_bool(args.get(1).ok_or_else(invalid)?)?;
                Ok(Value::Bool(self.ready()?.set_enabled(&id, enabled).await?))
            }
            "hooks:delete" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                let res = self.ready()?.delete_hook(&id).await;
                Ok(match res {
                    Ok(()) => json!({ "ok": true }),
                    Err(reason) => json!({ "ok": false, "reason": reason }),
                })
            }
            "hooks:setPaused" => {
                let paused = check_bool(args.first().ok_or_else(invalid)?)?;
                self.ready()?.set_paused(paused).await?;
                Ok(Value::Bool(true))
            }
            "hooks:test" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                let digest = args.get(1).and_then(Value::as_str).ok_or_else(invalid)?;
                let res = self.test_saved(&id, digest).await?;
                Ok(match res {
                    Ok(v) => json!({
                        "ok": true,
                        "value": {
                            "hookId": v.hook_id,
                            "matched": v.matched,
                            "payload": v.payload,
                            "exitCode": v.exit_code,
                            "timedOut": v.timed_out,
                            "durationMs": v.duration_ms,
                            "stdout": v.stdout,
                            "stderr": v.stderr,
                            "outcome": v.outcome,
                        }
                    }),
                    Err(reason) => json!({ "ok": false, "reason": reason }),
                })
            }
            "hooks:runLog" => {
                let id = check_id(args.first().ok_or_else(invalid)?)?;
                let log = self.ready()?.get_run_log(&id);
                serde_json::to_value(log).map_err(|e| e.to_string())
            }
            _ => Err(format!("Unknown hooks channel: {channel}")),
        }
    }

    /// Validated `hooks:test` returning the typed [`crate::service::HookTestResult`].
    pub async fn test_saved(
        &self,
        id: &str,
        digest: &str,
    ) -> Result<Result<crate::service::HookTestResult, String>, String> {
        (self.deps.require_sender)()?;
        let id = check_id(&Value::String(id.to_owned()))?;
        if !is_hex_digest(digest) {
            return Err(invalid());
        }
        Ok(self.ready()?.test_hook(HookTestTarget::Saved { hook_id: id, digest: digest.to_owned() }, None).await)
    }

    pub async fn list(&self) -> Result<HooksOverview, String> {
        let service = if (self.deps.hooks_supported)() { (self.deps.service)() } else { None };
        let Some(service) = service else {
            return Ok(HooksOverview {
                available: false,
                hooks: Vec::new(),
                paused: false,
                disabled_by_environment: self.deps.env.get("AIDEN_HOOKS").map(String::as_str) == Some("0"),
                workspace_files: Vec::new(),
                proposals: Vec::new(),
                workspaces: Vec::new(),
            });
        };
        let _ = self.ready()?;
        let workspaces = self.known_workspaces();
        let scoped = if workspaces.is_empty() {
            None
        } else {
            let scopes: Vec<HookScope> =
                workspaces.iter().map(|w| HookScope::Workspace { workspace_root: w.workspace_root.clone() }).collect();
            Some(service.list_hooks(Some(&scopes)).await?)
        };
        let all = service.list_hooks(None).await?;
        let mut hooks = IndexMap::new();
        for h in all.hooks.into_iter().chain(scoped.as_ref().into_iter().flat_map(|s| s.hooks.clone())) {
            hooks.entry(h.id.clone()).or_insert(h);
        }
        let mut files = IndexMap::new();
        for f in all.workspace_files {
            files.insert(f.workspace_root.clone(), f);
        }
        if let Some(scoped) = scoped {
            for f in scoped.workspace_files {
                files.insert(f.workspace_root.clone(), f);
            }
        }
        Ok(HooksOverview {
            available: true,
            hooks: hooks.into_values().collect(),
            paused: all.paused,
            disabled_by_environment: all.disabled_by_environment,
            workspace_files: files.into_values().collect(),
            proposals: service.list_proposals(),
            workspaces,
        })
    }

    async fn save(&self, request: &Value) -> Result<Result<Option<crate::types::HookListing>, String>, String> {
        let input = request.as_object().ok_or_else(invalid)?;
        let scope_input = input.get("scope").and_then(Value::as_object).ok_or_else(invalid)?;
        let scope = match scope_input.get("kind").and_then(Value::as_str) {
            Some("global") => HookScope::Global,
            Some("workspace") => {
                let raw_root = scope_input.get("workspaceRoot").and_then(Value::as_str).ok_or_else(invalid)?;
                if !Path::new(raw_root).is_absolute() {
                    return Err(invalid());
                }
                let root = normalize_workspace_root(raw_root);
                if !self.known_workspaces().iter().any(|w| w.workspace_root == root) {
                    return Err(invalid());
                }
                HookScope::Workspace { workspace_root: root }
            }
            _ => return Err(invalid()),
        };
        let event_str = input.get("event").and_then(Value::as_str).ok_or_else(invalid)?;
        let hook_event = HookEvent::parse(event_str).ok_or_else(invalid)?;
        let raw_cmd = input.get("command").and_then(Value::as_str).ok_or_else(invalid)?;
        if raw_cmd.contains('\0') || raw_cmd.chars().count() > MAX_HOOK_COMMAND_LENGTH {
            return Err(invalid());
        }
        let command = raw_cmd.trim().to_owned();
        if command.is_empty() {
            return Err(invalid());
        }
        let is_async = match input.get("async") {
            None => false,
            Some(v) => check_bool(v)?,
        };
        let timeout: Option<f64> = match input.get("timeout") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let n = v.as_f64().ok_or_else(invalid)?;
                if !n.is_finite() || n.fract() != 0.0 || n < 1.0 || n > max_hook_timeout_seconds(Some(is_async)) {
                    return Err(invalid());
                }
                Some(n)
            }
        };
        let fail_closed = match input.get("failClosed") {
            None => false,
            Some(v) => check_bool(v)?,
        };
        if fail_closed && (hook_event != HookEvent::PreToolUse || is_async) {
            return Err(invalid());
        }
        let matcher = optional_text(input.get("matcher"), HOOK_MAX_MATCHER_LENGTH)?;
        let name = optional_text(input.get("name"), HOOK_MAX_NAME_LENGTH)?;
        let existing_id = match input.get("id") {
            None | Some(Value::Null) => None,
            Some(v) => Some(check_id(v)?),
        };
        let env_allow = match input.get("envAllow") {
            None | Some(Value::Null) => None,
            Some(Value::Array(items)) => {
                let mut names = Vec::with_capacity(items.len());
                for item in items {
                    let s = item.as_str().ok_or_else(invalid)?;
                    names.push(s.to_owned());
                }
                Some(names)
            }
            Some(_) => return Err(invalid()),
        };
        let mut handler = serde_json::Map::new();
        handler.insert("type".to_owned(), Value::String("command".to_owned()));
        handler.insert("command".to_owned(), Value::String(command));
        if let Some(t) = timeout {
            handler.insert("timeout".to_owned(), json!(t as u64));
        }
        if fail_closed {
            handler.insert("failClosed".to_owned(), Value::Bool(true));
        }
        if is_async {
            handler.insert("async".to_owned(), Value::Bool(true));
        }
        if let Some(env_allow) = env_allow {
            handler.insert("envAllow".to_owned(), json!(env_allow));
        }
        let res = self
            .ready()?
            .save_hook(HookProposalInput {
                scope,
                event: hook_event.as_str().to_owned(),
                matcher,
                handler: Some(Value::Object(handler)),
                name,
                existing_id,
                delete: false,
                origin: HookOrigin::Owner,
            })
            .await;
        Ok(res)
    }
}

fn hook_result_to_json<T: serde::Serialize>(res: Result<T, String>) -> Value {
    match res {
        Ok(value) => json!({ "ok": true, "value": value }),
        Err(reason) => json!({ "ok": false, "reason": reason }),
    }
}
