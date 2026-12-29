//! What this computer can offer a Bot on `aiden serve`, and the catalog the person chooses from
//! (the inventory of `createCliBots` in `packages/cli/src/bots.ts:233-393`).

use aiden_bots::capability::bindings::BoundBotCustomSelection;
use aiden_bots::capability::catalog_core::BotCapabilityCatalogSnapshot;
use aiden_bots::capability::catalog_main::{BotRuntimeSnapshotReuse, RuntimeSnapshotInput};
use aiden_bots::capability::credential_signatures_core::pi_credential_grant_identity;
use aiden_bots::capability::inventory_support::{BotResolvedSkill, ModelMetadata, ModelOverrides};
use aiden_bots::capability::shared::{hex_encode, hmac_sha256};
use aiden_bots::managed_workspace::BotManagedWorkspaceCore;
use aiden_bots::mcp_inventory::{
    BOT_MCP_DISCOVERY_DEADLINE_MS, BotMcpScopeCache, BotMcpServer, project_bot_composio_inventory,
};

use aiden_remote_host::handles::ApprovedRootView;
use aiden_remote_host::state::ApprovedRoot;
use aiden_subagents::authority_v2::SubagentMcpScopeV2;
use aiden_subagents::feature_flag::subagents_enabled;

use super::super::*;
use super::authority::InventoryFiles;
use super::connections::{AwayConnections, listed_in_time};
use crate::serve_parity::mcp_and_oauth::{mcp_credential_signature, report_mcp_unavailable};

/// How long one reading of the inventory serves a turn's checks (`runtimeReuse`, `bots.ts:392`).
const SNAPSHOT_REUSE_MS: i64 = 3_000;

/// Runs blocking `work` from async code without holding up the other tasks of this thread.
pub(in crate::serve_startup) fn blocking_here<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|handle| handle.runtime_flavor()) {
        Err(_) => work(),
        Ok(RuntimeFlavor::CurrentThread) => std::thread::scope(|scope| match scope.spawn(work).join() {
            Ok(done) => done,
            Err(panic) => std::panic::resume_unwind(panic),
        }),
        Ok(_) => tokio::task::block_in_place(work),
    }
}

fn unavailable(error: impl ToString) -> CapabilityError {
    CapabilityError::Message(error.to_string())
}

#[derive(Clone)]
pub(in crate::serve_startup) struct CliBotCatalog {
    service: Arc<BotCapabilityCatalogMainService>,
    /// What is known of each connection's tools.
    mcp_scopes: BotMcpScopeCache,
    away: AwayConnections,
}

