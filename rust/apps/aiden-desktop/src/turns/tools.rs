//! The v0.1 tool catalog (`WorkspaceTools`): coding tools over a chat's workspace folder plus
//! `web_fetch` (public-only) and `web_search` (default Exa anonymous route), gated by settings,
//! wrapped in [`SideBySidePolicy`], and reviewed through the 9-step approval gate (`workspace_tool_approval`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_agent_core::{AgentTool, SpecTool};
use aiden_approvals::approval_mode::{
    ApprovalMode, MacGrantClass, effective_approval_mode, parse_approval_mode, workspace_approval_policy,
};
use aiden_approvals::gate::GateAccess;
use aiden_approvals::rules::{MAC_GRANT_OFFER, SCOPED_APPROVAL_OFFER};
use aiden_approvals::workspace_tool_approval::{
    RunModeGrants, WorkspaceBlockReason, WorkspaceToolApproval, WorkspaceToolApprovalInput, workspace_tool_approval,
};
use aiden_chat_orchestration::{ApprovalAsk, ApprovalNeed, ToolCatalog};
use aiden_config::PortableConfigStores;
use aiden_core::Clock;
use aiden_json::{Object, Value};
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools, summarize_tool_call};
use aiden_tools::seam::ToolSpec;
use aiden_tools::side_by_side::SideBySidePolicy;
use aiden_tools::web::{FetchPage, WebFetchSettings, public_fetch_page, web_fetch_tool, web_search_tool};
use aiden_web::search::registry::{
    CredentialMode, ProviderReadiness, RouteEntry, WebSearchSettings, fresh_web_search_settings,
    migrate_web_search_settings, parse_web_search_settings,
};
use aiden_web::search::{AdapterFor, ExaAdapter, WebSearchService, default_adapter_for};
use aiden_web::transport::{AllowAddress, Lookup, WebFetchOptions, fetch_public_page};

#[derive(Default)]
struct WebToolsOverrides {
    exa_endpoint: Option<String>,
    fetch_page: Option<FetchPage>,
}

/// Process-local runtime configuration and test-only loopback transport overrides for web tools.
#[derive(Default)]
pub struct WebToolsRuntime(Mutex<WebToolsOverrides>);

impl std::fmt::Debug for WebToolsRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebToolsRuntime").finish_non_exhaustive()
    }
}

impl WebToolsRuntime {
    /// Tests only: inject a loopback Exa endpoint and/or a public-only fetch resolver override.
    /// No production path (no env var, flag or setting) calls this.
    #[doc(hidden)]
    pub fn set_for_tests(&self, exa_endpoint: Option<String>, fetch_page: Option<FetchPage>) {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        guard.exa_endpoint = exa_endpoint;
        guard.fetch_page = fetch_page;
    }

    fn snapshot(&self) -> (Option<String>, Option<FetchPage>) {
        let guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        (guard.exa_endpoint.clone(), guard.fetch_page.clone())
    }
}

/// Tests only: builds a [`FetchPage`] over [`fetch_public_page`] with an injectable resolver and
/// address predicate (still runs all per-hop checks, 5 MiB, 20 s, and 5-redirect bounds).
#[doc(hidden)]
pub fn loopback_fetch_page(lookup: Arc<dyn Lookup>, allow_address: AllowAddress) -> FetchPage {
    Arc::new(move |url, signal| {
        let mut options = WebFetchOptions {
            lookup: Some(Arc::clone(&lookup)),
            allow_address: Some(Arc::clone(&allow_address)),
            ..WebFetchOptions::default()
        };
        if let Some(signal) = signal.cloned() {
            options.cancel = Some(Arc::new(move || signal.aborted().then(|| "The operation was aborted.".to_owned())));
        }
        fetch_public_page(url, &options)
    })
}

