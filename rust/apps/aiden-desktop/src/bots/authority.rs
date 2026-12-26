//! What a Bot may use on this computer (`bot-capability-services-main.ts`,
//! `bot-runtime-authority-main.ts`).
//!
//! The catalog is built from the app's own providers and settings, the full-access notice is the one
//! the person answered, and every turn is admitted against both.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use aiden_bots::application_service::{
    AppBotBinding, AppCatalogPort, AppCatalogSnapshot, AppRetainedProvider, BotApplicationError,
};
use aiden_bots::bot_store::BotStore;
use aiden_bots::capability::authority::{
    BotAuthorities, BotAuthorityOptions, bot_capability_authority_account_for_canonical_root, create_bot_authorities,
};
use aiden_bots::capability::bindings::{BotCapabilityDriftIssue, BoundBotCustomSelection};
use aiden_bots::capability::catalog_core::BotCapabilityCatalogSnapshot;
use aiden_bots::capability::catalog_main::{
    BindCustomInput, BotCapabilityCatalogMainService, BotCatalogMainHooks, BotRetainedProvider, CatalogSnapshotInput,
    ReconcileCatalogInput, RuntimeSnapshotInput, create_bot_capability_catalog_main_service,
};
use aiden_bots::capability::credential_signatures_core::{
    BotMcpSignIn, BotProviderCredentialSignatureDependencies, bot_mcp_credential_signature_core,
    create_bot_provider_credential_signature_core,
};
use aiden_bots::capability::incarnation_store::{BotCapabilityIncarnationStore, StoreIncarnationAdapter};
use aiden_bots::capability::inventory_ports::{BotCapabilityInventoryPortDeps, create_bot_capability_inventory_ports};
use aiden_bots::capability::inventory_support::{AppSettings, BotResolvedSkill, ProviderConfig};
use aiden_bots::capability::shared::{BotCustomSelection, CapResult, CapabilityError};
use aiden_bots::capability::state_checkpoint::{
    BotCapabilityInitialBootstrapDisposition, BotCapabilityStateCheckpoint, BotCapabilityStateCheckpointOptions,
    create_bot_capability_state_checkpoint,
};
use aiden_bots::capability::store::BotCapabilityStore;
use aiden_bots::capability::store_core::{BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace};
use aiden_bots::capability_key_store::BotCapabilityOpaqueKeyStore;
use aiden_bots::managed_workspace::{BotManagedWorkspaceCore, BotManagedWorkspaceError};
use aiden_bots::mcp_inventory::{
    BotMcpIncarnationRow, BotMcpInventoryDeps, BotMcpRemoteTool, BotMcpScopeCache, BotMcpScopeCacheOptions,
    BotMcpServer, resolve_bot_mcp_inventory,
};
use aiden_bots::runtime_authority::{
    BotRuntimeAuthorityDependencies, BotRuntimeAuthorityResolver, BotRuntimeCatalogSnapshotInput, BotRuntimeChatRecord,
    create_bot_runtime_authority_resolver,
};
use aiden_bots::runtime_inventory_lease::{
    BotRuntimeInventoryLease, BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation, FreshLeaseReadError,
    read_under_fresh_bot_runtime_inventory_lease,
};
use aiden_bots::runtime_inventory_publication::{
    BotSettingsAuthorityShape, admit_bot_after_provider_auth_preflight, invalidate_changed_bot_settings_authority,
    with_bot_provider_inventory_mutation,
};
use aiden_bots::skill_content_watcher::BotSkillContentWatcher;
use aiden_bots::skill_inventory::{
    BotSkillApprovals, BotSkillInventoryDeps, ConfiguredSkillInput, DiscoveredSkillInput, resolve_bot_capability_skills,
};
use aiden_chat_orchestration::mcp::{McpManager, load_mcp_servers_from_value};
use aiden_chats::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot};
use aiden_secrets::pi_store::EncryptedPiCredentialStore;
use aiden_secrets::provider_keys::{ProviderConnection, ProviderKeyStore};
use aiden_skills::core::SkillSource;
use aiden_skills::discovery::parse_skill_md;
use aiden_skills::host::configured_skill_from_value;
use aiden_subagents::eligibility::can_dispatch_subagent_model;
use aiden_subagents::feature_flag::SUBAGENTS_FEATURE_FLAG;
use aiden_web::search::WebSearchService;
use aiden_web::search::adapters::shipped_adapters;
use aiden_web::search::registry::ProviderReadiness;
use serde_json::{Value, json};

use super::file_access::approved_location_inventory;
use super::tools::BotHostEnv;
use crate::bot_computers::DesktopBotComputers;
use crate::turns::generation::{PiRuntime, ProviderBook};

fn message(error: impl ToString) -> CapabilityError {
    CapabilityError::Message(error.to_string())
}

/// App settings as the Bot inventory reads them; unset means the app's default.
fn bot_settings(stores: &PortableConfigStores) -> CapResult<AppSettings> {
    let document = stores.settings.load().map_err(message)?;
    let settings = document.get("settings").map_or_else(|| json!({}), Value::from);
    serde_json::from_value(settings).map_err(message)
}

/// The settings whose change makes a Bot's admitted tools out of date.
fn settings_authority_shape(stores: &PortableConfigStores) -> CapResult<BotSettingsAuthorityShape> {
    let document = stores.settings.load().map_err(message)?;
    let settings = document.get("settings");
    let flag = |key: &str| settings.and_then(|settings| settings.get(key)).and_then(aiden_json::Value::as_bool);
    Ok(BotSettingsAuthorityShape {
        exa_enabled: flag("exaEnabled"),
        web_search: settings.and_then(|settings| settings.get("webSearch")).map(Value::from),
        computer_use_enabled: flag("computerUseEnabled"),
        computer_use_always_allow: flag("computerUseAlwaysAllow"),
        scheduled_tasks_enabled: flag("scheduledTasksEnabled"),
    })
}

struct ProviderCredentials {
    keys: Arc<ProviderKeyStore>,
    builtin: EncryptedPiCredentialStore,
}