fn bound(bindings: &[AppBotBinding]) -> Result<Vec<BoundBotCustomSelection>, BotApplicationError> {
    Ok(bindings.iter().map(AppBotBinding::to_bound).collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
}

fn retained(providers: &[AppRetainedProvider]) -> Vec<BotRetainedProvider> {
    let each = providers.iter().map(|provider| BotRetainedProvider {
        source_provider_id: provider.source_provider_id.clone(),
        source_model_id: provider.source_model_id.clone(),
    });
    each.collect()
}

impl CliBotCatalog {
    pub(super) fn mcp_scopes(&self) -> &BotMcpScopeCache {
        &self.mcp_scopes
    }

    pub(super) fn away(&self) -> &AwayConnections {
        &self.away
    }

    /// The capabilities `audience_id` may choose from for a Bot, keeping what the Bot holds already.
    pub(in crate::serve_startup) fn snapshot_for(
        &self,
        audience_id: &str,
        bot_id: &str,
        held: Option<BoundBotCustomSelection>,
    ) -> Result<BotCapabilityCatalogSnapshot, CapabilityError> {
        let held: Vec<BoundBotCustomSelection> = held.into_iter().collect();
        let input = CatalogSnapshotInput {
            audience_id,
            retained_bindings: Some(&held),
            retained_providers: None,
            signal: None,
            bot_id: Some(bot_id),
        };
        blocking_here(|| self.service.snapshot(&input))
    }

    /// The capabilities a Bot's work is checked against.
    pub(in crate::serve_startup) fn runtime_snapshot(
        &self,
        bot_id: Option<&str>,
        bindings: &[BoundBotCustomSelection],
        providers: &[BotRetainedProvider],
    ) -> Result<BotCapabilityCatalogSnapshot, CapabilityError> {
        self.service.snapshot_for_runtime(&RuntimeSnapshotInput {
            retained_bindings: Some(bindings),
            retained_providers: Some(providers),
            signal: None,
            bot_id,
        })
    }
}

impl AppCatalogPort for CliBotCatalog {
    fn snapshot(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let snapshot = self.service.snapshot(&CatalogSnapshotInput {
            audience_id,
            retained_bindings: Some(&bound(retained_bindings)?),
            retained_providers: Some(&retained(retained_providers)),
            signal: None,
            bot_id,
        });
        let snapshot = snapshot.map_err(|e| BotApplicationError::Other(e.to_string()))?;
        Ok(AppCatalogSnapshot::from_capability_snapshot(snapshot))
    }

    fn snapshot_for_runtime(
        &self,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let snapshot = self.runtime_snapshot(bot_id, &bound(retained_bindings)?, &retained(retained_providers));
        let snapshot = snapshot.map_err(|e| BotApplicationError::Other(e.to_string()))?;
        Ok(AppCatalogSnapshot::from_capability_snapshot(snapshot))
    }

    fn bind_custom(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        self.bind_custom_over(None, audience_id, bot_id, selection, catalog_revision, snapshot)
    }

    fn bind_custom_over(
        &self,
        saved: Option<&AppBotBinding>,
        audience_id: &str,
        bot_id: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        let saved = bound(saved.map(std::slice::from_ref).unwrap_or_default())?;
        let bound = self.service.bind_custom(&BindCustomInput {
            audience_id,
            selection,
            catalog_revision,
            retained_bindings: Some(&saved),
            signal: None,
            bot_id,
            snapshot: snapshot.full_snapshot.as_ref(),
        });
        AppBotBinding::from_bound(&bound.map_err(|e| BotApplicationError::Other(e.to_string()))?)
    }

    fn reconcile(
        &self,
        binding: &AppBotBinding,
        audience_id: &str,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<String, BotApplicationError> {
        let bound = binding
            .to_bound()?
            .ok_or_else(|| BotApplicationError::Other("This Bot's saved access could not be read.".to_owned()))?;
        let input =
            ReconcileCatalogInput { audience_id, bot_id, signal: None, snapshot: snapshot.full_snapshot.as_ref() };
        self.service.reconcile(&bound, &input).map(|r| r.state).map_err(|e| BotApplicationError::Other(e.to_string()))
    }
}

/// What the catalog of this server is made from.
pub(in crate::serve_startup) struct CliBotInventory<'a> {
    pub(in crate::serve_startup) agent_dir: &'a Path,
    pub(in crate::serve_startup) env: &'a EnvSnapshot,
    pub(in crate::serve_startup) key_store: Arc<BotCapabilityOpaqueKeyStore>,
    pub(in crate::serve_startup) capability_store: Arc<BotCapabilityStore>,
    pub(in crate::serve_startup) managed_workspace: Arc<BotManagedWorkspaceCore>,
    pub(in crate::serve_startup) inventory_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
    pub(in crate::serve_startup) inventory_files: Arc<InventoryFiles>,
    pub(in crate::serve_startup) mcp: CliMcpPool,
    pub(in crate::serve_startup) clock: Arc<dyn aiden_core::Clock>,
}

pub(in crate::serve_startup) fn cli_bot_catalog(inventory: &CliBotInventory<'_>) -> CliBotCatalog {
    let CliBotInventory { agent_dir, env, key_store, capability_store, .. } = inventory;
    let incarnations = Arc::new(create_bot_capability_incarnation_store(Arc::new(StoreIncarnationAdapter(
        Arc::clone(capability_store),
    ))));
    let (keys, notices) = (Arc::clone(key_store), Arc::clone(capability_store));
    let (providers_dir, providers_env) = (agent_dir.to_path_buf(), (*env).clone());
    let (signature_keys, signature_dir) = (Arc::clone(key_store), agent_dir.to_path_buf());
    let mcp = inventory.mcp.clone();
    let runtime = tokio::runtime::Handle::current();
    let (roots_dir, web_search_file) = (agent_dir.to_path_buf(), agent_dir.join("web-search.json"));
    let subagents = subagents_enabled(&env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect());
    let web_search_env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let skills = CliBotSkills::new(agent_dir, env, Arc::clone(key_store), Arc::clone(&inventory.managed_workspace));
    let (clock, leases) = (Arc::clone(&inventory.clock), Arc::clone(&inventory.inventory_leases));
    let known = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
        now: Arc::new(move || clock.now_ms()),
        generation: Arc::new(move || leases.revision()),
        ..BotMcpScopeCacheOptions::default()
    });
    let away = AwayConnections::default();
    let ports = create_bot_capability_inventory_ports(BotCapabilityInventoryPortDeps {
        load_opaque_selection_key: Some(Arc::new(move || keys.load().map_err(unavailable))),
        load_notice_status: Some(Arc::new(move |audience_id: &str| notices.notice_status(audience_id))),
        list_providers: Some(Arc::new(move || bot_providers(&providers_dir, &providers_env))),
        provider_credential_signature: Some(Arc::new(move |provider, _signal| {
            let key = signature_keys.load().map_err(unavailable)?;
            provider_credential_signature(&signature_dir, &key, &provider.id).map(Some)
        })),
        list_mcp_servers: Some(Arc::new(move || mcp_servers(&runtime, &mcp).map_err(CapabilityError::Message))),
        inspect_mcp_scopes: Some(mcp_scopes(inventory, Arc::clone(&incarnations) as _, known.clone(), away.clone())),
        list_skills: Some(Arc::new(move |target| skills.list(target).map_err(CapabilityError::Message))),
        // Read at every request, never a copy from the start.
        list_approved_locations: Some(Arc::new(move || {
            let roots = approved_roots(&roots_dir).map_err(CapabilityError::Message)?;
            let locations = roots.iter().map(|root| BotApprovedLocationInput {
                source_id: root.id.clone(),
                label: root.label.clone(),
                description: None,
                available: true,
                scope_fingerprint: approved_root_fingerprint(root),
            });
            Ok(locations.collect())
        })),
        incarnations: Some(incarnations),
        get_settings: Some(Arc::new(|| Ok(BotAppSettings::default()))),
        web_search_availability: Some(Arc::new(move || {
            Ok(serve_web_search_tool(&web_search_file, &web_search_env).is_some())
        })),
        subagents_available: Some(Arc::new(move || subagents)),
        ..BotCapabilityInventoryPortDeps::default()
    });
    let (published, files) = (Arc::clone(&inventory.inventory_leases), Arc::clone(&inventory.inventory_files));
    let clock = Arc::clone(&inventory.clock);
    let hooks = BotCatalogMainHooks {
        on_runtime_snapshot: Some(Arc::new(move |bot_id, snapshot| {
            let scope = bot_id.map_or_else(|| "global".to_owned(), |id| format!("bot:{id}"));
            published.publish_fingerprint(&scope, &snapshot.catalog.revision);
        })),
        runtime_reuse: Some(BotRuntimeSnapshotReuse {
            revision: Arc::new(move || files.revision()),
            ttl_ms: SNAPSHOT_REUSE_MS,
            now: Some(Arc::new(move || clock.now_ms())),
        }),
    };
    let service = Arc::new(BotCapabilityCatalogMainService::new(Arc::new(ports), hooks));
    CliBotCatalog { service, mcp_scopes: known, away }
}

