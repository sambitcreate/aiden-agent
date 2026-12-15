//! port-of: main/services/bot-tool-authority.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::capability::catalog_core::{
    BotCatalogConnectionResource, BotCatalogMcpToolResource, BotCatalogSkillResource,
};
use aiden_bots::capability::shared::{BotCapabilityOption, bot_capability_facts_fingerprint};
use aiden_bots::managed_workspace::BotManagedWorkspaceIncarnation;
use aiden_bots::mcp_inventory::{
    BotMcpIncarnationRow, BotMcpInventoryDeps, BotMcpRemoteTool, BotMcpScope, BotMcpScopeTool, BotMcpServer,
    resolve_bot_mcp_connection_identities, resolve_bot_mcp_inventory,
};
use aiden_bots::runtime_authority::{
    BotRuntimeChatPolicyStamp, BotRuntimeConnectionAuthority, BotRuntimeEffectiveAuthority, BotRuntimeFileAuthority,
    BotRuntimeFileAuthorityMode, BotRuntimeFileScopeAuthority, BotRuntimeManagedHomeAuthority,
    BotRuntimeMcpToolAuthority, BotRuntimeOtherAuthority, BotRuntimePolicyStamp, BotRuntimeProviderAuthority,
    BotRuntimeShellAuthority, BotRuntimeSkillAuthority,
};
use aiden_bots::skill_inventory::{BotCapabilityResolvedSkill, BotRuntimeResolvedSkill};
use aiden_bots::tool_authority::{
    BotAgentTool, BotFileOperation, BotToolAdmissionPort, BotToolCandidate, BotToolCapability, BotToolFileScope,
    RegisteredSkillRecord, SkillCatalogEntryRecord, SkillRegistrySnapshotRecord, assert_bot_skill_invocation_allowed,
    bot_mcp_live_tool_grant_facts, bot_mcp_live_tool_matches_grant, bot_tool_capability_allowed,
    exact_bot_mcp_tool_names, exact_bot_skill_tool_names, filter_bot_agent_tools, filter_bot_skill_snapshot,
    filter_exact_bot_subagent_mcp_inventory, is_computer_use_capability_tool, protect_admitted_bot_tool,
};
use aiden_mcp::identity::{
    McpAgentTool, McpAgentToolIdentity, McpToolNamingServer, mark_mcp_agent_tool, mcp_agent_tool_names,
};
use aiden_mcp::resources::mcp_resource_tool_name;
use aiden_mcp::server::McpTransport;
use aiden_subagent_tools::mcp::read::{
    FenceFn, SubagentMcpClientPort, SubagentMcpReadError, SubagentMcpReadHost, inspect_subagent_mcp_server,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

fn fp(seed: &str) -> String {
    let ch = seed.chars().next().unwrap_or('0');
    let mut s = seed.to_owned();
    while s.len() < 64 {
        s.push(ch);
    }
    s.truncate(64);
    s
}

fn sha256_str(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn make_tool(name: &str, effect: Arc<dyn Fn(&BotAbortSignal) + Send + Sync>) -> BotAgentTool {
    let n = name.to_owned();
    BotAgentTool {
        name: name.into(),
        label: name.into(),
        description: name.into(),
        execute: Arc::new(move |_id, _params, sig| {
            effect(sig);
            Ok(n.clone())
        }),
    }
}

fn noop_tool(name: &str) -> BotAgentTool {
    make_tool(name, Arc::new(|_| {}))
}

fn documents_scope() -> BotRuntimeFileScopeAuthority {
    BotRuntimeFileScopeAuthority {
        source_id: "documents".into(),
        scope_fingerprint: fp("d"),
        exact_fingerprint: fp("D"),
    }
}

fn full_mac_scope() -> BotRuntimeFileScopeAuthority {
    BotRuntimeFileScopeAuthority {
        source_id: "full-mac".into(),
        scope_fingerprint: fp("f"),
        exact_fingerprint: fp("F"),
    }
}

fn sample_mcp_tool() -> BotRuntimeMcpToolAuthority {
    BotRuntimeMcpToolAuthority {
        tool_id: fp("t"),
        name: "calendar_events".into(),
        input_schema_fingerprint: fp("i"),
        output_schema_fingerprint: fp("o"),
        effect: "mutating".into(),
        effect_fingerprint: fp("e"),
        exact_fingerprint: fp("t"),
    }
}

fn sample_connection() -> BotRuntimeConnectionAuthority {
    BotRuntimeConnectionAuthority {
        source_id: "calendar".into(),
        connection_fingerprint: fp("c"),
        toolset_fingerprint: fp("a"),
        exact_fingerprint: fp("C"),
        tools: vec![sample_mcp_tool()],
    }
}

fn sample_skill() -> BotRuntimeSkillAuthority {
    BotRuntimeSkillAuthority {
        source_id: "skill-research".into(),
        identity_fingerprint: fp("s"),
        content_fingerprint: fp("k"),
        exact_fingerprint: fp("S"),
    }
}

fn sample_web() -> BotRuntimeOtherAuthority {
    BotRuntimeOtherAuthority { kind: "web".into(), capability_fingerprint: fp("w"), exact_fingerprint: fp("W") }
}

fn custom_authority() -> BotRuntimeEffectiveAuthority {
    BotRuntimeEffectiveAuthority {
        audience_id: "local".into(),
        bot_id: "bot".into(),
        chat_id: "chat".into(),
        access_mode: "custom".into(),
        bot_policy: BotRuntimePolicyStamp { revision: "bot-revision".into(), epoch: "bot-epoch".into() },
        chat_policy: BotRuntimeChatPolicyStamp {
            mode: "inherit".into(),
            revision: "chat-revision".into(),
            epoch: "chat-epoch".into(),
        },
        catalog_revision: "catalog-revision".into(),
        provider: BotRuntimeProviderAuthority {
            source_provider_id: "provider".into(),
            source_model_id: "model".into(),
            connection_fingerprint: fp("p"),
            provider_exact_fingerprint: fp("P"),
            model_fingerprint: fp("m"),
            model_exact_fingerprint: fp("M"),
        },
        vision_provider: None,
        files: BotRuntimeFileAuthority {
            mode: BotRuntimeFileAuthorityMode::Scoped,
            bot_home: true,
            full_mac: None,
            approved_locations: vec![documents_scope()],
        },
        shell: BotRuntimeShellAuthority {
            enabled: true,
            shell_fingerprint: Some(fp("x")),
            exact_fingerprint: Some(fp("X")),
        },
        connections: vec![sample_connection()],
        skills: vec![sample_skill()],
        other_capabilities: vec![sample_web()],
        managed_home: BotRuntimeManagedHomeAuthority {
            bot_id: "bot".into(),
            workspace_id: "managed-workspace".into(),
            created_at: 1,
            incarnation: BotManagedWorkspaceIncarnation { device: "1".into(), inode: "2".into() },
        },
        working_directory: "/private/bot-home".into(),
    }
}

fn capability_candidates() -> Vec<BotToolCandidate> {
    let conn = sample_connection();
    let mut new_tool = sample_mcp_tool();
    new_tool.name = "new_tool".into();
    new_tool.tool_id = fp("n");
    new_tool.exact_fingerprint = fp("n");
    let mut changed_skill = sample_skill();
    changed_skill.content_fingerprint = fp("q");

    vec![
        BotToolCandidate {
            tool: noop_tool("read_file"),
            available: true,
            capability: BotToolCapability::File {
                operation: BotFileOperation::Read,
                scope: BotToolFileScope::BotHome { workspace_id: "managed-workspace".into() },
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("write_documents"),
            available: true,
            capability: BotToolCapability::File {
                operation: BotFileOperation::Write,
                scope: BotToolFileScope::ApprovedLocation(documents_scope()),
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("read_downloads"),
            available: true,
            capability: BotToolCapability::File {
                operation: BotFileOperation::Read,
                scope: BotToolFileScope::ApprovedLocation(BotRuntimeFileScopeAuthority {
                    source_id: "downloads".into(),
                    scope_fingerprint: fp("l"),
                    exact_fingerprint: fp("L"),
                }),
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("run_command"),
            available: true,
            capability: BotToolCapability::Shell {
                working_directory: "/private/bot-home".into(),
                shell_fingerprint: fp("x"),
                shell_exact_fingerprint: fp("X"),
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("calendar__events"),
            available: true,
            capability: BotToolCapability::Mcp {
                connection_source_id: conn.source_id.clone(),
                connection_fingerprint: conn.connection_fingerprint.clone(),
                connection_exact_fingerprint: conn.exact_fingerprint.clone(),
                tool: sample_mcp_tool(),
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("calendar__new_tool"),
            available: true,
            capability: BotToolCapability::Mcp {
                connection_source_id: conn.source_id,
                connection_fingerprint: conn.connection_fingerprint,
                connection_exact_fingerprint: conn.exact_fingerprint,
                tool: new_tool,
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("skill_research"),
            available: true,
            capability: BotToolCapability::Skill(sample_skill()),
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("skill_changed"),
            available: true,
            capability: BotToolCapability::Skill(changed_skill),
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("web_search"),
            available: true,
            capability: BotToolCapability::Other {
                ordinary_kind: "web".into(),
                capability_fingerprint: fp("w"),
                exact_fingerprint: fp("W"),
            },
            revalidate_resource: None,
        },
        BotToolCandidate {
            tool: noop_tool("computer_use"),
            available: true,
            capability: BotToolCapability::Other {
                ordinary_kind: "computer_use".into(),
                capability_fingerprint: fp("u"),
                exact_fingerprint: fp("U"),
            },
            revalidate_resource: None,
        },
    ]
}

fn make_admission(
    authority: BotRuntimeEffectiveAuthority,
    revalidate: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
) -> BotToolAdmissionPort {
    BotToolAdmissionPort {
        authority,
        signal: BotAbortSignal::new(),
        revalidate_before_effect: revalidate,
        release: Arc::new(|| {}),
    }
}

fn ok_admission(authority: BotRuntimeEffectiveAuthority) -> BotToolAdmissionPort {
    make_admission(authority, Arc::new(|| Ok(())))
}

fn registered_skill(invocation_id: &str, tool_key: &str) -> RegisteredSkillRecord {
    RegisteredSkillRecord {
        stable_id: invocation_id.into(),
        invocation_id: invocation_id.into(),
        tool_key: tool_key.into(),
        name: invocation_id.into(),
        description: String::new(),
        instructions: format!("{invocation_id} instructions"),
        source: "configured".into(),
        enabled: true,
        available: true,
    }
}

fn skill_snapshot() -> SkillRegistrySnapshotRecord {
    let allowed = registered_skill("allowed", "skill_allowed");
    let denied = registered_skill("denied", "skill_denied");
    SkillRegistrySnapshotRecord {
        workspace_id: "workspace".into(),
        workspace_permission: "full".into(),
        revision: "revision".into(),
        fingerprint: "fingerprint".into(),
        catalog: vec![
            SkillCatalogEntryRecord {
                invocation_id: "allowed".into(),
                name: "allowed".into(),
                description: String::new(),
                source: "configured".into(),
                available: true,
            },
            SkillCatalogEntryRecord {
                invocation_id: "denied".into(),
                name: "denied".into(),
                description: String::new(),
                source: "configured".into(),
                available: true,
            },
        ],
        skills: vec![allowed.clone(), denied.clone()],
        available: vec![allowed, denied],
    }
}

/// ts: ordinary chats retain their existing assembled tool set
#[test]
fn ordinary_chats_retain_their_existing_assembled_tool_set() {
    let mut candidates = capability_candidates();
    candidates[0].available = false;
    let filtered = filter_bot_agent_tools(&candidates, None);
    let names: Vec<&str> = filtered.iter().map(|t| t.name.as_str()).collect();
    let expected: Vec<&str> = candidates.iter().map(|c| c.tool.name.as_str()).collect();
    assert_eq!(names, expected);
}

/// ts: Full Access mirrors only currently available ordinary inventory
#[test]
fn full_access_mirrors_only_currently_available_ordinary_inventory() {
    let mut candidates = capability_candidates();
    candidates[2].available = false;
    let mut full = custom_authority();
    full.access_mode = "full".into();
    let filtered = filter_bot_agent_tools(&candidates, Some(&ok_admission(full)));
    let names: Vec<&str> = filtered.iter().map(|t| t.name.as_str()).collect();
    let expected: Vec<&str> = candidates.iter().filter(|c| c.available).map(|c| c.tool.name.as_str()).collect();
    assert_eq!(names, expected);
}

/// ts: Full Access does not infer Web Search from general availability
#[test]
fn full_access_does_not_infer_web_search_from_general_availability() {
    let candidates = capability_candidates();
    let web_cand = candidates.iter().find(|c| c.tool.name == "web_search").unwrap();
    let mut full = custom_authority();
    full.access_mode = "full".into();
    full.other_capabilities.clear();
    assert!(!bot_tool_capability_allowed(&full, &web_cand.capability));
}

/// ts: Custom publishes only exact Files, shell, MCP tools, skills, and other abilities
#[test]
fn custom_publishes_only_exact_files_shell_mcp_tools_skills_and_other_abilities() {
    let filtered = filter_bot_agent_tools(&capability_candidates(), Some(&ok_admission(custom_authority())));
    let names: Vec<&str> = filtered.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["read_file", "write_documents", "run_command", "calendar__events", "skill_research", "web_search"]
    );
}

/// ts: new or changed resources never widen Custom authority
#[test]
fn new_or_changed_resources_never_widen_custom_authority() {
    let auth = custom_authority();
    let conn = sample_connection();
    let mut changed_tool = sample_mcp_tool();
    changed_tool.input_schema_fingerprint = fp("z");
    let changed_schema = BotToolCapability::Mcp {
        connection_source_id: conn.source_id,
        connection_fingerprint: conn.connection_fingerprint,
        connection_exact_fingerprint: conn.exact_fingerprint,
        tool: changed_tool,
    };
    let mut changed_doc = documents_scope();
    changed_doc.exact_fingerprint = fp("r");
    let changed_home = BotToolCapability::File {
        operation: BotFileOperation::Read,
        scope: BotToolFileScope::ApprovedLocation(changed_doc),
    };
    assert!(!bot_tool_capability_allowed(&auth, &changed_schema));
    assert!(!bot_tool_capability_allowed(&auth, &changed_home));
}

/// ts: web, browser, Computer Use, schedules, and subagents require exact selected grants
#[test]
fn web_browser_computer_use_schedules_and_subagents_require_exact_selected_grants() {
    for (idx, kind) in ["web", "browser", "computer_use", "schedules", "subagents"].iter().enumerate() {
        let grant = BotRuntimeOtherAuthority {
            kind: (*kind).into(),
            capability_fingerprint: fp(&(idx + 1).to_string()),
            exact_fingerprint: fp(&(idx + 6).to_string()),
        };
        let mut auth = custom_authority();
        auth.other_capabilities = vec![grant.clone()];
        let cap = BotToolCapability::Other {
            ordinary_kind: (*kind).into(),
            capability_fingerprint: grant.capability_fingerprint.clone(),
            exact_fingerprint: grant.exact_fingerprint.clone(),
        };
        assert!(bot_tool_capability_allowed(&auth, &cap), "{kind}");
        let mut mutated = cap;
        if let BotToolCapability::Other { ref mut exact_fingerprint, .. } = mutated {
            *exact_fingerprint = fp("z");
        }
        assert!(!bot_tool_capability_allowed(&auth, &mutated), "{kind} changed");
    }
}

/// ts: Custom shell follows its exact independent grant
#[test]
fn custom_shell_follows_its_exact_independent_grant() {
    let only_shell: Vec<BotToolCandidate> =
        capability_candidates().into_iter().filter(|c| c.tool.name == "run_command").collect();

    let mut no_shell = custom_authority();
    no_shell.shell = BotRuntimeShellAuthority { enabled: false, shell_fingerprint: None, exact_fingerprint: None };
    assert!(filter_bot_agent_tools(&only_shell, Some(&ok_admission(no_shell))).is_empty());

    let mut files_off = custom_authority();
    files_off.files = BotRuntimeFileAuthority {
        mode: BotRuntimeFileAuthorityMode::Off,
        bot_home: false,
        full_mac: None,
        approved_locations: vec![],
    };
    let names: Vec<String> =
        filter_bot_agent_tools(&only_shell, Some(&ok_admission(files_off))).into_iter().map(|t| t.name).collect();
    assert_eq!(names, vec!["run_command"]);

    let mut full_mac = custom_authority();
    full_mac.files = BotRuntimeFileAuthority {
        mode: BotRuntimeFileAuthorityMode::FullMac,
        bot_home: false,
        full_mac: Some(full_mac_scope()),
        approved_locations: vec![],
    };
    let names: Vec<String> =
        filter_bot_agent_tools(&only_shell, Some(&ok_admission(full_mac))).into_iter().map(|t| t.name).collect();
    assert_eq!(names, vec!["run_command"]);
}

/// ts: execution awaits the resource check and fresh admission check immediately before effect
#[test]
fn execution_awaits_the_resource_check_and_fresh_admission_check_immediately_before_effect() {
    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let ev1 = events.clone();
    let ev2 = events.clone();
    let ev3 = events.clone();
    let cand = BotToolCandidate {
        tool: make_tool(
            "read_file",
            Arc::new(move |sig| {
                ev1.lock().unwrap().push("effect");
                assert!(!sig.aborted());
            }),
        ),
        available: true,
        capability: BotToolCapability::File {
            operation: BotFileOperation::Read,
            scope: BotToolFileScope::BotHome { workspace_id: "managed-workspace".into() },
        },
        revalidate_resource: Some(Arc::new(move || {
            ev2.lock().unwrap().push("resource");
            Ok(())
        })),
    };
    let adm = make_admission(
        custom_authority(),
        Arc::new(move || {
            ev3.lock().unwrap().push("admission");
            Ok(())
        }),
    );
    let filtered = filter_bot_agent_tools(&[cand], Some(&adm));
    filtered[0].execute("call", json!({}), &BotAbortSignal::new()).unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["resource", "admission", "effect"]);
}

/// ts: failed fresh admission prevents the effect
#[test]
fn failed_fresh_admission_prevents_the_effect() {
    let effects = Arc::new(AtomicUsize::new(0));
    let ef = effects.clone();
    let cand = BotToolCandidate {
        tool: make_tool(
            "read_file",
            Arc::new(move |_| {
                ef.fetch_add(1, Ordering::SeqCst);
            }),
        ),
        available: true,
        capability: BotToolCapability::File {
            operation: BotFileOperation::Read,
            scope: BotToolFileScope::BotHome { workspace_id: "managed-workspace".into() },
        },
        revalidate_resource: None,
    };
    let adm = make_admission(custom_authority(), Arc::new(|| Err("authority changed".into())));
    let filtered = filter_bot_agent_tools(&[cand], Some(&adm));
    let err = filtered[0].execute("call", json!({}), &BotAbortSignal::new()).unwrap_err();
    assert!(err.contains("authority changed"), "{err}");
    assert_eq!(effects.load(Ordering::SeqCst), 0);
}

/// ts: skill prompt/resources and explicit invocation share the filtered schema set
#[test]
fn skill_prompt_resources_and_explicit_invocation_share_the_filtered_schema_set() {
    let allowed = HashSet::from(["skill_allowed".to_owned()]);
    let adm = ok_admission(custom_authority());
    let filtered = filter_bot_skill_snapshot(&skill_snapshot(), &allowed, Some(&adm));
    assert_eq!(filtered.skills.iter().map(|s| s.tool_key.as_str()).collect::<Vec<_>>(), vec!["skill_allowed"]);
    assert_eq!(filtered.available.iter().map(|s| s.tool_key.as_str()).collect::<Vec<_>>(), vec!["skill_allowed"]);
    assert_eq!(filtered.catalog.iter().map(|c| c.invocation_id.as_str()).collect::<Vec<_>>(), vec!["allowed"]);
    assert_bot_skill_invocation_allowed("skill_allowed", &allowed, Some(&adm)).unwrap();
    let err = assert_bot_skill_invocation_allowed("skill_denied", &allowed, Some(&adm)).unwrap_err();
    assert!(err.contains("not enabled"), "{err}");
}

/// ts: ordinary skill snapshots and invocations are unchanged
#[test]
fn ordinary_skill_snapshots_and_invocations_are_unchanged() {
    let snap = skill_snapshot();
    assert_eq!(filter_bot_skill_snapshot(&snap, &HashSet::new(), None), snap);
    assert_bot_skill_invocation_allowed("skill_denied", &HashSet::new(), None).unwrap();
}

fn catalog_mcp_tool(t: &BotRuntimeMcpToolAuthority) -> BotCatalogMcpToolResource {
    BotCatalogMcpToolResource {
        name: t.name.clone(),
        input_schema_fingerprint: t.input_schema_fingerprint.clone(),
        output_schema_fingerprint: t.output_schema_fingerprint.clone(),
        effect: t.effect.clone(),
        effect_fingerprint: t.effect_fingerprint.clone(),
        exact_fingerprint: t.exact_fingerprint.clone(),
    }
}

fn catalog_connection(c: &BotRuntimeConnectionAuthority) -> BotCatalogConnectionResource {
    BotCatalogConnectionResource {
        option: BotCapabilityOption {
            id: "opaque".into(),
            label: "Calendar".into(),
            description: None,
            available: true,
        },
        source_id: c.source_id.clone(),
        access_identity: None,
        connection_fingerprint: c.connection_fingerprint.clone(),
        toolset_fingerprint: c.toolset_fingerprint.clone(),
        exact_fingerprint: c.exact_fingerprint.clone(),
        tools: c.tools.iter().map(catalog_mcp_tool).collect(),
    }
}

fn built_mcp_tool(name: &str, server_id: &str, tool_name: &str) -> McpAgentTool {
    mark_mcp_agent_tool(
        McpAgentTool::host(name),
        McpAgentToolIdentity { server_id: server_id.into(), tool_name: tool_name.into() },
    )
}

/// One `tools/list` entry.
fn live_tool(name: &str, input_schema: serde_json::Value, annotations: Option<serde_json::Value>) -> BotMcpRemoteTool {
    BotMcpRemoteTool {
        name: name.into(),
        description: None,
        input_schema: Some(aiden_json::Value::from(input_schema)),
        output_schema: None,
        annotations: annotations.map(aiden_json::Value::from),
        execution: None,
    }
}

/// The child's process-owned MCP client.
struct ChildClient {
    revision: String,
    tools: Vec<BotMcpRemoteTool>,
}

#[async_trait::async_trait]
impl SubagentMcpClientPort for ChildClient {
    fn credential_revision(&self) -> &str {
        &self.revision
    }
    async fn credential_revision_is_current(&self, _signal: &CancellationToken) -> Result<bool, String> {
        Ok(true)
    }
    fn redact_credential_text(&self, text: &str) -> String {
        text.to_owned()
    }
    async fn list_tools(&self, _signal: &CancellationToken) -> Result<Vec<BotMcpRemoteTool>, String> {
        Ok(self.tools.clone())
    }
    async fn call_tool(
        &self,
        _tool_name: &str,
        _args: aiden_json::Object,
        _signal: &CancellationToken,
        _before_effect: Option<FenceFn>,
        _before_retry: Option<FenceFn>,
    ) -> Result<aiden_json::Value, String> {
        Ok(aiden_json::json!({ "content": [] }))
    }
}

struct ChildHost(Arc<ChildClient>);

type ChildAnswer = Result<Box<dyn std::any::Any + Send>, SubagentMcpReadError>;

#[async_trait::async_trait]
impl SubagentMcpReadHost for ChildHost {
    async fn resolve_server(
        &self,
        _server_id: &str,
        _signal: &CancellationToken,
    ) -> Result<Option<BotMcpServer>, String> {
        Ok(None)
    }
    async fn with_client_boxed(
        &self,
        _server: &BotMcpServer,
        _signal: &CancellationToken,
        operation: Box<
            dyn FnOnce(
                    Arc<dyn SubagentMcpClientPort>,
                ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ChildAnswer> + Send>>
                + Send,
        >,
    ) -> ChildAnswer {
        operation(self.0.clone()).await
    }
}

/// ts: main MCP publication requires an exact fresh connection and tool join
#[test]
fn main_mcp_publication_requires_an_exact_fresh_connection_and_tool_join() {
    let auth = custom_authority();
    let current = catalog_connection(&sample_connection());
    let built = vec![built_mcp_tool("calendar__calendar_events", "calendar", "calendar_events")];
    let exact = exact_bot_mcp_tool_names(&auth, std::slice::from_ref(&current), &built).unwrap();
    assert_eq!(exact.get("calendar__calendar_events").unwrap().exact_fingerprint, sample_mcp_tool().exact_fingerprint);

    let mut mutated = current.clone();
    mutated.tools[0].output_schema_fingerprint = fp("changed");
    let err = exact_bot_mcp_tool_names(&auth, &[mutated], &built).unwrap_err();
    assert!(err.contains("connection tool changed"), "{err}");

    assert!(exact_bot_mcp_tool_names(&auth, std::slice::from_ref(&current), &[]).unwrap().is_empty());
    assert!(
        exact_bot_mcp_tool_names(&auth, &[current], &[McpAgentTool::host("calendar__calendar_events")])
            .unwrap()
            .is_empty()
    );
}

/// ts: Bot MCP grants follow the built tool's name when it collides outside the catalog's first 32 tools
#[test]
fn bot_mcp_grants_follow_the_built_tools_name_when_it_collides_outside_the_catalogs_first_32_tools() {
    let mut inventory_owned: Vec<String> = vec!["events_list".into()];
    for i in 0..35 {
        inventory_owned.push(format!("events_m{i:02}"));
    }
    inventory_owned.push("events~list".into());
    let inv_refs: Vec<&str> = inventory_owned.iter().map(String::as_str).collect();
    let mut sorted = inv_refs.clone();
    sorted.sort();
    let catalog_subset = &sorted[..32];
    assert!(catalog_subset.contains(&"events_list") && !catalog_subset.contains(&"events~list"));

    let naming = McpToolNamingServer::new("calendar", "Calendar");
    let built_names = mcp_agent_tool_names(&naming, std::slice::from_ref(&naming), &inventory_owned);
    let subset: Vec<String> = catalog_subset.iter().map(|name| (*name).to_owned()).collect();
    let subset_names = mcp_agent_tool_names(&naming, std::slice::from_ref(&naming), &subset);
    let built_name = built_names.get("events_list").unwrap().clone();
    assert_ne!(built_name, *subset_names.get("events_list").unwrap());

    let mut grant = sample_mcp_tool();
    grant.name = "events_list".into();
    let mut conn = sample_connection();
    conn.tools = vec![grant.clone()];
    let mut auth = custom_authority();
    auth.connections = vec![conn.clone()];
    let current = catalog_connection(&conn);
    let built: Vec<McpAgentTool> =
        inv_refs.iter().map(|raw| built_mcp_tool(built_names.get(*raw).unwrap(), "calendar", raw)).collect();
    let admitted = exact_bot_mcp_tool_names(&auth, &[current], &built).unwrap();
    assert_eq!(admitted.keys().cloned().collect::<Vec<_>>(), vec![built_name.clone()]);
    assert_eq!(admitted.get(&built_name).unwrap().effect, "mutating");
}

/// ts: subagent MCP projection joins connection, combined schema, output, effect, and exact facts
#[test]
fn subagent_mcp_projection_joins_connection_combined_schema_output_effect_and_exact_facts() {
    let schema_hash = fp("h");
    let output_fp = sha256_str(&json!({ "outputSchema": "not_declared" }).to_string());
    let effect_fp = sha256_str(&json!({ "effect": "read" }).to_string());
    let exact_fp = bot_capability_facts_fingerprint(&json!({
        "name": "lookup",
        "inputSchemaFingerprint": schema_hash,
        "outputSchemaFingerprint": output_fp,
        "effect": "read",
        "effectFingerprint": effect_fp,
    }));
    let mut auth = custom_authority();
    let mut conn = sample_connection();
    conn.tools = vec![BotRuntimeMcpToolAuthority {
        tool_id: exact_fp.clone(),
        name: "lookup".into(),
        input_schema_fingerprint: schema_hash.clone(),
        output_schema_fingerprint: output_fp,
        effect: "read".into(),
        effect_fingerprint: effect_fp,
        exact_fingerprint: exact_fp,
    }];
    auth.connections = vec![conn.clone()];

    let inventory = vec![BotMcpScope {
        server_id: conn.source_id.clone(),
        connection_fingerprint: fp("child-process"),
        tools: vec![BotMcpScopeTool::Read { tool_name: "lookup".into(), schema_hash }],
    }];
    let identities = vec![aiden_bots::mcp_inventory::BotMcpConnectionIdentity {
        server_id: conn.source_id.clone(),
        connection_fingerprint: conn.connection_fingerprint.clone(),
    }];
    assert_eq!(filter_exact_bot_subagent_mcp_inventory(&auth, &inventory, &identities)[0].tools.len(), 1);
    assert!(
        filter_exact_bot_subagent_mcp_inventory(
            &auth,
            &inventory,
            &[aiden_bots::mcp_inventory::BotMcpConnectionIdentity {
                server_id: conn.source_id,
                connection_fingerprint: fp("wrong"),
            }]
        )
        .is_empty()
    );
    let mut wrong_out = auth;
    wrong_out.connections[0].tools[0].output_schema_fingerprint = fp("wrong");
    assert!(filter_exact_bot_subagent_mcp_inventory(&wrong_out, &inventory, &identities).is_empty());
}

/// ts: subagent MCP projection joins real durable Bot and process-owned child identities
#[test]
fn subagent_mcp_projection_joins_real_durable_bot_and_process_owned_child_identities() {
    let server = BotMcpServer {
        id: "research".into(),
        name: "Research".into(),
        transport: McpTransport::Http,
        url: Some("https://mcp.example.invalid".into()),
        enabled: true,
        ..BotMcpServer::default()
    };
    let remote = vec![live_tool(
        "lookup",
        json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        Some(json!({ "readOnlyHint": true })),
    )];
    let cred_sig = sha256_str("durable-credential");
    let cred_inc = Arc::new(Mutex::new("credential-incarnation".to_owned() + &"c".repeat(21)));
    let ci = cred_inc.clone();
    let reconcile = Arc::new(move |rows: &[(String, String)]| {
        let inc = ci.lock().unwrap().clone();
        Ok(rows
            .iter()
            .map(|(id, _)| BotMcpIncarnationRow {
                source_id: id.clone(),
                resource_incarnation: "resource-incarnation".to_owned() + &"r".repeat(23),
                credential_incarnation: inc.clone(),
            })
            .collect())
    });
    let srv_c = server.clone();
    let rem_c = remote.clone();
    let cs_c = cred_sig.clone();
    let deps = BotMcpInventoryDeps {
        list_servers: Arc::new(move || Ok(vec![srv_c.clone()])),
        credential_signature: Arc::new(move |_, _| Ok(cs_c.clone())),
        inspect_tools: Arc::new(move |_, _| Ok(rem_c.clone())),
        reconcile_incarnations: reconcile.clone(),
        deadline_ms: None,
        scope_cache: None,
        report_failure: None,
    };

    let bot_inv = resolve_bot_mcp_inventory(&BotAbortSignal::new(), &deps).unwrap();
    let identities = resolve_bot_mcp_connection_identities(
        &BotAbortSignal::new(),
        deps.list_servers.as_ref(),
        deps.credential_signature.as_ref(),
        deps.reconcile_incarnations.as_ref(),
    )
    .unwrap();
    let bot_scope = &bot_inv[0];
    let bot_tool = &bot_scope.tools[0];
    assert!(bot_tool.is_read());
    let child = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(inspect_subagent_mcp_server(
            &server,
            &ChildHost(Arc::new(ChildClient { revision: sha256_str("process-credential"), tools: remote.clone() })),
            &CancellationToken::new(),
            None,
        ))
        .unwrap();
    let child_scope = BotMcpScope {
        server_id: child.server_id,
        connection_fingerprint: child.connection_fingerprint,
        tools: child.tools,
    };
    assert_ne!(bot_scope.connection_fingerprint, child_scope.connection_fingerprint);
    assert_eq!(identities[0].connection_fingerprint, bot_scope.connection_fingerprint);

    let output_fp = sha256_str(&json!({ "outputSchema": "not_declared" }).to_string());
    let effect_fp = sha256_str(&json!({ "effect": "read" }).to_string());
    let exact_fp = bot_capability_facts_fingerprint(&json!({
        "name": bot_tool.tool_name(),
        "inputSchemaFingerprint": bot_tool.schema_hash(),
        "outputSchemaFingerprint": output_fp,
        "effect": "read",
        "effectFingerprint": effect_fp,
    }));
    let toolset_fp =
        bot_capability_facts_fingerprint(&json!([{ "name": bot_tool.tool_name(), "exactFingerprint": exact_fp }]));
    let conn_exact_fp = bot_capability_facts_fingerprint(&json!({
        "connectionFingerprint": bot_scope.connection_fingerprint,
        "toolsetFingerprint": toolset_fp,
    }));
    let mut auth = custom_authority();
    auth.connections = vec![BotRuntimeConnectionAuthority {
        source_id: bot_scope.server_id.clone(),
        connection_fingerprint: bot_scope.connection_fingerprint.clone(),
        toolset_fingerprint: toolset_fp,
        exact_fingerprint: conn_exact_fp,
        tools: vec![BotRuntimeMcpToolAuthority {
            tool_id: exact_fp.clone(),
            name: bot_tool.tool_name().to_owned(),
            input_schema_fingerprint: bot_tool.schema_hash().to_owned(),
            output_schema_fingerprint: output_fp,
            effect: "read".into(),
            effect_fingerprint: effect_fp,
            exact_fingerprint: exact_fp,
        }],
    }];

    assert_eq!(
        filter_exact_bot_subagent_mcp_inventory(&auth, std::slice::from_ref(&child_scope), &identities)[0].tools[0]
            .tool_name(),
        "lookup"
    );
    *cred_inc.lock().unwrap() = "rotated-credential-incarnation".to_owned() + &"x".repeat(13);
    let rotated = resolve_bot_mcp_connection_identities(
        &BotAbortSignal::new(),
        deps.list_servers.as_ref(),
        deps.credential_signature.as_ref(),
        deps.reconcile_incarnations.as_ref(),
    )
    .unwrap();
    assert_ne!(rotated[0].connection_fingerprint, identities[0].connection_fingerprint);
    assert!(filter_exact_bot_subagent_mcp_inventory(&auth, &[child_scope], &rotated).is_empty());
}

/// ts: skill publication joins the exact fresh catalog resource and runtime content
#[test]
fn skill_publication_joins_the_exact_fresh_catalog_resource_and_runtime_content() {
    let snap = skill_snapshot();
    let selected = &snap.available[0];
    let sk = sample_skill();
    let mut auth = custom_authority();
    auth.skills = vec![sk.clone()];
    let current = vec![BotCatalogSkillResource {
        option: BotCapabilityOption {
            id: "opaque".into(),
            label: selected.name.clone(),
            description: None,
            available: true,
        },
        source_id: sk.source_id.clone(),
        identity_fingerprint: sk.identity_fingerprint.clone(),
        content_fingerprint: sk.content_fingerprint.clone(),
        exact_fingerprint: sk.exact_fingerprint.clone(),
    }];
    let runtime = vec![BotRuntimeResolvedSkill {
        skill: BotCapabilityResolvedSkill {
            source_id: sk.source_id,
            label: selected.name.clone(),
            description: selected.description.clone(),
            instructions: selected.instructions.clone(),
            available: true,
            incarnation_partition: "global".into(),
        },
        runtime_stable_id: selected.stable_id.clone(),
        runtime_path: None,
    }];
    let names = exact_bot_skill_tool_names(&auth, &current, &runtime, &snap).unwrap();
    assert_eq!(names, HashSet::from([selected.tool_key.clone()]));

    let mut bad_cur = current.clone();
    bad_cur[0].content_fingerprint = fp("wrong");
    let err = exact_bot_skill_tool_names(&auth, &bad_cur, &runtime, &snap).unwrap_err();
    assert!(err.contains("skill changed or is unavailable"), "{err}");

    let mut bad_rt = runtime;
    bad_rt[0].skill.instructions = "changed".into();
    let err = exact_bot_skill_tool_names(&auth, &current, &bad_rt, &snap).unwrap_err();
    assert!(err.contains("skill changed while this response was starting"), "{err}");
}

/// ts: existing Full and Custom Bot MCP grants never admit the separate resource operation
#[test]
fn existing_full_and_custom_bot_mcp_grants_never_admit_the_separate_resource_operation() {
    let current = catalog_connection(&sample_connection());
    let server = BotMcpServer { id: "calendar".into(), name: "Calendar".into(), ..BotMcpServer::default() };
    let resource_name = mcp_resource_tool_name(&server);
    for mode in ["full", "custom"] {
        let mut auth = custom_authority();
        auth.access_mode = mode.into();
        let built = vec![
            built_mcp_tool("calendar__calendar_events", "calendar", "calendar_events"),
            McpAgentTool::host(resource_name.clone()),
        ];
        let admitted = exact_bot_mcp_tool_names(&auth, std::slice::from_ref(&current), &built).unwrap();
        assert!(admitted.contains_key("calendar__calendar_events"));
        assert!(!admitted.contains_key(&resource_name));
    }
}

/// ts: form specialist uses only the Computer Use grant and remains revocable
#[test]
fn form_specialist_uses_only_the_computer_use_grant_and_remains_revocable() {
    let names = ["computer_use", "form_fill", "form_fill_submit", "run_command"];
    let grant = BotRuntimeOtherAuthority {
        kind: "computer_use".into(),
        capability_fingerprint: fp("u"),
        exact_fingerprint: fp("U"),
    };
    let mut auth = custom_authority();
    auth.other_capabilities = vec![grant.clone()];
    let cap = BotToolCapability::Other {
        ordinary_kind: grant.kind,
        capability_fingerprint: grant.capability_fingerprint,
        exact_fingerprint: grant.exact_fingerprint,
    };
    for allowed in [false, true] {
        let mut a = auth.clone();
        if !allowed {
            a.other_capabilities.clear();
        }
        let admitted: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| is_computer_use_capability_tool(n) && bot_tool_capability_allowed(&a, &cap))
            .collect();
        assert_eq!(admitted, if allowed { vec!["computer_use", "form_fill"] } else { vec![] });
    }

    let effects = Arc::new(AtomicUsize::new(0));
    let ef = effects.clone();
    let adm = ok_admission(auth);
    let sig = adm.signal.clone();
    let protected = protect_admitted_bot_tool(
        make_tool(
            "form_fill",
            Arc::new(move |_| {
                ef.fetch_add(1, Ordering::SeqCst);
            }),
        ),
        &adm,
        None,
    );
    protected.execute("first", Value::Null, &BotAbortSignal::new()).unwrap();
    sig.abort("Computer Use revoked");
    let err = protected.execute("second", Value::Null, &BotAbortSignal::new()).unwrap_err();
    assert!(err.contains("revoked"), "{err}");
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

/// Rust-only: live grant facts equal Electron's persisted grants and refuse unusable descriptors
#[test]
fn live_grant_facts_equal_electrons_and_refuse_unusable_descriptors() {
    let object = || json!({ "type": "object" });
    let lookup = live_tool(
        "lookup",
        json!({ "type": "object", "title": "ignored", "properties": { "q": { "type": "string", "description": "x" } } }),
        Some(json!({ "readOnlyHint": true })),
    );
    let remove = live_tool("remove", object(), Some(json!({ "readOnlyHint": false, "destructiveHint": true })));
    let bare = live_tool("bare", object(), None);
    for (live, effect, exact) in [
        (&lookup, "read", "2ee9acc61eb822cc49bd4477b44aea04d08eba1377eb58911ea6b3be3f9d17a8"),
        (&remove, "mutating", "3235975ffa5534c3598f20a552c63ab53b3571dd616d0f6d4153f14eaed83b07"),
        (&bare, "mutating", "6b394401b7e16f815518a61cad42db6b9653823f486195bc9bf8c4c241ece998"),
    ] {
        let facts = bot_mcp_live_tool_grant_facts(live).unwrap();
        assert_eq!((facts.effect.as_str(), facts.exact_fingerprint.as_str()), (effect, exact), "{}", live.name);
        assert!(bot_mcp_live_tool_matches_grant(&facts, Some(live)));
        let mut changed = live.clone();
        changed.input_schema = Some(aiden_json::json!({ "type": "object", "properties": { "extra": {} } }));
        assert!(!bot_mcp_live_tool_matches_grant(&facts, Some(&changed)));
    }
    let mut tasky = live_tool("tasky", object(), Some(json!({})));
    tasky.execution = Some(aiden_json::json!({ "taskSupport": "required" }));
    assert!(bot_mcp_live_tool_grant_facts(&tasky).is_none());
    assert!(bot_mcp_live_tool_grant_facts(&live_tool("bad name!", object(), None)).is_none());
}