impl BotProviderCredentialSignatureDependencies for ProviderCredentials {
    fn read_builtin_credential(&self, provider_id: &str) -> CapResult<Option<Value>> {
        let credential = self.builtin.read(provider_id, None).map_err(message)?;
        Ok(credential.map(|object| Value::from(&aiden_json::Value::Object(object))))
    }

    fn read_custom_credential(&self, provider: &ProviderConfig) -> CapResult<Option<Value>> {
        let connection = ProviderConnection {
            id: provider.id.clone(),
            kind: provider.kind.clone(),
            base_url: provider.base_url.clone(),
            needs_key: provider.needs_key == Some(true),
        };
        Ok(self.keys.load(&connection).map(|key| Value::from(key.as_str())))
    }
}

/// What [`DesktopBotCatalog`] reads.
pub struct DesktopBotCatalogDeps {
    pub service_dir: std::path::PathBuf,
    pub config_dir: std::path::PathBuf,
    pub providers: ProviderBook,
    pub pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    pub stores: Arc<PortableConfigStores>,
    pub keys: Arc<ProviderKeyStore>,
    pub pi_credentials: EncryptedPiCredentialStore,
    pub capability_store: Arc<BotCapabilityStore>,
    pub managed_workspace: Arc<BotManagedWorkspaceCore>,
    pub inventory_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
    pub host_env: Arc<OnceLock<BotHostEnv>>,
    pub clock: Arc<dyn Clock>,
    pub env: EnvSnapshot,
    pub bot_computers: Arc<DesktopBotComputers>,
}

/// The Bot capability catalog of this computer.
#[derive(Clone)]
pub struct DesktopBotCatalog {
    service: Arc<BotCapabilityCatalogMainService>,
    skill_watcher: Arc<BotSkillContentWatcher>,
    mcp_manager: Arc<Mutex<Option<Arc<McpManager>>>>,
    mcp_scope_cache: BotMcpScopeCache,
    inventory_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
}

/// Platform identifier passed to [`create_bot_authorities`] (`"darwin"`, `"linux"`, or other).
pub fn current_capability_authority_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "darwin"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

/// Whether this app keeps no rollback anchor instead of using the host Keychain or Secret Service:
/// unit tests, and the e2e harness, which says so in the app's own environment. Only debug builds
/// listen, so nobody can turn a shipped app's rollback protection off.
pub fn skips_capability_anchor(env: &EnvSnapshot) -> bool {
    cfg!(test)
        || (cfg!(debug_assertions)
            && ["AIDEN_E2E_KEEP_AWAKE_LOG", "AIDEN_BOT_CAPABILITY_IN_MEMORY_ANCHOR"]
                .iter()
                .any(|name| env.get(name).is_some()))
}

/// A program that stands in for the Linux Secret Service helper, on any platform. Debug builds only,
/// like [`skips_capability_anchor`].
const TEST_HELPER_ENV: &str = "AIDEN_BOT_CAPABILITY_TEST_HELPER";

fn test_secret_service_helper(env: &EnvSnapshot) -> Option<String> {
    env.get(TEST_HELPER_ENV).filter(|_| cfg!(debug_assertions)).map(str::to_owned)
}

/// The folder as it will resolve once it exists. The anchor is filed under this path, so it has to be
/// the same on the first launch, before the folder is there, as on every later one.
fn canonical_service_dir(service_dir: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = service_dir;
    loop {
        if let Ok(found) = std::fs::canonicalize(existing) {
            return missing.into_iter().rev().fold(found, |path: PathBuf, name| path.join(name));
        }
        let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
            return service_dir.to_path_buf();
        };
        missing.push(name);
        existing = parent;
    }
}

/// Production options for `service_dir`'s account on `platform`.
#[allow(clippy::disallowed_methods, reason = "the process environment is read once, where the authority is built")]
fn authority_options(service_dir: &Path, platform: &str) -> BotAuthorityOptions {
    let canonical = canonical_service_dir(service_dir);
    let account = bot_capability_authority_account_for_canonical_root(&canonical.to_string_lossy())
        .unwrap_or_else(|_| canonical.to_string_lossy().into_owned());
    let options = BotAuthorityOptions::new(account);
    if platform == "linux" { options.with_source_environment(std::env::vars().collect()) } else { options }
}

/// Build the production OS capability authorities (`Keychain` on macOS, `Secret Service` on Linux)
/// for `service_dir` and `platform`.
pub fn build_bot_capability_authorities(
    service_dir: &Path,
    platform: &str,
    options_override: Option<BotAuthorityOptions>,
) -> BotAuthorities {
    let options = options_override.unwrap_or_else(|| authority_options(service_dir, platform));
    create_bot_authorities(&options, platform)
}

/// Build the signed two-phase capability rollback checkpoint for [`BotCapabilityStore`].
///
/// Production builds use macOS Keychain (`bot_capability_keychain_anchor`) or Linux Secret Service
/// (`bot_capability_secret_service_anchor`) via [`build_bot_capability_authorities`]. Under test
/// profiles ([`skips_capability_anchor`]), keeps no checkpoint, so tests never touch the host Keychain.
pub fn desktop_bot_capability_checkpoint(
    service_dir: PathBuf,
    bot_store: Arc<BotStore>,
    env: &EnvSnapshot,
) -> Option<Arc<dyn BotCapabilityStateCheckpoint>> {
    let helper = test_secret_service_helper(env);
    if helper.is_none() && skips_capability_anchor(env) {
        return None;
    }
    let platform = if helper.is_some() { "linux" } else { current_capability_authority_platform() };
    let options = helper.map(|helper| authority_options(&service_dir, platform).with_helper(helper));
    let authorities = build_bot_capability_authorities(&service_dir, platform, options);
    let root_dir = service_dir.clone();
    let key_store = BotCapabilityOpaqueKeyStore::at(service_dir);
    Some(create_bot_capability_state_checkpoint(BotCapabilityStateCheckpointOptions {
        root: Arc::new(move || Ok(root_dir.clone())),
        key_store,
        anchor: Arc::from(authorities.anchor),
        bootstrap_marker: Arc::from(authorities.bootstrap_marker),
        inspect_initial_bootstrap: Arc::new(move || match bot_store.list() {
            Ok(bots) if bots.is_empty() => BotCapabilityInitialBootstrapDisposition::Clean,
            Ok(_) => BotCapabilityInitialBootstrapDisposition::Legacy,
            Err(_) => BotCapabilityInitialBootstrapDisposition::Deny,
        }),
        before_head_write: None,
        after_head_write: None,
    }))
}