/// The v0.1 tools for a chat: coding tools (when a workspace folder is bound and accessible),
/// `web_search` and `web_fetch` (gated by settings), all wrapped in [`SideBySidePolicy`].
pub struct WorkspaceTools {
    /// Chat id -> workspace folder.
    pub folders: Arc<Mutex<HashMap<String, PathBuf>>>,
    /// Chat id -> (workspace id, folder).
    pub workspaces: Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    /// Portable/local config & settings stores.
    pub stores: Arc<PortableConfigStores>,
    /// The environment `run_command` children see (from the launch `EnvSnapshot`).
    pub env: Vec<(String, String)>,
    pub clock: Arc<dyn Clock>,
    /// Shared side-by-side concurrency policy (`MAX_SIDE_BY_SIDE_TOOL_CALLS`).
    pub side_by_side: Arc<SideBySidePolicy>,
    /// Test-only loopback overrides (all `None` in production).
    pub web_runtime: Arc<WebToolsRuntime>,
}

/// Builds [`WorkspaceTools`] from the desktop [`Services`](crate::app::Services) and [`LaunchEnv`](crate::app::LaunchEnv).
pub fn workspace_tools(services: &crate::app::Services, env: &crate::app::LaunchEnv) -> WorkspaceTools {
    WorkspaceTools {
        folders: services.tool_folders.clone(),
        workspaces: services.chat_workspaces.clone(),
        stores: services.stores.clone(),
        env: env.child_env.clone(),
        clock: env.clock.clone(),
        side_by_side: Arc::new(SideBySidePolicy::default()),
        web_runtime: services.web_tools.clone(),
    }
}

fn find_workspace_record(local_doc: Option<&Value>, workspace_id: &str) -> Option<Value> {
    local_doc?
        .get("workspaces")?
        .as_array()?
        .iter()
        .find(|w| w.get("id").and_then(Value::as_str) == Some(workspace_id))
        .cloned()
}

fn workspace_permission(local_doc: Option<&Value>, workspace_id: Option<&str>) -> Option<String> {
    let id = workspace_id?;
    find_workspace_record(local_doc, id)?.get("permission").and_then(Value::as_str).map(str::to_owned)
}

/// Resolves `settings.webSearch` from `settings.json` + `userData/config.json`, matching TS
/// `getWebSearchSettings` after the startup migration in `config-store-core.ts` (default ON for
/// fresh profiles with route `[{ providerId: "exa", credentialMode: "anonymous" }]`). A settings
/// file that cannot be read projects closed (`{ ...freshWebSearchSettings(), enabled: false }`).
pub fn resolve_web_search_settings(settings_doc: Option<&Value>, local_doc: Option<&Value>) -> WebSearchSettings {
    let closed = || WebSearchSettings { enabled: false, ..fresh_web_search_settings() };
    let Some(settings_doc) = settings_doc else { return closed() };
    let settings_obj = settings_doc.get("settings").and_then(Value::as_object);
    if let Some(raw) = settings_obj.and_then(|s| s.get("webSearch")) {
        return parse_web_search_settings(raw).unwrap_or_else(closed);
    }
    let local = local_doc.and_then(Value::as_object);
    // `local.webSearchProfileKind ?? (typeof local.aidenDirMigratedAt === "number" ? "upgrade"
    //   : local.seeded === false ? "fresh" : "upgrade")`.
    let profile_kind = local
        .and_then(|l| l.get("webSearchProfileKind"))
        .and_then(Value::as_str)
        .filter(|k| matches!(*k, "fresh" | "upgrade"))
        .unwrap_or_else(|| {
            if local.and_then(|l| l.get("aidenDirMigratedAt")).and_then(Value::as_f64).is_some() {
                "upgrade"
            } else if local.and_then(|l| l.get("seeded")).and_then(Value::as_bool) == Some(false) {
                "fresh"
            } else {
                "upgrade"
            }
        });
    let mut evidence = Object::new();
    evidence.insert("profileKind", Value::from(profile_kind));
    evidence.insert("hasPersistedProfile", Value::Bool(profile_kind == "upgrade"));
    if let Some(seeded) = local.and_then(|l| l.get("seeded")) {
        evidence.insert("seeded", seeded.clone());
    }
    if let Some(onboarding) = settings_obj.and_then(|s| s.get("onboarding")) {
        evidence.insert("onboarding", onboarding.clone());
    }
    let mut input = Object::new();
    if let Some(exa) = settings_obj.and_then(|s| s.get("exaEnabled")) {
        input.insert("exaEnabled", exa.clone());
    }
    input.insert("evidence", Value::Object(evidence));
    migrate_web_search_settings(&Value::Object(input)).unwrap_or_else(|_| closed())
}

