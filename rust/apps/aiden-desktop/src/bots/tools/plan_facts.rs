//! What a Bot's plans read and check (`createBotPlanAuthority` and `configureBotPlanAuthority` in
//! `main/services/bot-runtime/bot-session-main.ts`, and `plans-main.ts`): the tools it has, its folders
//! and its rules, when it proposes a plan, when the person approves it and before each covered call.

use aiden_bot_runtime::tools::to_serde;
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_bots::plans::domain as plans;
use aiden_bots::plans::{BotPlanAuthority, BotPlanAuthorityDeps, BotPlansOptions, PlanSignal};

use super::*;
use crate::bots::execution_issues::ServicesSlot;

const APPROVAL_UNAVAILABLE: &str = "Bot plan approval is unavailable.";

/// The profile's plans. An approved one covers a call only while the Bot, its access, its rules and
/// its tools are what the person saw; the folder access it gave ends with it.
pub(in crate::bots) fn bot_plans(profile_dir: PathBuf, bot_store: Arc<BotStore>, services: ServicesSlot) -> BotPlans {
    let revoking = Arc::clone(&services);
    BotPlans::new(BotPlansOptions::new(
        profile_dir,
        move |bot_id| Ok(bot_store.get(bot_id).ok().flatten().is_some()),
        move |bot_id, proposal| {
            let (ctx, services) = services.get().ok_or_else(|| PlanError::new(APPROVAL_UNAVAILABLE))?;
            let sources = DesktopBotToolSources::new(ctx, services);
            sources.plan_authority().map_err(PlanError::new)?.revalidate(bot_id, proposal)
        },
        move |bot_id, plan_id| {
            let Some((ctx, services)) = revoking.get() else { return };
            match DesktopBotToolSources::new(ctx, services).plan_authority() {
                Ok(authority) => authority.revoke_access(bot_id, plan_id),
                Err(error) => eprintln!("aiden-desktop: The folder access of a Bot's plan did not end. {error}"),
            }
        },
    ))
}

impl crate::bots::runtime::DesktopBotRuntime {
    /// What a proposed plan is checked against, as `propose_plan` and the person's approval do.
    ///
    /// # Errors
    /// This computer's home folder is unknown.
    pub fn plan_authority(&self) -> Result<Arc<BotPlanAuthority>, String> {
        DesktopBotToolSources::new(self.tool_ctx.clone(), Arc::clone(&self.services)).plan_authority()
    }
}

impl DesktopBotToolSources {
    /// What this Bot's tools are now, for its calls and for its plans.
    pub(super) fn tool_facts(
        &self,
        bot_id: &str,
        authority: &BotRuntimeEffectiveAuthority,
    ) -> Result<BotToolFacts, String> {
        let authority = authority.clone();
        let file_locations = bot_file_locations(&authority, &self.ctx.profile_dir)?.len();
        let has_computer =
            Self::has_other_capability(&authority, "computer") && self.ctx.bot_computers.bot_can_use_computer(bot_id);
        let catalog_ctx = self.ctx.clone();
        let catalog_bot = bot_id.to_owned();
        let catalog_authority = authority.clone();
        let services_mcp = Arc::clone(&self.services);
        let mcp_bot = bot_id.to_owned();
        let services_live = Arc::clone(&self.services);
        let live_bot = bot_id.to_owned();
        let skills_ctx = self.ctx.clone();
        let skills_bot = bot_id.to_owned();
        let (skills_authority, skill_reviews) = (authority.clone(), self.services.skill_reviews.clone());
        Ok(create_bot_tool_facts(BotToolFactsInput {
            supports_images: self.ctx.supports_images(&authority),
            authority,
            file_locations,
            has_computer,
            catalog: Arc::new(move || {
                let snapshot = catalog_ctx
                    .catalog
                    .runtime_snapshot(Some(&catalog_bot), None, &[])
                    .map_err(|error| error.to_string())?;
                let mut connections = snapshot.resources.connections;
                for synthesized in synthesized_connection_resources(&catalog_authority) {
                    if !connections.iter().any(|connection| {
                        connection.source_id == synthesized.source_id
                            && connection.connection_fingerprint == synthesized.connection_fingerprint
                    }) {
                        connections.push(synthesized);
                    }
                }
                let mut skills = snapshot.resources.skills;
                for synthesized in synthesized_skill_resources(&catalog_authority) {
                    if !skills.iter().any(|skill| {
                        skill.source_id == synthesized.source_id
                            && skill.content_fingerprint == synthesized.content_fingerprint
                    }) {
                        skills.push(synthesized);
                    }
                }
                Ok(BotToolCatalog { connections, skills })
            }),
            mcp_tools: Arc::new(move || {
                Ok(locked(&services_mcp.mcp_metadata).get(&mcp_bot).cloned().unwrap_or_default())
            }),
            live_mcp_tools: Arc::new(move || {
                let metadata = locked(&services_live.mcp_metadata).get(&live_bot).cloned().unwrap_or_default();
                Ok(metadata
                    .iter()
                    .filter_map(|tool| {
                        tool.descriptor
                            .as_ref()
                            .map(|descriptor| (tool.name.clone(), mcp_tool_descriptor_remote(descriptor)))
                    })
                    .collect())
            }),
            skills: Arc::new(move || bot_skills_facts(&skills_ctx, &skill_reviews, &skills_bot, &skills_authority)),
        }))
    }

