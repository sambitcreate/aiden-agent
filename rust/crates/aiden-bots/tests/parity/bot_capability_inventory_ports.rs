//! port-of: main/services/bot-capability-inventory-ports.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::connection_identity::COMPOSIO_SERVICE_ACCESS_IDENTITY;
use aiden_bots::capability::incarnation_store::BotCapabilityIncarnationStore;
use aiden_bots::capability::inventory_ports::{BotCapabilityInventoryPortDeps, create_bot_capability_inventory_ports};
use aiden_bots::capability::inventory_support::{
    AppSettings, BotApprovedLocationInput, BotResolvedSkill, ProviderConfig,
};
use aiden_bots::capability::shared::CapResult;
use aiden_bots::capability::store_core::{
    BotCapabilityIncarnation, BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace,
};
use aiden_bots::mcp_inventory::bot_composio_service_descriptor;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::server::McpServer;
use aiden_subagent_tools::mcp::read::normalize_subagent_mcp_inventory_v2;
use aiden_subagents::authority_v2::{SubagentMcpScopeV2, SubagentMcpToolScopeV2};

const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct MapIncarnations;

impl BotCapabilityIncarnationStore for MapIncarnations {
    fn reconcile_namespace(
        &self,
        _namespace: BotCapabilityIncarnationNamespace,
        resources: &[BotCapabilityIncarnationInput],
        _partition: Option<&str>,
    ) -> CapResult<Vec<BotCapabilityIncarnation>> {
        Ok(resources
            .iter()
            .map(|resource| BotCapabilityIncarnation {
                source_id: resource.source_id.clone(),
                resource_incarnation: "a".repeat(43),
                credential_incarnation: "b".repeat(43),
            })
            .collect())
    }
}

fn base_deps() -> BotCapabilityInventoryPortDeps {
    BotCapabilityInventoryPortDeps {
        load_opaque_selection_key: Some(Arc::new(|| Ok(vec![0u8; 32]))),
        load_notice_status: Some(Arc::new(|_| Ok(aiden_bots::capability::shared::BotNoticeStatus::Pending))),
        list_providers: Some(Arc::new(|| Ok(Vec::new()))),
        provider_credential_signature: Some(Arc::new(|_, _| Ok(Some(HASH.to_owned())))),
        list_mcp_servers: Some(Arc::new(|| Ok(Vec::new()))),
        inspect_mcp_scopes: Some(Arc::new(|_| Ok(Vec::new()))),
        list_skills: Some(Arc::new(|_| Ok(Vec::new()))),
        list_approved_locations: Some(Arc::new(|| Ok(Vec::new()))),
        incarnations: Some(Arc::new(MapIncarnations)),
        get_settings: Some(Arc::new(|| Ok(AppSettings::default()))),
        web_search_availability: Some(Arc::new(|| Ok(false))),
        subagents_available: Some(Arc::new(|| false)),
        ..BotCapabilityInventoryPortDeps::default()
    }
}

fn provider(value: Value) -> ProviderConfig {
    serde_json::from_value(value).unwrap()
}

fn server(value: Value) -> McpServer {
    McpServer::from_value(&aiden_json::Value::from(value))
}