/// The providers a Bot may use (`listCliProviders`, bots.ts:351).
fn bot_providers(agent_dir: &Path, env: &EnvSnapshot) -> Result<Vec<ProviderConfig>, CapabilityError> {
    let runtime = CliModelRuntime::open_with_env(agent_dir, env.clone()).map_err(unavailable)?;
    let mut providers: Vec<ProviderConfig> = Vec::new();
    for provider in runtime.list_available_providers() {
        let metadata = provider.model_metadata.unwrap_or_default().into_iter().map(|(id, model)| {
            let overrides = model.overrides.map(|chosen| ModelOverrides {
                vision: chosen.get("vision").and_then(aiden_json::Value::as_bool),
                max_images: chosen.get("maxImages").and_then(aiden_json::Value::as_i64),
            });
            let model = ModelMetadata {
                source: Some(model.source),
                metadata_type: model.model_type,
                name: model.name,
                vision: model.vision,
                reasoning: model.reasoning,
                context_length: None,
                overrides,
            };
            (id, model)
        });
        providers.push(ProviderConfig {
            model_metadata: metadata.collect(),
            id: provider.id,
            label: provider.label,
            kind: provider.kind,
            deployment: provider.deployment,
            base_url: provider.base_url,
            models: provider.models,
            needs_key: Some(provider.needs_key),
            has_key: Some(provider.has_key),
            is_builtin: provider.is_builtin,
        });
    }
    Ok(providers)
}