    /// Plans read the same admission, folders and run grants as the tools do.
    pub(super) fn plan_authority(&self) -> Result<Arc<BotPlanAuthority>, String> {
        let home = self.ctx.home()?;
        let admit_ctx = self.ctx.clone();
        let tools = Self::new(self.ctx.clone(), Arc::clone(&self.services));
        let rules = Arc::clone(&self.ctx.rule_store);
        let clock = Arc::clone(&self.ctx.clock);
        let targets = plan_target_deps(home.clone(), self.ctx.profile_dir.clone(), self.ctx.config_dir.clone());
        let roots = self.ctx.profile_dir.clone();
        Ok(Arc::new(BotPlanAuthority::new(BotPlanAuthorityDeps {
            admit: Arc::new(move |bot_id| plan_admission(admit_ctx.admit(bot_id).map_err(PlanError::new)?)),
            facts: Arc::new(move |bot_id, admission| {
                let facts = tools.tool_facts(bot_id, &runtime_authority_of(admission)?).map_err(PlanError::new)?;
                Ok(plan_facts(admission.authority.clone(), facts))
            }),
            rules: Arc::new(move |id| rules.rules(id).map_err(|e| PlanError::new(e.to_string()))),
            locations: Arc::new(move |admission| {
                plan_file_locations(&runtime_authority_of(admission)?, &roots).map_err(PlanError::new)
            }),
            resolve_target: Arc::new(move |path| plans::resolve_bot_access_target(path, &targets)),
            run_access: Arc::new(SharedPlanRunAccess(Arc::clone(&self.services.run_access))),
            now: Some(Arc::new(move || clock.now_ms())),
            home_directory: Some(Arc::new(move || home.clone())),
        })))
    }
}

/// The plans crate reads its own copy of the authority type; both serialize to the TS shape.
fn runtime_authority_of(admission: &plans::BotAdmission) -> Result<BotRuntimeEffectiveAuthority, PlanError> {
    serde_json::from_value(admission.authority.to_json()).map_err(|e| PlanError::new(e.to_string()))
}

fn plan_admission(admitted: BotRuntimeAuthorityAdmission) -> Result<plans::BotAdmission, PlanError> {
    let snapshot = serde_json::to_value(&admitted.authority).and_then(serde_json::from_value);
    let snapshot = match snapshot {
        Ok(snapshot) => snapshot,
        Err(error) => {
            admitted.release();
            return Err(PlanError::new(error.to_string()));
        }
    };
    let admitted = Arc::new(admitted);
    let released = Arc::clone(&admitted);
    Ok(plans::BotAdmission::new(
        snapshot,
        PlanSignal::new(),
        move || released.release(),
        move || admitted.revalidate_before_effect().map_err(|e| PlanError::new(e.message)),
    ))
}

/// The same facts for the plans crate, which has its own copy of these types.
fn plan_facts(authority: plans::BotAuthoritySnapshot, facts: BotToolFacts) -> plans::BotToolFacts {
    let failed = |error: BotError| PlanError::new(error.message().to_owned());
    let (tools, server) = (facts.mcp_tools, facts.mcp_tool_server);
    let descriptor = facts.mcp_tool_descriptor.map(|read| {
        let read: plans::McpDescriptorFn = Arc::new(move |name| Ok(read(name).map_err(failed)?.map(plan_descriptor)));
        read
    });
    let server = server.map(|server| {
        let server: plans::McpServerFn = Arc::new(move |name| server(name).map_err(failed));
        server
    });
    plans::BotToolFacts::new(authority, facts.supports_images, facts.file_locations as i64, facts.has_computer)
        .with_mcp_tools_fn(Arc::new(move || {
            let grants = tools().map_err(failed)?;
            let grants = serde_json::to_value(grants).and_then(serde_json::from_value);
            grants.map_err(|error| PlanError::new(error.to_string()))
        }))
        .with_mcp_tool_descriptor(descriptor)
        .with_mcp_tool_server(server)
}

fn plan_descriptor(tool: BotMcpRemoteTool) -> plans::McpToolDescriptor {
    let annotations = tool.annotations.as_ref().map(to_serde);
    plans::McpToolDescriptor {
        name: tool.name,
        input_schema: tool.input_schema.as_ref().map(to_serde).unwrap_or_default(),
        annotations: annotations.and_then(|annotations| serde_json::from_value(annotations).ok()),
        description: tool.description,
    }
}