/// ts: only the exact trusted Composio connection authors a private service identity
#[test]
fn only_the_exact_trusted_composio_connection_authors_a_private_service_identity() {
    let selected = Arc::new(Mutex::new(
        server_from_preset(&get_mcp_preset("composio").unwrap(), None, &McpPresetHost::current()).unwrap(),
    ));
    let selected_for_servers = Arc::clone(&selected);
    let selected_for_scopes = Arc::clone(&selected);
    let tools: Vec<SubagentMcpToolScopeV2> =
        normalize_subagent_mcp_inventory_v2(&[bot_composio_service_descriptor()], &str::to_owned)
            .unwrap()
            .into_iter()
            .map(|tool| tool.scope)
            .collect();
    let mut deps = base_deps();
    deps.list_mcp_servers = Some(Arc::new(move || Ok(vec![selected_for_servers.lock().unwrap().clone()])));
    deps.inspect_mcp_scopes = Some(Arc::new(move |_| {
        let server = selected_for_scopes.lock().unwrap();
        Ok(vec![SubagentMcpScopeV2 {
            server_id: server.id.clone(),
            connection_fingerprint: HASH.to_owned(),
            tools: tools.clone(),
        }])
    }));
    let ports = create_bot_capability_inventory_ports(deps);
    let signal = BotAbortSignal::new();
    let rows = ports.inspect_connections(&signal).unwrap();
    assert_eq!(rows[0]["accessIdentity"], COMPOSIO_SERVICE_ACCESS_IDENTITY);
    {
        let mut current = selected.lock().unwrap();
        current.url = Some("https://connect.composio.dev/mcp/session/other".to_owned());
    }
    let rows = ports.inspect_connections(&signal).unwrap();
    assert!(rows[0].get("accessIdentity").is_none());
    {
        let mut current = selected.lock().unwrap();
        current.id = "custom-composio".to_owned();
        current.preset_id = None;
    }
    let rows = ports.inspect_connections(&signal).unwrap();
    assert!(rows[0].get("accessIdentity").is_none());
}

