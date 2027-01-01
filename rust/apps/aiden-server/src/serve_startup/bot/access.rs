//! What one durable Bot on `aiden serve` may use now: its folders, command line, connections, skills
//! and helpers, made from its admission each time (`tools` in `packages/cli/src/bots.ts:452-617`).

use aiden_bot_runtime::tools::command_output::BotCommandOutput;
use aiden_bots::capability::bindings::BoundBotCustomSelection;
use aiden_bots::capability::catalog_core::BotCapabilityCatalogSnapshot;
use aiden_bots::capability::shared::bot_full_computer_label;
use aiden_bots::file_tool_router::cli_bot_protected_roots;
use aiden_bots::runtime_authority::BotRuntimeProviderAuthority;
use aiden_bots::tool_authority::exact_bot_mcp_tool_names;
use aiden_mcp::identity::{McpAgentTool, McpAgentToolIdentity, has_mcp_agent_tool_name_shape};
use aiden_remote_host::handles::{SystemFilesystem, verify_approved_root_identity};
use aiden_tools::foreground::ReadScope;
use futures_util::stream::{StreamExt, TryStreamExt};

use super::super::*;
use super::authority::AdmittedBot;
use super::connections::unavailable;
use super::inventory::{approved_root_fingerprint, approved_roots, blocking_here};

/// `MAX_CONCURRENT_BOT_MCP_LOADS`.
pub(super) const CONNECTIONS_AT_ONCE: usize = 4;
const SKILL_GONE: &str = "A selected Bot skill changed or became unavailable.";

/// A skill the Bot may read.
#[derive(Clone)]
pub(in crate::serve_startup) struct BotSkill {
    pub(in crate::serve_startup) source_id: String,
    pub(in crate::serve_startup) tool_name: String,
    pub(in crate::serve_startup) label: String,
    pub(in crate::serve_startup) description: String,
    pub(in crate::serve_startup) instructions: String,
}

/// Everything one Bot may use, for as long as its admission holds.
pub(in crate::serve_startup) struct BotAccess {
    pub(in crate::serve_startup) admitted: Arc<AdmittedBot>,
    /// File tools, `run_command` and `web_search`.
    pub(in crate::serve_startup) specs: Vec<ToolSpec>,
    /// What `run_command` of `specs` prints.
    pub(in crate::serve_startup) printed: BotCommandOutput,
    pub(in crate::serve_startup) mcp: Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)>,
    pub(in crate::serve_startup) skills: Vec<BotSkill>,
    /// The provider and model that read images.
    pub(in crate::serve_startup) vision: Option<BotRuntimeProviderAuthority>,
    pub(in crate::serve_startup) subagents: bool,
}

impl BotAccess {
    /// Whether the Bot holds the tool `name`, connections aside.
    pub(in crate::serve_startup) fn offers(&self, name: &str) -> bool {
        self.specs.iter().any(|spec| spec.name == name)
            || self.skills.iter().any(|skill| skill.tool_name == name)
            || (name == "inspect_image" && self.vision.is_some())
            || (name == "subagent" && self.subagents)
    }
}

impl CliBots {
    fn env_pairs(&self) -> Vec<(String, String)> {
        self.env.iter().map(|(key, value)| (key.to_owned(), value.to_owned())).collect()
    }

    /// What `bot_id` may use now. With `wanted` only the part that holds that tool is looked up.
    pub(in crate::serve_startup) async fn bot_access(
        &self,
        bot_id: &str,
        wanted: Option<&str>,
    ) -> Result<BotAccess, String> {
        self.access_of(self.authority.admit(bot_id)?, wanted).await
    }

    /// What this admission lets its Bot use, as [`Self::bot_access`] says it.
    pub(in crate::serve_startup) async fn access_of(
        &self,
        admitted: Arc<AdmittedBot>,
        wanted: Option<&str>,
    ) -> Result<BotAccess, String> {
        let (connection, skill) =
            (wanted.map(has_mcp_agent_tool_name_shape), wanted.map(|name| name.starts_with("skill_")));
        let (mut specs, printed) = (Vec::new(), BotCommandOutput::default());
        if connection != Some(true) && skill != Some(true) {
            specs = self.granted_places(admitted.authority(), &printed)?;
            if admitted.holds("web") && wanted.is_none_or(|name| name == "web_search") {
                let web = serve_web_search_tool(&self.agent_dir.join("web-search.json"), &self.env_pairs());
                specs.push(web.ok_or("Selected Web Search service is unavailable.")?);
            }
        }
        let authority = admitted.authority();
        let (needs_mcp, needs_skills) = (connection != Some(false), skill != Some(false));
        let (mut mcp, mut skills) = (Vec::new(), Vec::new());
        if (needs_mcp && !authority.connections.is_empty()) || (needs_skills && !authority.skills.is_empty()) {
            let offered = self.offered_to(authority)?;
            if needs_mcp {
                mcp = self.granted_connections(authority, &offered).await?;
            }
            if needs_skills {
                skills = self.granted_skills(authority, &offered)?;
            }
        }
        let (vision, subagents) = (authority.vision_provider.clone(), admitted.holds("subagents"));
        admitted.revalidate()?;
        Ok(BotAccess { admitted, specs, printed, mcp, skills, vision, subagents })
    }