fn configured_mcp_servers(
    mcp_manager: &Arc<Mutex<Option<Arc<McpManager>>>>,
    stores: &PortableConfigStores,
) -> CapResult<Vec<BotMcpServer>> {
    if let Some(manager) = mcp_manager.lock().unwrap_or_else(PoisonError::into_inner).clone() {
        return Ok(manager.configured_servers());
    }
    let document = stores.portable.load().map_err(message)?;
    Ok(load_mcp_servers_from_value(&document))
}

fn scan_catalog_skill_files(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_file() {
            if path.file_name().is_some_and(|name| name == "SKILL.md") {
                out.push(path);
            }
        } else if file_type.is_dir() {
            scan_catalog_skill_files(&path, depth + 1, out);
        }
    }
}

fn discover_catalog_skill_inputs(roots: &[(PathBuf, SkillSource)]) -> Vec<DiscoveredSkillInput> {
    let mut skills = Vec::new();
    for (root, source) in roots {
        let mut files = Vec::new();
        scan_catalog_skill_files(root, 0, &mut files);
        files.sort();
        files.dedup();
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let Some(parsed) = parse_skill_md(&text) else {
                continue;
            };
            let name = parsed
                .frontmatter
                .name
                .clone()
                .or_else(|| file.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            if name.trim().is_empty() {
                continue;
            }
            skills.push(DiscoveredSkillInput {
                id: format!("discovered:{}", file.to_string_lossy()),
                name,
                description: parsed.frontmatter.description.clone().unwrap_or_default(),
                instructions: parsed.body,
                source: source.as_str().to_owned(),
                path: file.to_string_lossy().into_owned(),
                model_invocable: parsed.frontmatter.model_invocable,
                user_invocable: parsed.frontmatter.user_invocable,
            });
        }
    }
    skills
}

fn catalog_global_skill_roots(config_dir: &Path, home: Option<&Path>) -> Vec<(PathBuf, SkillSource)> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.iter().any(|(existing, _)| existing == &path) {
            roots.push((path, SkillSource::Global));
        }
    };
    if let Some(home) = home {
        push(home.join(".agents"));
        push(home.join(".claude"));
    }
    push(config_dir.to_path_buf());
    push(config_dir.join(".aiden"));
    roots
}

fn catalog_workspace_skill_roots(profile_dir: &Path, bot_id: Option<&str>, root: &Path) -> Vec<(PathBuf, SkillSource)> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.iter().any(|(existing, _)| existing == &path) {
            roots.push((path, SkillSource::Workspace));
        }
    };
    push(root.join(".agents"));
    push(root.join(".claude"));
    push(root.join(".aiden"));
    if let Some(bot_id) = bot_id
        && let Ok(bot_dir) = aiden_bots::issues::store::bot_session_directory(profile_dir, bot_id)
    {
        push(bot_dir.join("skills"));
    }
    roots
}

fn web_search_ready(
    stores: &PortableConfigStores,
    keys: &Arc<ProviderKeyStore>,
    clock: &Arc<dyn Clock>,
) -> CapResult<bool> {
    let settings_doc = stores.settings.load().ok();
    let local_doc = stores.local.load().ok();
    let ws = crate::turns::tools::resolve_web_search_settings(settings_doc.as_ref(), local_doc.as_ref());
    if !ws.enabled {
        return Ok(false);
    }
    let creds = Arc::new(crate::hosts::web_search::web_search_credentials_for(Arc::clone(keys), Arc::clone(clock)));
    let settings_arc = Arc::new(ws.clone());
    let read = {
        let creds = Arc::clone(&creds);
        let settings = Arc::clone(&settings_arc);
        Arc::new(move |provider_id: &str| {
            let reference = creds.reference(provider_id, settings.config(provider_id)).ok()?;
            creds.read(&reference)
        }) as Arc<dyn Fn(&str) -> Option<String> + Send + Sync>
    };
    let pool = {
        let creds = Arc::clone(&creds);
        let settings = Arc::clone(&settings_arc);
        Arc::new(move |provider_id: &str| {
            let reference = creds.reference(provider_id, settings.config(provider_id)).ok()?;
            Some(creds.read_pool(&reference))
        }) as Arc<dyn Fn(&str) -> Option<aiden_web::search::key_pool::KeyPool> + Send + Sync>
    };
    let service = WebSearchService::new(shipped_adapters()).with_credentials(aiden_web::search::Credentials {
        get_credential: read,
        get_credential_pool: Some(pool),
        resolve_existing_auth: None,
    });
    Ok(service.availability(&ws, &|_| ProviderReadiness::default()).ready)
}