/// ts: inventory ports project safe exact facts and conservative unavailable connections
#[test]
fn inventory_ports_project_safe_exact_facts_and_conservative_unavailable_connections() {
    let scheduled = Arc::new(AtomicBool::new(true));
    let provider_config = provider(json!({
        "id": "provider",
        "kind": "openai",
        "label": "Provider",
        "baseUrl": "https://example.invalid/v1",
        "models": ["chat", "embed", "zero", "disabled"],
        "modelMetadata": {
            "embed": { "source": "provider", "type": "embedding" },
            "chat": { "source": "provider", "vision": false, "overrides": { "vision": true } },
            "zero": { "source": "provider", "vision": true, "overrides": { "maxImages": 0 } },
            "disabled": { "source": "provider", "vision": true, "overrides": { "vision": false } }
        },
        "needsKey": true,
        "hasKey": true
    }));
    let provider_for_list = provider_config.clone();
    let mut deps = base_deps();
    deps.list_providers = Some(Arc::new(move || Ok(vec![provider_for_list.clone()])));
    deps.provider_credential_signature = Some(Arc::new(|_, _| Ok(Some(HASH.to_owned()))));
    deps.list_mcp_servers = Some(Arc::new(|| {
        Ok(vec![
            server(
                json!({ "id": "live", "name": "Live", "transport": "http", "url": "https://mcp.invalid", "enabled": true }),
            ),
            server(
                json!({ "id": "down", "name": "Down", "transport": "stdio", "command": "secret-command", "enabled": true }),
            ),
        ])
    }));
    deps.inspect_mcp_scopes = Some(Arc::new(|_| {
        let tool = SubagentMcpToolScopeV2::Read { tool_name: "read".to_owned(), schema_hash: HASH.to_owned() };
        Ok(vec![SubagentMcpScopeV2 {
            server_id: "live".to_owned(),
            connection_fingerprint: HASH.to_owned(),
            tools: vec![tool],
        }])
    }));
    deps.list_skills = Some(Arc::new(|_| {
        Ok(vec![BotResolvedSkill {
            source_id: "skill:resolved".to_owned(),
            label: "Skill".to_owned(),
            description: "Does work".to_owned(),
            instructions: "Private".to_owned(),
            available: true,
            incarnation_partition: None,
        }])
    }));
    deps.list_approved_locations = Some(Arc::new(|| {
        Ok(vec![BotApprovedLocationInput {
            source_id: "root_approved".to_owned(),
            label: "Documents".to_owned(),
            description: None,
            available: true,
            scope_fingerprint: HASH.to_owned(),
        }])
    }));
    deps.get_settings = Some(Arc::new({
        let scheduled = Arc::clone(&scheduled);
        move || {
            Ok(AppSettings {
                exa_enabled: Some(true),
                computer_use_enabled: Some(true),
                scheduled_tasks_enabled: Some(scheduled.load(Ordering::SeqCst)),
                skills_enabled: None,
                hidden_models_by_provider: None,
            })
        }
    }));
    deps.web_search_availability = Some(Arc::new(|| Ok(true)));
    deps.subagents_available = Some(Arc::new(|| true));
    deps.computer_use_supported = Some(Arc::new(|| false));
    deps.shell_fingerprint = Some(HASH.to_owned());
    deps.full_mac_scope_fingerprint = Some(HASH.to_owned());
    deps.bot_home_scope_fingerprint = Some(HASH.to_owned());
    let ports = create_bot_capability_inventory_ports(deps);
    let signal = BotAbortSignal::new();
    let providers = ports.list_providers(&signal, &[]).unwrap();
    assert_eq!(providers[0]["models"].as_array().unwrap().len(), 3);
    let image_support: Vec<bool> = providers[0]["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["supportsImages"].as_bool().unwrap())
        .collect();
    assert_eq!(image_support, vec![true, false, false]);
    let files = ports.inspect_mac_files(&signal).unwrap();
    assert_eq!(files["fullMac"]["scopeFingerprint"], HASH);
    assert_eq!(files["approvedLocations"][0]["label"], "Documents");
    let shell = ports.inspect_shell(&signal).unwrap();
    assert_eq!(shell["shellFingerprint"], HASH);
    let connections = ports.inspect_connections(&signal).unwrap();
    assert_eq!(connections[0]["available"], true);
    assert_eq!(connections[1]["available"], false);
    assert_eq!(connections[1]["tools"].as_array().unwrap().len(), 0);
    let skills = ports.inspect_skills(&signal, None).unwrap();
    assert_eq!(skills[0]["available"], true);
    let other = ports.inspect_other_capabilities(&signal).unwrap();
    let find = |kind: &str| other.as_array().unwrap().iter().find(|row| row["kind"] == kind).unwrap().clone();
    assert_eq!(find("web")["available"], true);
    assert_eq!(find("browser")["available"], false);
    assert_eq!(find("computer_use")["available"], false);
    assert_eq!(find("computer")["available"], false);
    let schedules = find("schedules");
    assert_eq!(schedules["available"], true);
    assert_eq!(find("tasks")["available"], true);
    assert_eq!(find("tasks")["label"], "Task tracking");
    assert!(schedules["description"].as_str().unwrap().contains("post into this chat after you approve"));
    scheduled.store(false, Ordering::SeqCst);
    let disabled = ports
        .inspect_other_capabilities(&signal)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "schedules")
        .unwrap()
        .clone();
    assert_eq!(disabled["available"], false);
    assert_ne!(disabled["capabilityFingerprint"], schedules["capabilityFingerprint"]);
    let serialized = serde_json::to_string(&json!({ "providers": providers, "files": files, "shell": shell, "connections": connections, "skills": skills, "other": other })).unwrap();
    for forbidden in ["secret-command", "Private", "https://"] {
        assert!(!serialized.contains(forbidden), "{forbidden}");
    }
}