/// What a Bot's model choice stands on, as the npm CLI writes it (`bots.ts:352-363`). A sign-in's
/// renewed tokens are left out: with them, main asks for the model again after each renewal.
fn provider_credential_signature(agent_dir: &Path, key: &[u8], provider_id: &str) -> Result<String, CapabilityError> {
    let read = |name: &str| -> Result<Value, CapabilityError> {
        Ok(read_json::<Value>(&agent_dir.join(name)).map_err(unavailable)?.unwrap_or_else(|| json!({})))
    };
    let auth = read("auth.json")?;
    let mut signed = Map::new();
    signed.insert("provider".to_owned(), json!(provider_id));
    if let Some(entry) = auth.get("entries").and_then(|entries| entries.get(provider_id)) {
        signed.insert("auth".to_owned(), pi_credential_grant_identity(entry));
    }
    signed.insert("models".to_owned(), read("models.json")?);
    let text = aiden_json::to_string(&serde_to_aiden_json(&Value::Object(signed)));
    Ok(hex_encode(&hmac_sha256(key, &[text.as_bytes()])))
}

type McpScopes = Arc<dyn Fn(&BotAbortSignal) -> Result<Vec<SubagentMcpScopeV2>, CapabilityError> + Send + Sync>;

/// The tools of each connection, seen through the pool the Bots' calls go through.
fn mcp_scopes(
    inventory: &CliBotInventory<'_>,
    incarnations: Arc<dyn aiden_bots::capability::incarnation_store::BotCapabilityIncarnationStore>,
    cache: BotMcpScopeCache,
    away: AwayConnections,
) -> McpScopes {
    let runtime = tokio::runtime::Handle::current();
    let (agent_dir, pool) = (inventory.agent_dir.to_path_buf(), inventory.mcp.clone());
    let deps = BotMcpInventoryDeps {
        list_servers: {
            let (runtime, pool) = (runtime.clone(), pool.clone());
            Arc::new(move || mcp_servers(&runtime, &pool))
        },
        credential_signature: {
            let (runtime, pool) = (runtime.clone(), pool.clone());
            Arc::new(move |server, _signal| {
                blocking_here(|| {
                    runtime.block_on(async {
                        mcp_credential_signature(&agent_dir, &configured(&pool, server).await?).await
                    })
                })
            })
        },
        inspect_tools: Arc::new(move |server, signal| {
            if signal.aborted() {
                return Err(signal.reason());
            }
            if let Some(reason) = away.just_refused(&server.id) {
                return Err(reason);
            }
            let limit = u64::try_from(BOT_MCP_DISCOVERY_DEADLINE_MS).unwrap_or_default();
            let asking = async { listed_in_time(&pool, &configured(&pool, server).await?, limit).await };
            let tools = blocking_here(|| runtime.block_on(asking));
            away.answered(&server.id, &tools);
            Ok(project_bot_composio_inventory(server, &tools?))
        }),
        reconcile_incarnations: Arc::new(move |entries| {
            let inputs: Vec<BotCapabilityIncarnationInput> = entries
                .iter()
                .map(|(source_id, signature)| BotCapabilityIncarnationInput {
                    source_id: source_id.clone(),
                    credential_signature: signature.clone(),
                })
                .collect();
            let rows = incarnations.reconcile_namespace(BotCapabilityIncarnationNamespace::Mcp, &inputs, None);
            let rows = rows.map_err(|e| e.to_string())?.into_iter().map(|row| BotMcpIncarnationRow {
                source_id: row.source_id,
                resource_incarnation: row.resource_incarnation,
                credential_incarnation: row.credential_incarnation,
            });
            Ok(rows.collect())
        }),
        deadline_ms: None,
        scope_cache: Some(cache),
        report_failure: None,
    };
    Arc::new(move |signal| resolve_bot_mcp_inventory(signal, &deps).map_err(CapabilityError::Message))
}