impl DesktopBotCatalog {
    pub fn new(deps: DesktopBotCatalogDeps) -> Self {
        let DesktopBotCatalogDeps {
            service_dir,
            config_dir,
            providers,
            pi_runtime,
            stores,
            keys,
            pi_credentials,
            capability_store,
            managed_workspace,
            inventory_leases,
            host_env,
            clock,
            env,
            bot_computers,
        } = deps;
        let user_data = service_dir.parent().map_or_else(|| service_dir.clone(), Path::to_path_buf);
        let key_store = Arc::new(BotCapabilityOpaqueKeyStore::at(service_dir));
        let key_store_for_load = Arc::clone(&key_store);
        let load_key = move || key_store_for_load.load().map_err(message);
        let signature_key = load_key.clone();
        let sign = create_bot_provider_credential_signature_core(Arc::new(ProviderCredentials {
            keys: Arc::clone(&keys),
            builtin: pi_credentials,
        }));
        let mcp_manager: Arc<Mutex<Option<Arc<McpManager>>>> = Arc::default();
        let leases_for_mcp_gen = Arc::clone(&inventory_leases);
        let mcp_scope_cache = BotMcpScopeCache::new(BotMcpScopeCacheOptions {
            generation: Arc::new(move || leases_for_mcp_gen.revision()),
            ..BotMcpScopeCacheOptions::default()
        });
        let notices = Arc::clone(&capability_store);
        let leases_for_settings = Arc::clone(&inventory_leases);
        let leases_for_skills = Arc::clone(&inventory_leases);
        let leases_for_hooks = Arc::clone(&inventory_leases);
        let last_settings: Arc<Mutex<Option<BotSettingsAuthorityShape>>> = Arc::default();
        let skill_watcher = Arc::new(BotSkillContentWatcher::new(Arc::new(move || {
            leases_for_skills.invalidate(BotRuntimeInventoryMutation::SkillConfiguration);
        })));
        let stores_for_settings = Arc::clone(&stores);
        let stores_for_mcp_list = Arc::clone(&stores);
        let mcp_for_list = Arc::clone(&mcp_manager);
        let stores_for_mcp_scopes = Arc::clone(&stores);
        let mcp_for_scopes = Arc::clone(&mcp_manager);
        let key_store_for_mcp = Arc::clone(&key_store);
        let cap_store_for_mcp = Arc::clone(&capability_store);
        let cache_for_scopes = mcp_scope_cache.clone();
        let stores_for_skills = Arc::clone(&stores);
        let key_store_for_skills = Arc::clone(&key_store);
        let user_data_for_skills = user_data.clone();
        let config_dir_for_skills = config_dir;
        let host_env_for_skills = host_env;
        let ws_for_skills = managed_workspace;
        let stores_for_web = Arc::clone(&stores);
        let stores_for_browser = Arc::clone(&stores);
        let keys_for_web = Arc::clone(&keys);
        let clock_for_web = Arc::clone(&clock);
        let providers_for_list = providers.clone();
        let providers_for_subagents = providers;
        let pi_for_subagents = pi_runtime;
        let env_for_subagents = env;
        let ports = create_bot_capability_inventory_ports(BotCapabilityInventoryPortDeps {
            load_opaque_selection_key: Some(Arc::new(load_key)),
            load_notice_status: Some(Arc::new(move |audience| notices.notice_status(audience))),
            list_providers: Some(Arc::new(move || {
                providers_for_list
                    .listed()
                    .ok_or_else(|| message("Your AI models are still loading. Try again."))?
                    .into_iter()
                    .map(|provider| {
                        let mut value = serde_json::to_value(&provider).map_err(message)?;
                        if value.get("modelMetadata").is_none()
                            && let Some(object) = value.as_object_mut()
                        {
                            object.insert("modelMetadata".to_owned(), json!({}));
                        }
                        serde_json::from_value(value).map_err(message)
                    })
                    .collect()
            })),
            provider_credential_signature: Some(Arc::new(move |provider, signal| {
                sign(provider, &signature_key()?, signal)
            })),
            list_mcp_servers: Some(Arc::new(move || configured_mcp_servers(&mcp_for_list, &stores_for_mcp_list))),
            inspect_mcp_scopes: Some(Arc::new(move |signal| {
                let mcp_list = Arc::clone(&mcp_for_scopes);
                let stores_list = Arc::clone(&stores_for_mcp_scopes);
                let mcp_cred = Arc::clone(&mcp_for_scopes);
                let key_cred = Arc::clone(&key_store_for_mcp);
                let mcp_inspect = Arc::clone(&mcp_for_scopes);
                let cap_inc = Arc::clone(&cap_store_for_mcp);
                let deps = BotMcpInventoryDeps {
                    list_servers: Arc::new(move || {
                        configured_mcp_servers(&mcp_list, &stores_list).map_err(|e| e.to_string())
                    }),
                    credential_signature: Arc::new(move |server, sig| {
                        if sig.aborted() {
                            return Err(sig.reason());
                        }
                        let key = key_cred.load().map_err(|e| e.to_string())?;
                        let manager = mcp_cred.lock().unwrap_or_else(PoisonError::into_inner).clone();
                        let oauth = manager.as_ref().and_then(|mgr| mgr.oauth());
                        let session_result = if server.oauth {
                            oauth.map(|svc| svc.store().get(&server.id, &|| !sig.aborted()))
                        } else {
                            None
                        };
                        // Replacing a connector's API key is a new grant, so it is part of the signature.
                        let preset_key = manager
                            .as_ref()
                            .and_then(|manager| manager.preset_key_for(server))
                            .map_or(Value::Null, Value::String);
                        let sign_in = match &session_result {
                            None => BotMcpSignIn::None,
                            Some(Ok(session)) => BotMcpSignIn::Session(session),
                            Some(Err(err)) if err.is_storage_unavailable() => BotMcpSignIn::Unreadable,
                            Some(Err(err)) => return Err(err.message().to_owned()),
                        };
                        bot_mcp_credential_signature_core(&key, server, &preset_key, sign_in).map_err(|e| e.to_string())
                    }),
                    inspect_tools: Arc::new(move |server, sig| {
                        if sig.aborted() {
                            return Err(sig.reason());
                        }
                        let Some(manager) = mcp_inspect.lock().unwrap_or_else(PoisonError::into_inner).clone() else {
                            return Err("MCP manager is not ready.".to_owned());
                        };
                        let turn =
                            manager.turn_tools_admitting(Some(std::slice::from_ref(&server.id)), None, false, false);
                        if sig.aborted() {
                            return Err(sig.reason());
                        }
                        let mut remote = Vec::new();
                        for meta in turn.metadata {
                            if meta.identity.as_ref().is_some_and(|id| id.server_id == server.id)
                                && let Some(desc) = meta.descriptor
                            {
                                remote.push(BotMcpRemoteTool {
                                    name: desc.name,
                                    description: desc.description,
                                    input_schema: desc.input_schema,
                                    output_schema: desc.output_schema,
                                    annotations: desc.annotations,
                                    execution: desc.execution,
                                });
                            }
                        }
                        Ok(remote)
                    }),
                    reconcile_incarnations: Arc::new(move |pairs| {
                        let inputs: Vec<BotCapabilityIncarnationInput> = pairs
                            .iter()
                            .map(|(source_id, sig)| BotCapabilityIncarnationInput {
                                source_id: source_id.clone(),
                                credential_signature: sig.clone(),
                            })
                            .collect();
                        StoreIncarnationAdapter(Arc::clone(&cap_inc))
                            .reconcile_namespace(BotCapabilityIncarnationNamespace::Mcp, &inputs, Some("global"))
                            .map(|rows| {
                                rows.into_iter()
                                    .map(|r| BotMcpIncarnationRow {
                                        source_id: r.source_id,
                                        resource_incarnation: r.resource_incarnation,
                                        credential_incarnation: r.credential_incarnation,
                                    })
                                    .collect()
                            })
                            .map_err(|e| e.to_string())
                    }),
                    deadline_ms: None,
                    scope_cache: Some(cache_for_scopes.clone()),
                    report_failure: None,
                };
                resolve_bot_mcp_inventory(signal, &deps).map_err(message)
            })),
            list_skills: Some(Arc::new(move |target| {
                let stores_enabled = Arc::clone(&stores_for_skills);
                let stores_configured = Arc::clone(&stores_for_skills);
                let key_store = Arc::clone(&key_store_for_skills);
                let profile_dir = user_data_for_skills.clone();
                let config_dir = config_dir_for_skills.clone();
                let home = host_env_for_skills.get().map(|env| env.home.clone());
                let target_owned = target.map(str::to_owned);
                let bot_id_for_discover = target_owned.clone();
                let load_bot_home_path = match target_owned.as_deref() {
                    Some(bot_id) => match ws_for_skills.resolve(bot_id) {
                        Ok(resolved) => {
                            let home_path = resolved.home_path;
                            Some(Box::new(move || Ok(home_path.clone()))
                                as Box<dyn Fn() -> Result<String, String> + Send + Sync>)
                        }
                        Err(BotManagedWorkspaceError::NotProvisioned(_)) => None,
                        Err(err) => {
                            let msg = err.to_string();
                            Some(Box::new(move || Err(msg.clone()))
                                as Box<dyn Fn() -> Result<String, String> + Send + Sync>)
                        }
                    },
                    None => None,
                };
                let is_home_skill_approved = target_owned.clone().map(|bot_id| {
                    let profile = profile_dir.clone();
                    let approvals = BotSkillApprovals::new(Arc::new(move || profile.clone()));
                    Box::new(move |_stable_id: &str, fingerprint: &str| {
                        Ok(approvals.is_approved(&bot_id, fingerprint, fingerprint))
                    }) as Box<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>
                });
                let deps = BotSkillInventoryDeps {
                    is_enabled: Some(Box::new(move || {
                        Ok(stores_enabled
                            .settings
                            .load()
                            .ok()
                            .and_then(|doc| {
                                doc.get("settings")
                                    .and_then(|s| s.get("skillsEnabled"))
                                    .and_then(aiden_json::Value::as_bool)
                            })
                            .unwrap_or(true))
                    })),
                    load_identity_key: Box::new(move || key_store.load().map_err(|e| e.to_string())),
                    list_configured: Box::new(move || {
                        let Ok(document) = stores_configured.portable.load() else {
                            return Ok(Vec::new());
                        };
                        Ok(document
                            .get("skills")
                            .and_then(aiden_json::Value::as_array)
                            .map(|rows| {
                                rows.iter()
                                    .filter_map(configured_skill_from_value)
                                    .map(|skill| ConfiguredSkillInput {
                                        id: skill.id,
                                        name: skill.name,
                                        description: skill.description,
                                        instructions: skill.instructions,
                                        enabled: skill.enabled,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default())
                    }),
                    bot_id: target_owned,
                    load_bot_home_path,
                    discover: Box::new(move |root| {
                        let roots = match root {
                            Some(root_path) => catalog_workspace_skill_roots(
                                &profile_dir,
                                bot_id_for_discover.as_deref(),
                                Path::new(root_path),
                            ),
                            None => catalog_global_skill_roots(&config_dir, home.as_deref()),
                        };
                        Ok(discover_catalog_skill_inputs(&roots))
                    }),
                    is_home_skill_approved,
                    on_unapproved_home_skills: None,
                };
                resolve_bot_capability_skills(&deps)
                    .map(|skills| {
                        skills
                            .into_iter()
                            .map(|skill| BotResolvedSkill {
                                source_id: skill.source_id,
                                label: skill.label,
                                description: skill.description,
                                instructions: skill.instructions,
                                available: skill.available,
                                incarnation_partition: Some(skill.incarnation_partition),
                            })
                            .collect()
                    })
                    .map_err(message)
            })),
            list_approved_locations: Some(Arc::new(move || approved_location_inventory(&user_data).map_err(message))),
            incarnations: Some(Arc::new(StoreIncarnationAdapter(capability_store))),
            get_settings: Some(Arc::new(move || {
                let settings = bot_settings(&stores_for_settings)?;
                let shape = settings_authority_shape(&stores_for_settings)?;
                let mut prev = last_settings.lock().unwrap_or_else(PoisonError::into_inner);
                invalidate_changed_bot_settings_authority(prev.as_ref(), &shape, |mutation| {
                    leases_for_settings.invalidate(mutation);
                });
                *prev = Some(shape);
                Ok(settings)
            })),
            web_search_availability: Some(Arc::new(move || {
                web_search_ready(&stores_for_web, &keys_for_web, &clock_for_web)
            })),
            subagents_available: Some(Arc::new(move || {
                if env_for_subagents.get(SUBAGENTS_FEATURE_FLAG) == Some("0") {
                    return false;
                }
                if pi_for_subagents.lock().unwrap_or_else(PoisonError::into_inner).is_none() {
                    return false;
                }
                providers_for_subagents.all().iter().any(|provider| {
                    can_dispatch_subagent_model(&provider.id) && (!provider.needs_key || provider.has_key)
                })
            })),
            computer_use_supported: Some(Arc::new(|| {
                aiden_profile::capabilities::current_host_capabilities().computer_use
            })),
            browser_agent_access: Some(Arc::new(move || {
                let document = stores_for_browser.settings.load().map_err(message)?;
                let settings = document.get("settings");
                let mode = settings
                    .and_then(|s| s.get("browser"))
                    .and_then(|b| b.get("agentAccess"))
                    .or_else(|| settings.and_then(|s| s.get("browserAgentAccess")));
                let allowed = match mode {
                    Some(aiden_json::Value::String(s)) => !s.eq_ignore_ascii_case("off"),
                    Some(aiden_json::Value::Bool(b)) => *b,
                    _ => true,
                };
                Ok(allowed)
            })),
            bot_computers_ready: Some(Arc::new(move || Ok(bot_computers.base_ready()))),
            ..BotCapabilityInventoryPortDeps::default()
        });
        let hooks = BotCatalogMainHooks {
            on_runtime_snapshot: Some(Arc::new(move |bot_id, snapshot| {
                let scope = bot_id.map_or_else(|| "global".to_owned(), |id| format!("bot:{id}"));
                leases_for_hooks.publish_fingerprint(&scope, &snapshot.catalog.revision);
            })),
            runtime_reuse: None,
        };
        Self {
            service: Arc::new(create_bot_capability_catalog_main_service(Arc::new(ports), hooks)),
            skill_watcher,
            mcp_manager,
            mcp_scope_cache,
            inventory_leases,
        }
    }

    /// Attach the desktop's shared OAuth/secret-aware [`McpManager`] so Bot capability snapshots
    /// read live MCP server configurations and inspect verified MCP tool scopes.
    pub fn set_mcp_manager(&self, manager: Arc<McpManager>) {
        // A connector that comes up is there for the next message, however it failed before.
        let scopes = self.mcp_scope_cache.clone();
        drop(manager.on_connected(Arc::new(move |server_id: &str| scopes.forget_failure(server_id))));
        *self.mcp_manager.lock().unwrap_or_else(PoisonError::into_inner) = Some(manager);
        self.mcp_scope_cache.clear();
        self.inventory_leases.invalidate(BotRuntimeInventoryMutation::McpConfiguration);
    }

    /// Forgets that this connector failed: the next message asks it again.
    pub(super) fn ask_connector_again(&self, server_id: &str) {
        self.mcp_scope_cache.forget_failure(server_id);
    }

    /// Whether this connector answered, with a list of tools that Aiden can't use.
    pub(super) fn lists_unusable_tools(&self, server_id: &str) -> bool {
        self.mcp_scope_cache.lists_unusable_tools(server_id)
    }

    /// Whether reading what the Bots may use would wait for this connector's answer.
    pub(super) fn waits_for_connector(&self, server_id: &str) -> bool {
        self.mcp_scope_cache.is_unknown(server_id)
    }

    /// Invalidate cached Bot inventory leases after the desktop attaches or updates providers/runtime.
    pub fn invalidate_providers(&self) {
        self.inventory_leases.invalidate(BotRuntimeInventoryMutation::ProviderConfiguration);
    }

    /// Lets go of the attached MCP manager (`crate::quit`).
    pub fn detach(&self) {
        let manager = self.mcp_manager.lock().unwrap_or_else(PoisonError::into_inner).take();
        drop(manager);
    }

    /// Observe discovered skill files so edits invalidate Bot runtime inventory leases.
    pub fn watch_skill_files(&self, files: &[PathBuf]) {
        self.skill_watcher.watch_skill_files(files);
    }

    /// Run a provider inventory mutation fenced on both sides via `with_bot_provider_inventory_mutation`.
    pub fn fence_provider_inventory_mutation<T>(
        inventory_leases: &BotRuntimeInventoryLeaseRegistry,
        action: impl FnOnce() -> T,
    ) -> T {
        with_bot_provider_inventory_mutation(
            |_| action(),
            |mutation| {
                inventory_leases.invalidate(mutation);
            },
        )
    }

    /// Admit a Bot after a provider-auth preflight check (`admit_bot_after_provider_auth_preflight`).
    pub fn admit_after_auth_preflight<T>(
        preflight: impl FnOnce() -> Result<(), String>,
        admit: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        admit_bot_after_provider_auth_preflight(None, preflight, admit)
    }

    /// What this audience may choose from now, with the notice it answered.
    pub fn audience_snapshot(&self, audience_id: &str) -> Result<BotCapabilityCatalogSnapshot, String> {
        self.service.snapshot(&CatalogSnapshotInput::new(audience_id)).map_err(|e| e.to_string())
    }

    /// What no longer matches in a saved Custom grant (`botCapabilityCatalog.reconcile`).
    pub fn binding_issues(
        &self,
        binding: &BoundBotCustomSelection,
        audience_id: &str,
        bot_id: &str,
    ) -> Result<Vec<BotCapabilityDriftIssue>, String> {
        self.service
            .reconcile(binding, &ReconcileCatalogInput { audience_id, bot_id, signal: None, snapshot: None })
            .map(|reconciled| reconciled.issues)
            .map_err(|e| e.to_string())
    }

    /// A paired device's view of the models for `bot_id`, with the lease that fails once they change.
    pub fn leased_snapshot(
        &self,
        audience_id: &str,
        bot_id: &str,
        policies: &BotCapabilityStore,
    ) -> Result<(Arc<BotRuntimeInventoryLease>, BotCapabilityCatalogSnapshot), String> {
        let read = read_under_fresh_bot_runtime_inventory_lease(
            &self.inventory_leases,
            |_| {
                let retained =
                    policies.get_bot_binding(bot_id).map_err(|e| FreshLeaseReadError::Read(e.to_string()))?;
                let bindings: Vec<_> = retained.into_iter().collect();
                self.service
                    .snapshot(&CatalogSnapshotInput {
                        audience_id,
                        retained_bindings: (!bindings.is_empty()).then_some(bindings.as_slice()),
                        retained_providers: None,
                        signal: None,
                        bot_id: Some(bot_id),
                    })
                    .map_err(|e| FreshLeaseReadError::Read(e.to_string()))
            },
            3,
        );
        read.map(|(lease, snapshot)| (Arc::new(lease), snapshot)).map_err(|error| match error {
            FreshLeaseReadError::Invalidated(error) => error.to_string(),
            FreshLeaseReadError::Read(error) => error,
        })
    }

    /// The runtime view, keeping each retained model listed.
    pub fn runtime_snapshot(
        &self,
        bot_id: Option<&str>,
        bindings: Option<&[BoundBotCustomSelection]>,
        retained: &[(String, String)],
    ) -> Result<BotCapabilityCatalogSnapshot, String> {
        let retained: Vec<BotRetainedProvider> = retained
            .iter()
            .map(|(provider, model)| BotRetainedProvider {
                source_provider_id: provider.clone(),
                source_model_id: model.clone(),
            })
            .collect();
        self.service
            .snapshot_for_runtime(&RuntimeSnapshotInput {
                retained_bindings: bindings,
                retained_providers: Some(&retained),
                signal: None,
                bot_id,
            })
            .map_err(|e| e.to_string())
    }
}

fn application_error(error: impl ToString) -> BotApplicationError {
    BotApplicationError::Other(error.to_string())
}

fn bound_bindings(bindings: &[AppBotBinding]) -> Result<Vec<BoundBotCustomSelection>, BotApplicationError> {
    Ok(bindings.iter().map(AppBotBinding::to_bound).collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
}

fn retained_pairs(retained: &[AppRetainedProvider]) -> Vec<(String, String)> {
    retained.iter().map(|r| (r.source_provider_id.clone(), r.source_model_id.clone())).collect()
}

impl AppCatalogPort for DesktopBotCatalog {
    fn snapshot(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let bindings = bound_bindings(retained_bindings)?;
        let retained: Vec<BotRetainedProvider> = retained_pairs(retained_providers)
            .into_iter()
            .map(|(source_provider_id, source_model_id)| BotRetainedProvider { source_provider_id, source_model_id })
            .collect();
        self.service
            .snapshot(&CatalogSnapshotInput {
                audience_id,
                retained_bindings: Some(&bindings),
                retained_providers: Some(&retained),
                signal: None,
                bot_id,
            })
            .map(AppCatalogSnapshot::from_capability_snapshot)
            .map_err(application_error)
    }

    fn snapshot_for_runtime(
        &self,
        bot_id: Option<&str>,
        retained_bindings: &[AppBotBinding],
        retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let bindings = bound_bindings(retained_bindings)?;
        self.runtime_snapshot(bot_id, Some(&bindings), &retained_pairs(retained_providers))
            .map(AppCatalogSnapshot::from_capability_snapshot)
            .map_err(application_error)
    }

    fn bind_custom(
        &self,
        audience_id: &str,
        bot_id: Option<&str>,
        selection: &BotCustomSelection,
        catalog_revision: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        let bound = self
            .service
            .bind_custom(&BindCustomInput {
                audience_id,
                selection,
                catalog_revision,
                retained_bindings: None,
                signal: None,
                bot_id,
                snapshot: snapshot.full_snapshot.as_ref(),
            })
            .map_err(application_error)?;
        AppBotBinding::from_bound(&bound)
    }

    fn reconcile(
        &self,
        binding: &AppBotBinding,
        audience_id: &str,
        bot_id: &str,
        snapshot: &AppCatalogSnapshot,
    ) -> Result<String, BotApplicationError> {
        let bound =
            binding.to_bound()?.ok_or_else(|| application_error("This Bot's saved access could not be read."))?;
        self.service
            .reconcile(
                &bound,
                &ReconcileCatalogInput { audience_id, bot_id, signal: None, snapshot: snapshot.full_snapshot.as_ref() },
            )
            .map(|result| result.state.as_str().to_owned())
            .map_err(application_error)
    }
}

/// The only admission path for Bot turns (`botRuntimeAuthority`).
pub fn desktop_bot_authority(
    bot_store: Arc<BotStore>,
    chats: Arc<ChatStore>,
    capability_store: Arc<BotCapabilityStore>,
    catalog: DesktopBotCatalog,
    managed_workspace: Arc<BotManagedWorkspaceCore>,
    stores: Arc<PortableConfigStores>,
    inventory_leases: Arc<BotRuntimeInventoryLeaseRegistry>,
) -> BotRuntimeAuthorityResolver {
    let revalidate_workspace = Arc::clone(&managed_workspace);
    create_bot_runtime_authority_resolver(BotRuntimeAuthorityDependencies {
        get_bot: Arc::new(move |bot_id| bot_store.get(bot_id).map_err(|e| e.to_string())),
        get_chat: Arc::new(move |chat_id| {
            let chat = chats.get(chat_id).map_err(|e| e.to_string())?;
            Ok(chat.map(|chat| {
                let text = |key: &str| chat.get(key).and_then(aiden_json::Value::as_str).map(str::to_owned);
                BotRuntimeChatRecord {
                    id: text("id").unwrap_or_default(),
                    bot_id: text("botId"),
                    workspace_id: text("workspaceId"),
                    provider_id: text("providerId").unwrap_or_default(),
                    model: text("model").unwrap_or_default(),
                }
            }))
        }),
        capability_store,
        snapshot_for_runtime: Arc::new(move |input: BotRuntimeCatalogSnapshotInput| {
            let retained: Vec<(String, String)> =
                input.retained_providers.into_iter().map(|r| (r.source_provider_id, r.source_model_id)).collect();
            catalog.runtime_snapshot(Some(&input.bot_id), input.retained_bindings.as_deref(), &retained)
        }),
        resolve_managed_workspace: Arc::new(move |bot_id| managed_workspace.resolve(bot_id).map_err(|e| e.to_string())),
        revalidate_managed_workspace: Arc::new(move |resolution| {
            revalidate_workspace.revalidate(resolution).map_err(|e| e.to_string())
        }),
        inventory_leases: Some(inventory_leases),
        skills_enabled: Some(Arc::new(move || {
            bot_settings(&stores).map(|settings| settings.skills_enabled != Some(false)).map_err(|e| e.to_string())
        })),
        notice_required_message: None,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use aiden_bots::capability::authority::{BotAuthorityOptions, bot_capability_authority_account_for_canonical_root};
    use aiden_bots::capability::authority_item::{BotCapabilityAuthorityCommand, BotCapabilityCommandResult};

    use super::{build_bot_capability_authorities, canonical_service_dir, skips_capability_anchor};

    #[test]
    fn the_anchor_is_filed_under_the_same_path_before_and_after_its_folder_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("real")).expect("real home");
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("home")).expect("linked home");
        let service_dir = dir.path().join("home").join("profile").join("bot-service");
        let first_launch = canonical_service_dir(&service_dir);
        std::fs::create_dir_all(&service_dir).expect("service folder");
        assert_eq!(canonical_service_dir(&service_dir), first_launch);
        assert_eq!(first_launch, std::fs::canonicalize(&service_dir).expect("canonical"));
    }

    #[test]
    fn capability_authority_selects_keychain_on_darwin_and_secret_service_on_linux() {
        assert!(
            skips_capability_anchor(&aiden_core::EnvSnapshot::empty()),
            "unit tests must never touch host Keychain"
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let account = bot_capability_authority_account_for_canonical_root(&dir.path().to_string_lossy())
            .expect("canonical root account");

        let darwin_calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let darwin_calls_ref = Arc::clone(&darwin_calls);
        let darwin_cmd: BotCapabilityAuthorityCommand = Arc::new(move |args, _stdin| {
            darwin_calls_ref.lock().unwrap().push(args.join(" "));
            Ok(BotCapabilityCommandResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() })
        });
        let darwin_opts =
            BotAuthorityOptions::new(account.clone()).with_command(darwin_cmd).with_keychain_exists(Arc::new(|_| true));
        let darwin = build_bot_capability_authorities(dir.path(), "darwin", Some(darwin_opts));
        drop(darwin.anchor.load());
        assert!(
            !darwin_calls.lock().unwrap().is_empty(),
            "darwin authority must dispatch through the Keychain command transport"
        );

        let linux_calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let linux_calls_ref = Arc::clone(&linux_calls);
        let linux_cmd: BotCapabilityAuthorityCommand = Arc::new(move |args, _stdin| {
            linux_calls_ref.lock().unwrap().push(args.join(" "));
            Ok(BotCapabilityCommandResult { exit_code: Some(0), stdout: String::new(), stderr: String::new() })
        });
        let linux_opts = BotAuthorityOptions::new(account).with_command(linux_cmd);
        let linux = build_bot_capability_authorities(dir.path(), "linux", Some(linux_opts));
        drop(linux.anchor.load());
        assert!(
            !linux_calls.lock().unwrap().is_empty(),
            "linux authority must dispatch through the Secret Service command transport"
        );
    }

    #[test]
    fn desktop_catalog_reads_real_mcp_servers_skills_web_search_and_subagents() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = crate::app::AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let skill_file = paths.config_dir.join("skills").join("daily-triage").join("SKILL.md");
        std::fs::create_dir_all(skill_file.parent().expect("skill parent")).expect("mkdir");
        std::fs::write(
            &skill_file,
            "---\nname: daily-triage\ndescription: \"Triage incoming notes\"\n---\n\nSort notes.\n",
        )
        .expect("write skill");

        let env = crate::app::LaunchEnv {
            platform: aiden_core::Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let mut app = crate::app::App::new(paths, env);
        crate::providers::save_provider(
            &app.services.stores,
            &aiden_provider_prefs::types::Provider {
                id: "custom:box".to_owned(),
                kind: "openai".to_owned(),
                label: "Box".to_owned(),
                base_url: "http://127.0.0.1:8080/v1".to_owned(),
                models: vec!["local-model".to_owned()],
                default_model: Some("local-model".to_owned()),
                deployment: Some("local".to_owned()),
                ..Default::default()
            },
        )
        .expect("save provider");
        app.reload_providers();

        // Write a configured (disabled so no subprocess/network is attempted) MCP server into portable.json.
        app.services
            .stores
            .portable
            .update(
                |portable| {
                    portable.as_object_mut().expect("portable obj").insert(
                        "mcpServers",
                        aiden_json::json!([{
                            "id": "linear-srv",
                            "name": "Linear",
                            "transport": "stdio",
                            "command": "linear-mcp",
                            "args": [],
                            "enabled": false
                        }]),
                    );
                    Ok(())
                },
                &|| true,
                None,
            )
            .expect("save portable");

        // Enable anonymous Exa web search in settings.json.
        app.services
            .stores
            .settings
            .update(
                |settings_doc| {
                    if settings_doc.get("settings").and_then(aiden_json::Value::as_object).is_none() {
                        settings_doc
                            .as_object_mut()
                            .expect("root obj")
                            .insert("settings".to_owned(), aiden_json::json!({}));
                    }
                    settings_doc
                        .as_object_mut()
                        .expect("root obj")
                        .get_mut("settings")
                        .and_then(aiden_json::Value::as_object_mut)
                        .expect("settings obj")
                        .insert("exaEnabled".to_owned(), aiden_json::Value::Bool(true));
                    Ok(())
                },
                &|| true,
                None,
            )
            .expect("save settings");

        // Before PiRuntime is attached, subagents are not yet available.
        let runtime = &app.services.bots.runtime;
        runtime.app_service.initialize().expect("init");
        let before = runtime.capability_catalog_snapshot().expect("snapshot before pi");
        assert!(
            before.catalog.connections.iter().any(|c| c.label == "Linear"),
            "configured MCP server must appear in catalog: {:?}",
            before.catalog.connections
        );
        assert!(
            before.catalog.skills.iter().any(|s| s.label == "daily-triage" && s.available),
            "discovered disk skill must appear in catalog: {:?}",
            before.catalog.skills
        );
        assert!(
            before.resources.other_capabilities.iter().any(|o| o.kind == "web" && o.option.available),
            "enabled web search must be available in catalog: {:?}",
            before.resources.other_capabilities
        );
        assert!(
            before.resources.other_capabilities.iter().any(|o| o.kind == "subagents" && !o.option.available),
            "subagents stay unavailable until PiRuntime is ready"
        );

        // Once PiRuntime is attached and a subagent-eligible provider is configured, subagents become available.
        let pi = crate::turns::generation::PiRuntime::new(
            app.env.clock.clone(),
            app.services.providers.clone(),
            crate::providers::credential_source(app.services.provider_services.clone()),
            None,
        );
        app.services.bots.set_pi_runtime(pi);
        let after = runtime.capability_catalog_snapshot().expect("snapshot after pi");
        assert!(
            after.resources.other_capabilities.iter().any(|o| o.kind == "subagents" && o.option.available),
            "subagents must become available once PiRuntime and a provider are ready: {:?}",
            after.resources.other_capabilities
        );
    }
}