    /// The catalog of now, with what the Bot holds already.
    fn offered_to(&self, authority: &BotRuntimeEffectiveAuthority) -> Result<BotCapabilityCatalogSnapshot, String> {
        blocking_here(|| {
            let bot_id = &authority.bot_id;
            let held = self.capability_store.get_bot_binding(bot_id).map_err(|error| error.to_string())?;
            let models = std::iter::once(&authority.provider).chain(authority.vision_provider.as_ref());
            let models: Vec<BotRetainedProvider> = models
                .map(|model| BotRetainedProvider {
                    source_provider_id: model.source_provider_id.clone(),
                    source_model_id: model.source_model_id.clone(),
                })
                .collect();
            let held: Vec<BoundBotCustomSelection> = held.into_iter().collect();
            self.catalog.runtime_snapshot(Some(bot_id), &held, &models).map_err(|error| error.to_string())
        })
    }

    /// The Bot's file tools over the folders it holds, and its command line.
    fn granted_places(
        &self,
        authority: &BotRuntimeEffectiveAuthority,
        printed: &BotCommandOutput,
    ) -> Result<Vec<ToolSpec>, String> {
        let working_dir = PathBuf::from(&authority.working_directory);
        let mut locations: Vec<BotFileToolLocation> = Vec::new();
        if authority.files.bot_home {
            let home = &authority.managed_home.incarnation;
            locations.push(BotFileToolLocation {
                id: "builtin.bot_home.v1".to_owned(),
                label: "Bot folder".to_owned(),
                root: working_dir.clone(),
                expected_identity: Some(PinnedWorkspaceRootIdentity {
                    device: home.device.clone(),
                    inode: home.inode.clone(),
                }),
                access: None,
            });
        }
        if let Some(everything) = &authority.files.full_mac {
            locations.push(BotFileToolLocation {
                id: everything.source_id.clone(),
                label: bot_full_computer_label(None),
                root: PathBuf::from("/"),
                expected_identity: None,
                access: None,
            });
        }
        if !authority.files.approved_locations.is_empty() {
            let approved = approved_roots(&self.agent_dir)?;
            for grant in &authority.files.approved_locations {
                let root = approved.iter().find(|root| root.id == grant.source_id);
                let root = root.ok_or("The approved Bot folder is unavailable.")?;
                // A remount can renumber the volume; the tool pin uses the live device.
                let live = verify_approved_root_identity(&SystemFilesystem, root, &self.agent_dir.to_string_lossy());
                let live = live.filter(|_| approved_root_fingerprint(root) == grant.scope_fingerprint);
                let live = live.ok_or("The approved Bot folder changed.")?;
                locations.push(BotFileToolLocation {
                    id: root.id.clone(),
                    label: root.label.clone(),
                    root: PathBuf::from(live.root),
                    expected_identity: Some(PinnedWorkspaceRootIdentity { device: live.device, inode: live.inode }),
                    access: None,
                });
            }
        }
        let mut specs = match locations.split_first() {
            None => Vec::new(),
            Some((first, more)) => build_bot_file_tools(BotFileToolRouterOptions {
                default_location: first.clone(),
                additional_locations: more.to_vec(),
                late_location: None,
                late_locations: Vec::new(),
                protected_roots: Some(self.bot_protected_roots(&working_dir)),
                temporary_private_roots: None,
                on_write: None,
                reads: ReadScope::owned_by(format!("bot:{}", authority.bot_id)),
            })?,
        };
        if authority.shell.enabled {
            let mut options = CodingToolsOptions::new(self.env_pairs(), Arc::clone(&self.clock));
            options.on_command_output = Some(printed.observer());
            let coding = build_pinned_coding_tools(&working_dir, options, None).map_err(|error| error.message)?;
            specs.extend(coding.into_iter().find(|tool| tool.name == "run_command"));
        }
        Ok(specs)
    }