/// The connections of this server. When they can't be read nothing is known of any grant for one, so
/// no Bot is admitted until they can.
fn mcp_servers(runtime: &tokio::runtime::Handle, pool: &CliMcpPool) -> Result<Vec<BotMcpServer>, String> {
    let servers = blocking_here(|| runtime.block_on(pool.list_servers()));
    let servers = servers.inspect_err(|error| report_mcp_unavailable(error))?;
    Ok(servers.iter().map(|server| BotMcpServer::from_value(&serde_to_aiden_json(server))).collect())
}

/// The entry of `server` as it is configured now.
async fn configured(pool: &CliMcpPool, server: &BotMcpServer) -> Result<Value, String> {
    let mut servers = pool.list_servers().await?.into_iter();
    servers
        .find(|entry| entry.get("id").and_then(Value::as_str) == Some(server.id.as_str()))
        .ok_or_else(|| format!("MCP server '{}' is no longer configured.", server.id))
}

/// The skills a Bot may be given: those of this computer, and those in its own folder.
#[derive(Clone)]
pub(in crate::serve_startup) struct CliBotSkills {
    agent_dir: PathBuf,
    home_dir: PathBuf,
    keys: Arc<BotCapabilityOpaqueKeyStore>,
    managed_workspace: Arc<BotManagedWorkspaceCore>,
    runtime: tokio::runtime::Handle,
}

impl CliBotSkills {
    pub(in crate::serve_startup) fn new(
        agent_dir: &Path,
        env: &EnvSnapshot,
        keys: Arc<BotCapabilityOpaqueKeyStore>,
        managed_workspace: Arc<BotManagedWorkspaceCore>,
    ) -> Self {
        Self {
            agent_dir: agent_dir.to_path_buf(),
            home_dir: aiden_profile::home_dir(env).unwrap_or_else(|| agent_dir.to_path_buf()),
            keys,
            managed_workspace,
            runtime: tokio::runtime::Handle::current(),
        }
    }

    /// The name of the tool that reads one skill (`bots.ts:646-650`).
    pub(in crate::serve_startup) fn tool_name(&self, source_id: &str) -> Result<String, String> {
        let key = self.keys.load().map_err(|error| error.to_string())?;
        Ok(format!("skill_{}", &hex_encode(&hmac_sha256(&key, &[source_id.as_bytes()]))[..24]))
    }

    pub(in crate::serve_startup) fn list(&self, bot_id: Option<&str>) -> Result<Vec<BotResolvedSkill>, String> {
        let load_bot_home_path = bot_id.map(|bot_id| {
            let (workspace, bot_id) = (Arc::clone(&self.managed_workspace), bot_id.to_owned());
            Box::new(move || workspace.resolve(&bot_id).map(|home| home.home_path).map_err(|e| e.to_string()))
                as Box<dyn Fn() -> Result<String, String> + Send + Sync>
        });
        let (keys, looking) = (Arc::clone(&self.keys), self.clone());
        let skills = resolve_bot_capability_skills(&BotSkillInventoryDeps {
            is_enabled: None,
            load_identity_key: Box::new(move || keys.load().map_err(|e| e.to_string())),
            list_configured: Box::new(|| Ok(Vec::new())),
            bot_id: bot_id.map(str::to_owned),
            load_bot_home_path,
            discover: Box::new(move |workspace| Ok(looking.discover(workspace))),
            is_home_skill_approved: None,
            on_unapproved_home_skills: None,
        })?;
        let skills = skills.into_iter().map(|skill| BotResolvedSkill {
            source_id: skill.source_id,
            label: sanitize_bot_capability_public_text(&skill.label, 80, "skill"),
            description: sanitize_bot_capability_public_text(&skill.description, 240, ""),
            instructions: skill.instructions,
            available: skill.available,
            incarnation_partition: Some(skill.incarnation_partition),
        });
        Ok(skills.collect())
    }