/// Resolves `settings.webFetch` from `settings.json` (`defaultWebFetchSettings`: enabled = true;
/// any malformed or unsupported document, or an unreadable settings file, fails closed as disabled).
pub fn resolve_web_fetch_settings(settings_doc: Option<&Value>) -> WebFetchSettings {
    let Some(settings_doc) = settings_doc else { return WebFetchSettings { enabled: false } };
    let settings_obj = settings_doc.get("settings").and_then(Value::as_object);
    let Some(raw) = settings_obj.and_then(|s| s.get("webFetch")) else {
        return WebFetchSettings::default();
    };
    let Some(o) = raw.as_object() else {
        return WebFetchSettings { enabled: false };
    };
    if o.get("version").and_then(Value::as_f64) != Some(1.0) {
        return WebFetchSettings { enabled: false };
    }
    let Some(enabled) = o.get("enabled").and_then(Value::as_bool) else {
        return WebFetchSettings { enabled: false };
    };
    let Some(extract) = o.get("extract").and_then(Value::as_object) else {
        return WebFetchSettings { enabled: false };
    };
    if extract.get("enabled").and_then(Value::as_bool).is_none()
        || extract.get("model").and_then(Value::as_str) != Some("cloudflare-clairic")
    {
        return WebFetchSettings { enabled: false };
    }
    if let Some(account_id) = extract.get("accountId") {
        let valid = account_id.as_str().is_some_and(|s| {
            let trimmed = aiden_shared::js::trim(s).to_ascii_lowercase();
            trimmed == s && trimmed.len() == 32 && trimmed.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        if !valid {
            return WebFetchSettings { enabled: false };
        }
    }
    WebFetchSettings { enabled }
}

impl ToolCatalog for WorkspaceTools {
    fn tools(&self, chat_id: &str) -> Vec<Arc<dyn AgentTool>> {
        let folder = self.folders.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
        let workspace_id =
            self.workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).map(|(id, _)| id.clone());
        let settings_doc = self.stores.settings.load().ok();
        let local_doc = self.stores.local.load().ok();
        let permission = workspace_permission(local_doc.as_ref(), workspace_id.as_deref());

        let mut specs: Vec<Arc<ToolSpec>> = Vec::new();
        if let Some(folder) = folder
            && permission.as_deref() != Some("none")
        {
            let options = CodingToolsOptions::new(self.env.clone(), self.clock.clone());
            specs.extend(build_coding_tools(folder, options).into_iter().map(Arc::new));
        }

        let (exa_endpoint, fetch_override) = self.web_runtime.snapshot();
        let web_search_settings = resolve_web_search_settings(settings_doc.as_ref(), local_doc.as_ref());
        let adapter_for: AdapterFor = match exa_endpoint {
            Some(endpoint) => Arc::new(move |entry: &RouteEntry| {
                (entry.provider_id == "exa" && entry.credential_mode == CredentialMode::Anonymous).then(|| {
                    Arc::new(ExaAdapter::with_endpoint_for_tests(endpoint.clone()))
                        as Arc<dyn aiden_web::search::SearchAdapter>
                })
            }),
            None => default_adapter_for(),
        };
        let search_service = Arc::new(WebSearchService::new(adapter_for));
        if let Ok(prepared) = search_service.prepare(&web_search_settings, &|_| ProviderReadiness::default())
            && prepared.enabled
            && prepared.attempts.iter().any(|a| a.ready && a.adapter.is_some())
        {
            let prepared = Arc::new(prepared);
            let run = Arc::new(
                move |request: &aiden_web::search::core::WebSearchRequest,
                      signal: Option<&aiden_approvals::coordinator::AbortSignal>| {
                    let cancel = signal.cloned().map(|sig| {
                        Arc::new(move || sig.aborted().then(|| "The operation was aborted.".to_owned()))
                            as aiden_web::transport::CancelProbe
                    });
                    search_service.execute(&prepared, request, cancel.as_ref()).map_err(|err| {
                        if err.kind == "cancelled" {
                            aiden_tools::seam::ToolError::aborted()
                        } else {
                            aiden_tools::seam::ToolError::new(err.message)
                        }
                    })
                },
            );
            specs.push(Arc::new(web_search_tool(run)));
        }

        let web_fetch_settings = resolve_web_fetch_settings(settings_doc.as_ref());
        let fetch_page = fetch_override.unwrap_or_else(public_fetch_page);
        if let Some(fetch_spec) = web_fetch_tool(web_fetch_settings, web_search_settings.enabled, fetch_page) {
            specs.push(Arc::new(fetch_spec));
        }

        self.side_by_side
            .apply(&specs)
            .into_iter()
            .map(|spec| Arc::new(SpecTool((*spec).clone())) as Arc<dyn AgentTool>)
            .collect()
    }
}

/// What the model hears when a Block rule in Settings → Approvals stops a call (`llm-client.ts`).
pub const BLOCK_RULE_REASON: &str = "A Block rule in Settings → Approvals stops this. Do not try it another way.";

/// Evaluates one tool call through the 9-step approval gate (`workspace_tool_approval`).
///
/// Reads `settings.json` (`approvalMode`) and `userData/config.json` (`workspaces`) so `web_fetch`,
/// `web_search`, read-only coding tools and workspace mutations all pass through the exact same gate.
///
/// Deviation (stricter than TS, recorded for v0.2): TS `llm-client.ts` always runs a workspace chat
/// under its approval mode (`generationApprovalPolicy` + `legacyAccessOf`). This build has no
/// "Allow in this workspace" Mac-grant write or Auto judge yet, so a workspace with no explicit
/// mode anywhere keeps the legacy Ask card with exact-action scopes. A legacy
/// `permission: "full"` workspace needs neither, so it runs as TS `legacyAccessOf` says (Never
/// ask with both Mac grants is full). With an explicit mode the gate input matches TS. No remembered approvals are read here;
/// `aiden-chat-orchestration` matches them before asking.
pub fn review_workspace_tool_call(
    stores: &PortableConfigStores,
    workspaces: &Arc<Mutex<HashMap<String, (String, PathBuf)>>>,
    chat_id: &str,
    tool_name: &str,
    args: &Object,
) -> ApprovalNeed {
    let workspace = workspaces.lock().unwrap_or_else(PoisonError::into_inner).get(chat_id).cloned();
    let settings_doc = stores.settings.load().ok();
    let local_doc = stores.local.load().ok();
    let ws_record = workspace.as_ref().and_then(|(id, _)| find_workspace_record(local_doc.as_ref(), id));

    let settings_inner = settings_doc.as_ref().and_then(|d| d.get("settings"));
    let global_mode = effective_approval_mode(settings_inner, true);
    let has_explicit_mode = settings_inner.and_then(|s| parse_approval_mode(s.get("approvalMode"))).is_some()
        || ws_record.as_ref().and_then(|w| parse_approval_mode(w.get("approvalMode"))).is_some();
    let policy = workspace_approval_policy(ws_record.as_ref(), global_mode);

    // TS: `workspace?.permission ?? "ask"` without a workspace; `legacyAccessOf` with one.
    let permission = if workspace.is_none() {
        GateAccess::Ask
    } else if policy.chat_only {
        GateAccess::None
    } else if (has_explicit_mode || policy.legacy_full)
        && policy.mode == ApprovalMode::Never
        && policy.mac_grants.contains(&MacGrantClass::Shell)
        && policy.mac_grants.contains(&MacGrantClass::Files)
    {
        GateAccess::Full
    } else {
        GateAccess::Ask
    };

    let args_value = Value::Object(args.clone());
    let mut input = WorkspaceToolApprovalInput::new(tool_name, args_value.clone(), permission);
    if let Some((ref workspace_id, ref folder)) = workspace {
        input.workspace_id = Some(workspace_id.clone());
        input.workspace_identity = crate::turns::generation::workspace_identity(folder);
    }
    if has_explicit_mode || policy.legacy_full {
        input.approval = Some(RunModeGrants { mode: policy.mode, mac_grants: policy.mac_grants });
    }

    let decision = workspace_tool_approval(&input).decision;
    match decision {
        WorkspaceToolApproval::Allow { .. } => ApprovalNeed::Allow,
        // `memory` goes to the memory policy; no memory tool is in the v0.1 catalog.
        WorkspaceToolApproval::Memory => ApprovalNeed::Allow,
        // `llm-client.ts`: a rules-page Block refuses the call and tells the model not to work around it.
        WorkspaceToolApproval::Block { reason: WorkspaceBlockReason::Rule } => {
            ApprovalNeed::Refuse(BLOCK_RULE_REASON.to_owned())
        }
        // No hooks run in v0.1; fail closed so the person decides.
        WorkspaceToolApproval::Block { .. } => ApprovalNeed::Ask(Box::new(ApprovalAsk {
            summary: summarize_tool_call(tool_name, &args_value),
            details: None,
            scopes: None,
            rule_target: None,
        })),
        WorkspaceToolApproval::Ask { rule_target, mac_grant } => {
            let summary = summarize_tool_call(tool_name, &args_value);
            let pattern = match tool_name {
                "run_command" => args.get("command").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
                _ => String::new(),
            };
            let preview = match tool_name {
                "run_command" => Some(aiden_json::json!({ "kind": "command", "command": pattern })),
                _ => None,
            };
            let scopes = if mac_grant.is_some() {
                Some(MAC_GRANT_OFFER.to_vec())
            } else if rule_target.is_some() {
                Some(SCOPED_APPROVAL_OFFER.to_vec())
            } else {
                None
            };
            ApprovalNeed::Ask(Box::new(ApprovalAsk { summary, details: preview, scopes, rule_target }))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use aiden_config::{ConfigRoots, StoreHooks};
    use aiden_core::{FakeClock, SequentialIds};
    use aiden_tools::seam::ExecutionMode;
    use tempfile::TempDir;

    use super::*;

    fn test_stores(root: &Path) -> Arc<PortableConfigStores> {
        let user_data = root.join("userData");
        let config_dir = root.join("aiden");
        let home = root.join("home");
        std::fs::create_dir_all(&user_data).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        Arc::new(PortableConfigStores::new(
            ConfigRoots { portable: config_dir, user_data, home },
            StoreHooks {
                clock: Some(Arc::new(FakeClock::new(1_767_225_600_000))),
                ids: Some(Arc::new(SequentialIds::new(1, 1))),
                ..StoreHooks::default()
            },
        ))
    }

    #[test]
    fn fresh_profile_registers_coding_and_web_tools_with_side_by_side_policy() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let stores = test_stores(temp.path());
        assert_eq!(stores.ensure_migrated(), aiden_config::stores::Migration::Complete);

        let folders = Arc::new(Mutex::new(HashMap::from([("c1".to_owned(), workspace.clone())])));
        let workspaces = Arc::new(Mutex::new(HashMap::from([("c1".to_owned(), ("w1".to_owned(), workspace))])));
        let catalog = WorkspaceTools {
            folders,
            workspaces,
            stores: stores.clone(),
            env: Vec::new(),
            clock: Arc::new(FakeClock::new(1_767_225_600_000)),
            side_by_side: Arc::new(SideBySidePolicy::default()),
            web_runtime: Arc::new(WebToolsRuntime::default()),
        };

        let tools = catalog.tools("c1");
        let names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"write_file"));
        assert!(names.contains(&"web_search"));
        assert!(names.contains(&"web_fetch"));
        let write_mode = tools.iter().find(|t| t.name() == "write_file").unwrap().execution_mode();
        assert_eq!(write_mode, Some(ExecutionMode::Sequential));
        let fetch_mode = tools.iter().find(|t| t.name() == "web_fetch").unwrap().execution_mode();
        assert_eq!(fetch_mode, None);

        // Disabling webFetch hides only web_fetch; disabling webSearch hides both.
        let mut patch = Object::new();
        patch.insert("webFetch", aiden_json::json!({ "version": 1, "enabled": false, "extract": { "enabled": false, "model": "cloudflare-clairic" } }));
        stores.patch_settings(patch).unwrap();
        let names_no_fetch: Vec<String> = catalog.tools("c1").into_iter().map(|t| t.name().to_owned()).collect();
        assert!(names_no_fetch.contains(&"web_search".to_owned()));
        assert!(!names_no_fetch.contains(&"web_fetch".to_owned()));

        let mut disable_search = Object::new();
        disable_search.insert(
            "webSearch",
            aiden_json::json!({
                "version": 2,
                "enabled": false,
                "selection": { "mode": "automatic", "route": [{ "providerId": "exa", "credentialMode": "anonymous" }], "fallbackOn": ["transient"] },
                "providerConfig": {}
            }),
        );
        stores.patch_settings(disable_search).unwrap();
        let names_no_web: Vec<String> = catalog.tools("c1").into_iter().map(|t| t.name().to_owned()).collect();
        assert!(!names_no_web.contains(&"web_search".to_owned()));
        assert!(!names_no_web.contains(&"web_fetch".to_owned()));
    }

    #[test]
    fn nine_step_gate_allows_web_tools_and_asks_for_workspace_mutations() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let stores = test_stores(temp.path());
        let workspaces = Arc::new(Mutex::new(HashMap::from([("c1".to_owned(), ("w1".to_owned(), workspace))])));

        assert_eq!(
            review_workspace_tool_call(&stores, &workspaces, "c1", "web_search", &Object::new()),
            ApprovalNeed::Allow
        );
        assert_eq!(
            review_workspace_tool_call(&stores, &workspaces, "c1", "web_fetch", &Object::new()),
            ApprovalNeed::Allow
        );
        let write_args: Object = [("path", Value::from("a.txt")), ("content", Value::from("hi"))].into_iter().collect();
        assert!(matches!(
            review_workspace_tool_call(&stores, &workspaces, "c1", "write_file", &write_args),
            ApprovalNeed::Ask(_)
        ));
    }

    #[test]
    fn a_chat_without_a_workspace_runs_web_tools_under_ask_access() {
        let temp = TempDir::new().unwrap();
        let stores = test_stores(temp.path());
        let workspaces = Arc::new(Mutex::new(HashMap::new()));
        for tool in ["web_search", "web_fetch"] {
            assert_eq!(
                review_workspace_tool_call(&stores, &workspaces, "c1", tool, &Object::new()),
                ApprovalNeed::Allow
            );
        }
    }

    #[test]
    fn web_search_follows_the_ts_profile_kind_and_fails_closed_without_settings() {
        let settings = aiden_json::json!({ "settings": {} });
        // `webSearchProfileKind` wins.
        let fresh = aiden_json::json!({ "webSearchProfileKind": "fresh", "aidenDirMigratedAt": 1 });
        assert!(resolve_web_search_settings(Some(&settings), Some(&fresh)).enabled);
        // An earlier Aiden folder migration means an upgraded profile: off unless legacy Exa was on.
        let migrated = aiden_json::json!({ "aidenDirMigratedAt": 1 });
        assert!(!resolve_web_search_settings(Some(&settings), Some(&migrated)).enabled);
        let legacy_on = aiden_json::json!({ "settings": { "exaEnabled": true } });
        assert!(resolve_web_search_settings(Some(&legacy_on), Some(&migrated)).enabled);
        // `seeded: false` without a migration stamp is a fresh profile.
        let unseeded = aiden_json::json!({ "seeded": false });
        assert!(resolve_web_search_settings(Some(&settings), Some(&unseeded)).enabled);
        // No local evidence reads as an upgrade.
        assert!(!resolve_web_search_settings(Some(&settings), None).enabled);
        // An unreadable settings file projects both tools closed.
        assert!(!resolve_web_search_settings(None, Some(&fresh)).enabled);
        assert!(!resolve_web_fetch_settings(None).enabled);
        assert!(resolve_web_fetch_settings(Some(&settings)).enabled);
    }
}