    /// Where no file tool of a Bot goes: Aiden's own files, whatever else the Bot may reach.
    fn bot_protected_roots(&self, home: &Path) -> Arc<dyn Fn() -> Vec<BotFileToolProtectedRoot> + Send + Sync> {
        let (agent_dir, home) = (self.agent_dir.clone(), home.to_path_buf());
        let user_home = aiden_profile::home_dir(&self.env).unwrap_or_else(|| agent_dir.clone());
        let config_dir = aiden_profile::aiden_config_dir(&self.env, &user_home);
        let config_dir = config_dir.unwrap_or_else(|_| user_home.join(".aiden"));
        Arc::new(move || {
            let mut roots = cli_bot_protected_roots(&agent_dir, &config_dir);
            // main names the files; everything else in the profile is Aiden's too.
            roots
                .push(BotFileToolProtectedRoot::WithExceptions { root: agent_dir.clone(), except: vec![home.clone()] });
            roots
        })
    }

    /// The connection tools the Bot holds and that are still the tools the person granted. The grant is
    /// never taken from what a server says now.
    async fn granted_connections(
        &self,
        authority: &BotRuntimeEffectiveAuthority,
        offered: &BotCapabilityCatalogSnapshot,
    ) -> Result<Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)>, String> {
        let granted: HashSet<&str> = authority.connections.iter().map(|grant| grant.source_id.as_str()).collect();
        if granted.is_empty() {
            return Ok(Vec::new());
        }
        let servers = self.host.mcp.offered_servers().await.into_iter();
        let servers = servers.filter(|server| server["id"].as_str().is_some_and(|id| granted.contains(id)));
        let loads = servers.map(|server| async move {
            self.host.mcp.agent_tools(&server).await.map_err(|reason| unavailable(&server, &reason))
        });
        let loaded = futures_util::stream::iter(loads).buffered(CONNECTIONS_AT_ONCE).try_collect::<Vec<_>>().await?;
        let handles: Vec<McpAgentToolHandle> = loaded.into_iter().flatten().collect();
        let built: Vec<McpAgentTool> = handles
            .iter()
            .map(|handle| McpAgentTool {
                name: handle.name.clone(),
                identity: Some(McpAgentToolIdentity {
                    server_id: handle.server_id.clone(),
                    tool_name: handle.remote_descriptor.name.clone(),
                }),
                ..McpAgentTool::default()
            })
            .collect();
        let mut names = exact_bot_mcp_tool_names(authority, &offered.resources.connections, &built)?;
        let held = handles.into_iter().filter_map(|handle| {
            let grant = names.remove(&handle.name)?;
            bot_mcp_live_tool_matches_grant(&grant, Some(&handle.remote_descriptor)).then_some((handle, grant))
        });
        Ok(held.collect())
    }

    fn granted_skills(
        &self,
        authority: &BotRuntimeEffectiveAuthority,
        offered: &BotCapabilityCatalogSnapshot,
    ) -> Result<Vec<BotSkill>, String> {
        if authority.skills.is_empty() {
            return Ok(Vec::new());
        }
        let current = blocking_here(|| self.skills.list(Some(&authority.bot_id)))?;
        let mut held = Vec::with_capacity(authority.skills.len());
        for grant in &authority.skills {
            let published = offered.resources.skills.iter().any(|skill| {
                skill.option.available
                    && skill.source_id == grant.source_id
                    && skill.exact_fingerprint == grant.exact_fingerprint
            });
            let skill = current.iter().find(|skill| skill.source_id == grant.source_id && skill.available);
            let skill = skill.filter(|_| published).ok_or(SKILL_GONE)?;
            held.push(BotSkill {
                source_id: skill.source_id.clone(),
                tool_name: self.skills.tool_name(&skill.source_id)?,
                label: skill.label.clone(),
                description: skill.description.clone(),
                instructions: skill.instructions.clone(),
            });
        }
        Ok(held)
    }

    /// What the skill tells the Bot, if it still says what the Bot was offered.
    pub(in crate::serve_startup) fn read_skill(&self, bot_id: &str, offered: &BotSkill) -> Result<String, String> {
        let current = blocking_here(|| self.skills.list(Some(bot_id)))?;
        let same = current.into_iter().any(|skill| {
            skill.source_id == offered.source_id
                && skill.instructions == offered.instructions
                && skill.label == offered.label
                && skill.description == offered.description
        });
        if same { Ok(offered.instructions.clone()) } else { Err("Bot skill changed before invocation.".to_owned()) }
    }

    /// A model of the Bot's admission, with the credentials it has now.
    pub(in crate::serve_startup) fn admitted_model(
        &self,
        admitted: &Arc<AdmittedBot>,
        model: &BotRuntimeProviderAuthority,
    ) -> Result<ResolvedCliRuntime, String> {
        blocking_here(|| {
            let runtime = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone())?;
            let held = Arc::clone(admitted);
            runtime.bind_authority(Arc::new(move || held.revalidate()));
            runtime.resolve_runtime_for_provider_or_custom(&model.source_provider_id, &model.source_model_id)
        })
    }
}