/// ts: inventory ports use configured chat providers within Bot wire limits
#[test]
fn inventory_ports_use_configured_chat_providers_within_bot_wire_limits() {
    let signed: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let hidden = Arc::new(Mutex::new(Value::Null));
    let model_ids =
        |prefix: &str, count: usize| -> Vec<String> { (0..count).map(|index| format!("{prefix}-{index}")).collect() };
    let mut local_metadata: HashMap<String, Value> = HashMap::new();
    for (model, kind) in [
        ("explicit-embedding", "embedding"),
        ("explicit-reranker", "reranker"),
        ("explicit-image", "image"),
        ("explicit-audio", "audio"),
        ("explicit-video", "video"),
    ] {
        local_metadata
            .insert(model.to_owned(), serde_json::from_value(json!({ "source": "provider", "type": kind })).unwrap());
    }
    let providers = vec![
        provider(json!({
            "id": "not-connected", "kind": "openai", "label": "Not connected",
            "baseUrl": "https://unavailable.invalid/v1", "models": ["hidden"], "needsKey": true, "hasKey": false
        })),
        provider(json!({
            "id": "ambient-only", "kind": "openai", "label": "Ambient only",
            "baseUrl": "https://ambient.invalid/v1", "models": ["ambient-chat"], "needsKey": true, "hasKey": true, "isBuiltin": true
        })),
        provider(json!({
            "id": "local", "kind": "openai", "label": "Local",
            "baseUrl": "http://127.0.0.1:1234/v1",
            "models": [
                "explicit-embedding", "explicit-reranker", "explicit-image", "explicit-audio", "explicit-video",
                "text-embedding-3-small", "bge-m3", "rerank-v3", "chat", "chat"
            ],
            "modelMetadata": local_metadata,
            "needsKey": false, "hasKey": false
        })),
        provider(json!({
            "id": "large-a", "kind": "openai", "label": "Large A", "baseUrl": "https://a.invalid/v1",
            "models": model_ids("a", 300), "needsKey": true, "hasKey": true
        })),
        provider(json!({
            "id": "large-b", "kind": "openai", "label": "Large B", "baseUrl": "https://b.invalid/v1",
            "models": model_ids("b", 300), "needsKey": true, "hasKey": true
        })),
    ];
    let providers_for_list = providers.clone();
    let signed_for_signature = Arc::clone(&signed);
    let mut deps = base_deps();
    deps.list_providers = Some(Arc::new(move || Ok(providers_for_list.clone())));
    deps.provider_credential_signature = Some(Arc::new(move |provider, _| {
        signed_for_signature.lock().unwrap().push(provider.id.clone());
        if provider.id == "ambient-only" { Ok(None) } else { Ok(Some(HASH.to_owned())) }
    }));
    deps.get_settings = Some(Arc::new({
        let hidden = Arc::clone(&hidden);
        move || {
            Ok(AppSettings {
                hidden_models_by_provider: Some(hidden.lock().unwrap().clone()),
                ..AppSettings::default()
            })
        }
    }));
    let ports = create_bot_capability_inventory_ports(deps);
    let signal = BotAbortSignal::new();
    let listed = ports.list_providers(&signal, &[]).unwrap();
    let listed = listed.as_array().unwrap();
    assert_eq!(*signed.lock().unwrap(), vec!["ambient-only", "local", "large-a", "large-b"]);
    assert_eq!(
        listed.iter().map(|p| p["sourceId"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["local", "large-a", "large-b"]
    );
    assert_eq!(listed.iter().map(|p| p["models"].as_array().unwrap().len()).collect::<Vec<_>>(), vec![1, 256, 255]);
    assert_eq!(listed.iter().map(|p| p["models"].as_array().unwrap().len()).sum::<usize>(), 512);
    assert_eq!(listed[0]["models"][0]["sourceId"], "chat");

    signed.lock().unwrap().clear();
    *hidden.lock().unwrap() = json!({ "large-b": ["b-299"] });
    let retained_input = vec![aiden_bots::capability::catalog_main::BotRetainedProvider {
        source_provider_id: "large-b".to_owned(),
        source_model_id: "b-299".to_owned(),
    }];
    let retained = ports.list_providers(&signal, &retained_input).unwrap();
    let retained = retained.as_array().unwrap();
    assert_eq!(*signed.lock().unwrap(), vec!["ambient-only", "local", "large-a", "large-b"]);
    assert_eq!(
        retained.iter().map(|p| p["sourceId"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["large-b", "local", "large-a"]
    );
    assert_eq!(retained[0]["models"][0]["sourceId"], "b-299");
    assert_eq!(retained[0]["models"].as_array().unwrap().len(), 256);
    assert_eq!(retained.iter().map(|p| p["models"].as_array().unwrap().len()).sum::<usize>(), 512);

    let removed_input = vec![aiden_bots::capability::catalog_main::BotRetainedProvider {
        source_provider_id: "large-b".to_owned(),
        source_model_id: "removed-model".to_owned(),
    }];
    let removed = ports.list_providers(&signal, &removed_input).unwrap();
    assert!(
        !removed.as_array().unwrap().iter().any(|p| p["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["sourceId"] == "removed-model"))
    );
    assert_eq!(removed[0]["sourceId"], "local");

    *hidden.lock().unwrap() = json!({ "local": ["chat"] });
    let without_hidden = ports.list_providers(&signal, &[]).unwrap();
    assert!(!without_hidden.as_array().unwrap().iter().any(|p| p["sourceId"] == "local"));
}

/// ts: inventory ports honor aborts
#[test]
fn inventory_ports_honor_aborts() {
    let mut deps = base_deps();
    deps.list_providers = Some(Arc::new(|| Ok(Vec::new())));
    let ports = create_bot_capability_inventory_ports(deps);
    let signal = BotAbortSignal::new();
    signal.abort("stopped");
    let error = ports.list_providers(&signal, &[]).unwrap_err();
    assert!(error.to_string().contains("stopped"), "{error}");
}

/// ts: Bots are never offered agent-backed providers
#[test]
fn bots_are_never_offered_agent_backed_providers() {
    let providers = vec![
        provider(json!({
            "id": "antigravity", "kind": "openai", "label": "Google Antigravity", "baseUrl": "",
            "models": ["gemini-3.8-flash"], "needsKey": true, "hasKey": true, "isBuiltin": true
        })),
        provider(json!({
            "id": "hosted", "kind": "openai", "label": "Hosted", "baseUrl": "https://hosted.invalid/v1",
            "models": ["chat"], "needsKey": true, "hasKey": true
        })),
    ];
    let mut deps = base_deps();
    deps.list_providers = Some(Arc::new(move || Ok(providers.clone())));
    let ports = create_bot_capability_inventory_ports(deps);
    let listed = ports.list_providers(&BotAbortSignal::new(), &[]).unwrap();
    assert_eq!(
        listed.as_array().unwrap().iter().map(|p| p["sourceId"].as_str().unwrap()).collect::<Vec<_>>(),
        vec!["hosted"]
    );
}

/// ts: a server switched off for the model is listed for Bots as unavailable, with no tools
#[test]
fn a_server_switched_off_for_the_model_is_listed_for_bots_as_unavailable_with_no_tools() {
    let mut deps = base_deps();
    deps.list_mcp_servers = Some(Arc::new(|| {
        Ok(vec![server(json!({
            "id": "off", "name": "Off", "transport": "http", "url": "https://mcp.invalid",
            "enabled": true, "exposure": "hidden"
        }))])
    }));
    deps.inspect_mcp_scopes = Some(Arc::new(|_| {
        Ok(vec![SubagentMcpScopeV2 {
            server_id: "off".to_owned(),
            connection_fingerprint: HASH.to_owned(),
            tools: vec![SubagentMcpToolScopeV2::Read { tool_name: "read".to_owned(), schema_hash: HASH.to_owned() }],
        }])
    }));
    deps.computer_use_supported = Some(Arc::new(|| false));
    let ports = create_bot_capability_inventory_ports(deps);
    let connections = ports.inspect_connections(&BotAbortSignal::new()).unwrap();
    let connection = &connections[0];
    assert_eq!(connection["available"], false);
    assert_eq!(connection["tools"].as_array().unwrap().len(), 0);
    assert_eq!(connection["description"], "Turned off for the model in Aiden");
    assert_ne!(connection["connectionFingerprint"], HASH);
}

/// ts: a model's Bot identity survives catalog metadata updates but not an image-capability change
#[test]
fn a_models_bot_identity_survives_catalog_metadata_updates_but_not_an_image_capability_change() {
    let fingerprint_for = |metadata: Value| -> String {
        let provider_config = provider(json!({
            "id": "openai-codex",
            "kind": "openai",
            "label": "ChatGPT / Codex",
            "baseUrl": "https://chatgpt.invalid/backend-api",
            "models": ["gpt-sol"],
            "modelMetadata": { "gpt-sol": metadata },
            "needsKey": true,
            "hasKey": true
        }));
        let mut deps = base_deps();
        deps.list_providers = Some(Arc::new(move || Ok(vec![provider_config.clone()])));
        let ports = create_bot_capability_inventory_ports(deps);
        let listed = ports.list_providers(&BotAbortSignal::new(), &[]).unwrap();
        listed[0]["models"][0]["modelFingerprint"].as_str().unwrap().to_owned()
    };
    let bound = fingerprint_for(json!({
        "source": "provider", "type": "llm", "name": "GPT Sol", "vision": true, "reasoning": true,
        "thinkingLevels": ["low", "medium", "high"], "contextLength": 272_000
    }));
    assert_eq!(
        fingerprint_for(json!({
            "source": "provider", "type": "llm", "name": "GPT Sol (renamed)", "vision": true, "reasoning": true,
            "thinkingLevels": ["low", "medium", "high", "xhigh", "max"], "contextLength": 500_000
        })),
        bound
    );
    assert_ne!(
        fingerprint_for(json!({
            "source": "provider", "type": "llm", "name": "GPT Sol", "vision": false, "reasoning": true,
            "thinkingLevels": ["low", "medium", "high"], "contextLength": 272_000
        })),
        bound
    );
}

/// ts: the Browser capability is available exactly while Browser settings let agents browse
#[test]
fn the_browser_capability_is_available_exactly_while_browser_settings_let_agents_browse() {
    let access = Arc::new(AtomicBool::new(true));
    let mut deps = base_deps();
    deps.browser_agent_access = Some(Arc::new({
        let access = Arc::clone(&access);
        move || Ok(access.load(Ordering::SeqCst))
    }));
    let ports = create_bot_capability_inventory_ports(deps);
    let signal = BotAbortSignal::new();
    let browser_of = || -> Value {
        ports
            .inspect_other_capabilities(&signal)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "browser")
            .unwrap()
            .clone()
    };
    let allowed = browser_of();
    assert_eq!(allowed["available"], true);
    assert!(allowed["description"].as_str().unwrap().contains("its own browser"));
    access.store(false, Ordering::SeqCst);
    let off = browser_of();
    assert_eq!(off["available"], false);
    assert_ne!(off["capabilityFingerprint"], allowed["capabilityFingerprint"]);
}

/// ts: the Bot computer capability is available exactly while Bot computers are set up
#[test]
fn the_bot_computer_capability_is_available_exactly_while_bot_computers_are_set_up() {
    let ready: Arc<Mutex<Result<bool, String>>> = Arc::new(Mutex::new(Ok(false)));
    let mut deps = base_deps();
    deps.bot_computers_ready = Some(Arc::new({
        let ready = Arc::clone(&ready);
        move || match &*ready.lock().unwrap() {
            Ok(value) => Ok(*value),
            Err(message) => Err(aiden_bots::capability::shared::CapabilityError::Message(message.clone())),
        }
    }));
    let ports = create_bot_capability_inventory_ports(deps);
    let signal = BotAbortSignal::new();
    let computer_of = || -> Value {
        ports
            .inspect_other_capabilities(&signal)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "computer")
            .unwrap()
            .clone()
    };
    let before = computer_of();
    assert_eq!(before["available"], false);
    assert_eq!(before["label"], "Bot computer");
    *ready.lock().unwrap() = Ok(true);
    let after = computer_of();
    assert_eq!(after["available"], true);
    assert_ne!(after["capabilityFingerprint"], before["capabilityFingerprint"]);
    *ready.lock().unwrap() = Err("state unreadable".to_owned());
    let unreadable = computer_of();
    assert_eq!(unreadable["available"], false);
}