    fn discover(&self, workspace: Option<&str>) -> Vec<DiscoveredSkillInput> {
        let found = blocking_here(|| {
            self.runtime.block_on(aiden_skills::discover_skill_candidates_in(
                workspace.map(Path::new),
                &self.home_dir,
                &self.agent_dir,
                &aiden_skills::NoSkillDiscoveryHooks,
            ))
        });
        let (wanted, source) = if workspace.is_some() { (true, "workspace") } else { (false, "global") };
        let found = found.into_iter().filter(|skill| {
            (skill.source == aiden_skills::SkillSource::Workspace) == wanted && skill.model_invocable != Some(false)
        });
        let found = found.map(|skill| DiscoveredSkillInput {
            id: skill.path.clone(),
            name: skill.name,
            description: skill.description,
            instructions: skill.instructions,
            source: source.to_owned(),
            path: skill.path,
            model_invocable: skill.model_invocable,
            user_invocable: skill.user_invocable,
        });
        found.collect()
    }
}

/// The folders the person approved for this server, as `remote.json` holds them now.
///
/// # Errors
/// Returns an error if the file cannot be read: without it no folder is known to be approved.
pub(in crate::serve_startup) fn approved_roots(agent_dir: &Path) -> Result<Vec<ApprovedRootView>, String> {
    let state = read_json::<Value>(&agent_dir.join("remote.json"))?.unwrap_or_default();
    let roots = state.get("approvedRoots").and_then(Value::as_array).into_iter().flatten();
    let roots = roots.filter_map(|root| ApprovedRoot::from_object(serde_to_aiden_json(root).as_object()?));
    let view = |root: ApprovedRoot| ApprovedRootView {
        id: root.id,
        label: root.label,
        folder_path: root.folder_path,
        device: root.device,
        inode: root.inode,
        policy_revision: root.policy_revision,
        created_at: root.created_at,
        bots_only: root.bots_only,
    };
    Ok(roots.map(view).collect())
}

/// What a grant of an approved folder stands on (`bots.ts:376-385`).
pub(in crate::serve_startup) fn approved_root_fingerprint(root: &ApprovedRootView) -> String {
    bot_capability_facts_fingerprint(&json!({
        "device": root.device,
        "inode": root.inode,
        "policyRevision": root.policy_revision,
    }))
}

fn sanitize_bot_capability_public_text(raw: &str, max_chars: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            let cp = ch as u32;
            if cp <= 0x1f
                || (0x7f..=0x9f).contains(&cp)
                || (0x202a..=0x202e).contains(&cp)
                || (0x2066..=0x2069).contains(&cp)
            {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(max_chars).collect();
    let trimmed = truncated.trim();
    let unsafe_like = trimmed.contains("://")
        || trimmed.contains("~/")
        || trimmed.contains("/Users/")
        || trimmed.contains("/Volumes/")
        || trimmed.contains("/private/")
        || trimmed.contains("/var/")
        || trimmed.contains("/tmp/")
        || trimmed.contains("/home/")
        || trimmed.contains("/etc/")
        || trimmed.contains("-----BEGIN ")
        || trimmed.to_ascii_lowercase().contains("bearer ")
        || trimmed.to_ascii_lowercase().contains("api_key")
        || trimmed.to_ascii_lowercase().contains("access_token")
        || trimmed.to_ascii_lowercase().contains("refresh_token")
        || trimmed.to_ascii_lowercase().contains("password:")
        || trimmed.to_ascii_lowercase().contains("password=");
    if trimmed.is_empty() || unsafe_like { fallback.to_owned() } else { trimmed.to_owned() }
}
