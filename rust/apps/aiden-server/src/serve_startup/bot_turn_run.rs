//! One turn of a durable Bot on `aiden serve`: what the Bot may use, and its rounds with the model.

use super::routine_host::BotTurnRoutineTools;
use super::*;
use crate::bot_sessions::{BotInput, Session, by_hook, hook_entry};

pub(super) struct DurableTurnParams<'a> {
    pub(super) bot_id: &'a str,
    pub(super) bot: &'a Value,
    pub(super) grant: &'a Value,
    pub(super) input: &'a BotInput,
    pub(super) cancel: &'a CancellationToken,
}

pub(super) struct DurableTurnError {
    pub(super) message: String,
    /// The provider refused or broke off, not Aiden.
    pub(super) model_error: bool,
    /// What the model wrote before it broke off.
    pub(super) partial_text: String,
}

impl DurableTurnError {
    fn of_model(message: String) -> Self {
        Self { message, model_error: true, partial_text: String::new() }
    }
}

impl From<String> for DurableTurnError {
    fn from(message: String) -> Self {
        Self { message, model_error: false, partial_text: String::new() }
    }
}

/// How many requests a turn makes before it answers.
const MAX_ROUNDS: usize = 16;

/// Adds `text` to the newest message the model reads as the person's.
fn add_to_last_user_message(messages: &mut [Message], text: String) {
    let newest = messages.iter_mut().rev().find_map(|message| match message {
        Message::User(user) => Some(user),
        _ => None,
    });
    let Some(user) = newest else { return };
    let mut blocks = match std::mem::replace(&mut user.content, MessageContent::Blocks(Vec::new())) {
        MessageContent::Text(said) => vec![Content::text(said)],
        MessageContent::Blocks(blocks) => blocks,
    };
    blocks.push(Content::text(text));
    user.content = MessageContent::Blocks(blocks);
}

impl CliBots {
    /// Answers one message, writing each step to the Bot's session as it is done. A turn that was cut
    /// short goes on after its last finished step.
    pub(super) async fn execute_durable_turn(
        self: &Arc<Self>,
        params: DurableTurnParams<'_>,
    ) -> Result<(), DurableTurnError> {
        let DurableTurnParams { bot_id, bot, grant, input, cancel } = params;
        let request_id = input.request_id.as_deref();
        let submission_id = input.submission_id.as_str();
        let history = self.sessions.read(bot_id, Session::all_entries)?;
        let (provider_id, model_id, resolved) = self.resolve_bound_bot_model(bot_id, bot)?;
        let bot_name = bot.get("name").and_then(Value::as_str);
        let instructions = bot.get("instructions").and_then(Value::as_str).unwrap_or("");
        let run_id_for_spend = request_id.filter(|rid| rid.starts_with("routine:"));
        let is_local_model = matches!(provider_id.as_str(), "ollama" | "lmstudio");
        let auth_type = self.provider_auth_type(&provider_id);

        // 1. Assemble strictly verified authority grants (file locations, shell, MCP, skills,
        //    web_search, vision, subagents, approvals). NEVER fall back to ungranted write/shell!
        let has_explicit_grant = is_explicit_grant(grant);
        let policy = self.capability_store.get_bot_policy(bot_id).ok();
        let policy_binding = self.capability_store.get_bot_binding(bot_id).ok().flatten();
        let policy_custom = policy.as_ref().and_then(|p| p.custom.as_ref());
        let read_only = grant.get("readOnly").and_then(Value::as_bool).unwrap_or(false);
        let allowed_tools: Option<HashSet<String>> = bot
            .get("allowedTools")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .filter(|set: &HashSet<String>| !set.is_empty());

        // Shell is NEVER enabled unless explicitly granted!
        let shell_enabled = match grant.get("shell") {
            Some(Value::Bool(v)) => *v,
            Some(Value::Object(obj)) => obj.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            _ => !has_explicit_grant && policy_custom.is_some_and(|c| c.shell_enabled),
        };

        let bot_home_dir = self.bot_workspace_dir(bot_id);
        let mut locations: Vec<BotFileToolLocation> = Vec::new();
        let mut seen_location_ids: HashSet<String> = HashSet::new();
        let mut seen_location_roots: HashSet<PathBuf> = HashSet::new();

        let bot_home_granted = match grant.get("botHome").and_then(Value::as_bool) {
            Some(v) => v,
            None if has_explicit_grant => false,
            None => {
                if policy.as_ref().is_some_and(|p| p.access_mode == "custom") {
                    policy_custom.is_some_and(|c| c.file_scope_ids.iter().any(|id| id == "builtin.bot_home.v1"))
                } else {
                    bot.get("accessMode").and_then(Value::as_str) != Some("none")
                }
            }
        };
        if bot_home_granted {
            ensure_private_dir_0700(&bot_home_dir)?;
            let canonical_home = fs::canonicalize(&bot_home_dir).unwrap_or_else(|_| bot_home_dir.clone());
            let home_id = pin_dir_identity(&canonical_home);
            seen_location_ids.insert("builtin.bot_home.v1".to_owned());
            seen_location_roots.insert(canonical_home.clone());
            locations.push(BotFileToolLocation {
                id: "builtin.bot_home.v1".to_owned(),
                label: "Bot folder".to_owned(),
                root: canonical_home,
                expected_identity: home_id,
                access: Some(if read_only { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
            });
        }

        let full_mac_granted = match grant.get("fullMac").and_then(Value::as_bool) {
            Some(v) => v,
            None => {
                !has_explicit_grant
                    && policy_custom.is_some_and(|c| c.file_scope_ids.iter().any(|id| id == "builtin.full_mac.v1"))
            }
        };
        if full_mac_granted {
            let root = PathBuf::from("/");
            if seen_location_ids.insert("builtin.full_mac.v1".to_owned()) && seen_location_roots.insert(root.clone()) {
                locations.push(BotFileToolLocation {
                    id: "builtin.full_mac.v1".to_owned(),
                    label: "This computer".to_owned(),
                    root,
                    expected_identity: None,
                    access: Some(if read_only { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
                });
            }
        }

        // Explicitly granted external folders (each verified & pinned to its live device/inode).
        if let Some(folders) = grant.get("folders").and_then(Value::as_array) {
            for (idx, folder) in folders.iter().enumerate() {
                let (path_str, folder_ro, label_opt, id_opt) = match folder {
                    Value::String(s) => (Some(s.as_str()), read_only, None, None),
                    Value::Object(obj) => {
                        let p = obj.get("path").and_then(Value::as_str);
                        let ro = read_only
                            || obj.get("readOnly").and_then(Value::as_bool).unwrap_or(false)
                            || obj.get("access").and_then(Value::as_str) == Some("read");
                        let lbl = obj.get("label").and_then(Value::as_str);
                        let fid = obj.get("id").and_then(Value::as_str);
                        (p, ro, lbl, fid)
                    }
                    _ => (None, read_only, None, None),
                };
                let Some(p) = path_str.filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                let canonical = fs::canonicalize(p).map_err(|_| format!("Granted Bot folder is unavailable: {p}"))?;
                let loc_id = id_opt.map(ToOwned::to_owned).unwrap_or_else(|| format!("folder.{idx}"));
                if seen_location_ids.insert(loc_id.clone()) && seen_location_roots.insert(canonical.clone()) {
                    locations.push(BotFileToolLocation {
                        id: loc_id,
                        label: label_opt.unwrap_or("Granted folder").to_owned(),
                        root: canonical.clone(),
                        expected_identity: pin_dir_identity(&canonical),
                        access: Some(if folder_ro { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
                    });
                }
            }
        }

        // Approved locations from remote.json (verified against stored device/inode identity and
        // `scopeFingerprint` covering `{device, inode, policyRevision}`).
        let mut approved_loc_ids: Vec<String> = Vec::new();
        let mut expected_loc_fingerprints: HashMap<String, String> = HashMap::new();
        if let Some(binding) = policy_binding.as_ref() {
            for scope in &binding.file_scopes {
                expected_loc_fingerprints.insert(scope.source_id.clone(), scope.scope_fingerprint.clone());
            }
        }
        if let Some(fps) = grant.get("approvedLocationFingerprints").and_then(Value::as_object) {
            for (loc_id, fp_val) in fps {
                if let Some(fp) = fp_val.as_str() {
                    expected_loc_fingerprints.insert(loc_id.clone(), fp.to_owned());
                }
            }
        }
        if let Some(arr) = grant.get("approvedLocations").and_then(Value::as_array) {
            for item in arr {
                match item {
                    Value::String(id) if !approved_loc_ids.contains(id) => approved_loc_ids.push(id.clone()),
                    Value::Object(obj) => {
                        if let Some(id) = obj.get("id").and_then(Value::as_str) {
                            if !approved_loc_ids.iter().any(|existing| existing == id) {
                                approved_loc_ids.push(id.to_owned());
                            }
                            if let Some(fp) = obj.get("scopeFingerprint").and_then(Value::as_str) {
                                expected_loc_fingerprints.insert(id.to_owned(), fp.to_owned());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if !has_explicit_grant && let Some(custom) = policy_custom {
            for id in &custom.file_scope_ids {
                if id != "builtin.bot_home.v1" && id != "builtin.full_mac.v1" && !approved_loc_ids.contains(id) {
                    approved_loc_ids.push(id.clone());
                }
            }
        }
        if !approved_loc_ids.is_empty() {
            let live_roots = read_live_approved_roots_from_disk(&self.agent_dir);
            for loc_id in approved_loc_ids {
                let candidate = live_roots
                    .iter()
                    .find(|item| item.get("id").and_then(Value::as_str) == Some(loc_id.as_str()))
                    .ok_or_else(|| "The approved Bot folder is unavailable.".to_owned())?;
                let root_path = candidate
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "The approved Bot folder is unavailable.".to_owned())?;
                let canonical =
                    fs::canonicalize(root_path).map_err(|_| "The approved Bot folder is unavailable.".to_owned())?;
                let actual_id =
                    pin_dir_identity(&canonical).ok_or_else(|| "The approved Bot folder changed.".to_owned())?;
                if let (Some(exp_dev), Some(exp_ino)) = (
                    candidate
                        .get("device")
                        .and_then(|v| v.as_str().map(ToOwned::to_owned).or_else(|| v.as_u64().map(|n| n.to_string()))),
                    candidate
                        .get("inode")
                        .and_then(|v| v.as_str().map(ToOwned::to_owned).or_else(|| v.as_u64().map(|n| n.to_string()))),
                ) && (actual_id.device != exp_dev || actual_id.inode != exp_ino)
                {
                    return Err("The approved Bot folder changed.".to_owned().into());
                }
                let live_fp = approved_root_scope_fingerprint(candidate, Some(&actual_id));
                match expected_loc_fingerprints.get(&loc_id) {
                    Some(expected_fp) if expected_fp == &live_fp => {}
                    _ => return Err("The approved Bot folder changed.".to_owned().into()),
                }
                let label = candidate.get("label").and_then(Value::as_str).unwrap_or(&loc_id).to_owned();
                if seen_location_ids.insert(loc_id.clone()) && seen_location_roots.insert(canonical.clone()) {
                    locations.push(BotFileToolLocation {
                        id: loc_id,
                        label,
                        root: canonical,
                        expected_identity: Some(actual_id),
                        access: Some(if read_only { BotFileToolAccess::Read } else { BotFileToolAccess::Write }),
                    });
                }
            }
        }

        // Build real Bot file tools strictly over granted locations (NEVER ungranted fallback!).
        let working_dir = locations.first().map(|l| l.root.clone()).unwrap_or_else(|| bot_home_dir.clone());
        if working_dir == bot_home_dir {
            ensure_private_dir_0700(&bot_home_dir)?;
        }
        let attended = aiden_bots::ingress::bot_turn_attended(&[request_id]);
        let hooks =
            Arc::new(BotTurnHooks::new(self.daemon_chats.hook_service(), bot_id, working_dir.clone(), attended));
        let protected_agent_dir = self.agent_dir.clone();
        let protected_bot_home = bot_home_dir.clone();
        let mut admitted_specs: Vec<ToolSpec> = if let Some((default_location, additional)) = locations.split_first() {
            build_bot_file_tools(BotFileToolRouterOptions {
                default_location: default_location.clone(),
                additional_locations: additional.to_vec(),
                late_location: None,
                late_locations: Vec::new(),
                protected_roots: Some(Arc::new(move || {
                    vec![BotFileToolProtectedRoot::WithExceptions {
                        root: protected_agent_dir.clone(),
                        except: vec![protected_bot_home.clone()],
                    }]
                })),
                temporary_private_roots: None,
                on_write: None,
            })?
        } else {
            Vec::new()
        };

        // Add `run_command` ONLY when shell is explicitly granted (`authority.shell.enabled`).
        if shell_enabled {
            ensure_private_dir_0700(&working_dir)?;
            let env_pairs: Vec<(String, String)> = self.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
            let coding = build_pinned_coding_tools(
                &working_dir,
                CodingToolsOptions::new(env_pairs, Arc::clone(&self.clock)),
                None,
            )
            .map_err(|e| e.message)?;
            if let Some(run_cmd) = coding.into_iter().find(|t| t.name == "run_command") {
                admitted_specs.push(run_cmd);
            }
        }
        if let Some(ref allow) = allowed_tools {
            admitted_specs.retain(|t| allow.contains(&t.name));
        }

        // 2. Schema-fenced MCP tools (ONLY granted servers, NEVER synthetic schemas, NEVER ungranted servers).
        let mut granted_mcp_ids: HashSet<String> = grant
            .get("mcpServers")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        if let Some(custom) = policy_custom {
            for mcp_id in &custom.connection_ids {
                granted_mcp_ids.insert(mcp_id.clone());
            }
        }
        let custom_tool_allowlist: HashSet<String> = grant
            .get("customTools")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        // 2. Fail-closed schema-fenced MCP tools: admit ONLY tools that have a stored grant in
        //    `mcpToolGrants` (or bound policy connections) AND whose live descriptor still matches
        //    that stored grant. Never derive grant facts from the live descriptor at admission!
        let mut stored_mcp_tool_grants: HashMap<(String, String), BotRuntimeMcpToolAuthority> = HashMap::new();
        let mut stored_unscoped_mcp_grants: Vec<BotRuntimeMcpToolAuthority> = Vec::new();
        if let Some(binding) = policy_binding.as_ref() {
            for conn in &binding.connections {
                for tool in &conn.tools {
                    stored_mcp_tool_grants.insert(
                        (conn.source_id.clone(), tool.name.clone()),
                        BotRuntimeMcpToolAuthority {
                            tool_id: tool.exact_fingerprint.clone(),
                            name: tool.name.clone(),
                            effect: tool.effect.clone(),
                            input_schema_fingerprint: tool.input_schema_fingerprint.clone(),
                            output_schema_fingerprint: tool.output_schema_fingerprint.clone(),
                            effect_fingerprint: tool.effect_fingerprint.clone(),
                            exact_fingerprint: tool.exact_fingerprint.clone(),
                        },
                    );
                }
            }
        }
        match grant.get("mcpToolGrants") {
            Some(Value::Object(by_server)) => {
                for (srv_id, entry) in by_server {
                    match entry {
                        Value::Object(by_tool) => {
                            for (tool_name, v) in by_tool {
                                if let Ok(auth) = serde_json::from_value::<BotRuntimeMcpToolAuthority>(v.clone()) {
                                    stored_mcp_tool_grants.insert((srv_id.clone(), tool_name.clone()), auth);
                                }
                            }
                        }
                        Value::Array(arr) => {
                            for v in arr {
                                if let Ok(auth) = serde_json::from_value::<BotRuntimeMcpToolAuthority>(v.clone()) {
                                    stored_mcp_tool_grants.insert((srv_id.clone(), auth.name.clone()), auth);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some(Value::Array(arr)) => {
                for v in arr {
                    if let Ok(auth) = serde_json::from_value::<BotRuntimeMcpToolAuthority>(v.clone()) {
                        if let Some(srv_id) = v.get("serverId").and_then(Value::as_str) {
                            stored_mcp_tool_grants.insert((srv_id.to_owned(), auth.name.clone()), auth);
                        } else {
                            stored_unscoped_mcp_grants.push(auth);
                        }
                    }
                }
            }
            _ => {}
        }

        let mcp_pool = CliMcpPool::new(&self.agent_dir);
        let mut admitted_mcp: Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)> = Vec::new();
        if !granted_mcp_ids.is_empty() && (!stored_mcp_tool_grants.is_empty() || !stored_unscoped_mcp_grants.is_empty())
        {
            for srv in mcp_pool.offered_servers().await {
                let sid = srv.get("id").and_then(Value::as_str).unwrap_or("");
                if !granted_mcp_ids.contains(sid) {
                    continue;
                }
                if let Ok(handles) = mcp_pool.agent_tools(&srv).await {
                    for handle in handles {
                        let stored_grant = stored_mcp_tool_grants
                            .get(&(sid.to_owned(), handle.remote_descriptor.name.clone()))
                            .or_else(|| {
                                stored_unscoped_mcp_grants.iter().find(|g| g.name == handle.remote_descriptor.name)
                            })
                            .cloned();
                        let Some(stored_facts) = stored_grant else {
                            continue;
                        };
                        if !bot_mcp_live_tool_matches_grant(&stored_facts, Some(&handle.remote_descriptor)) {
                            continue;
                        }
                        if !custom_tool_allowlist.is_empty()
                            && !custom_tool_allowlist.contains(&handle.name)
                            && !custom_tool_allowlist.contains(&handle.remote_descriptor.name)
                        {
                            continue;
                        }
                        admitted_mcp.push((handle, stored_facts));
                    }
                }
            }
        }

        // 3. Granted skills (verified at turn start and re-verified on invocation).
        let mut granted_skill_ids: HashSet<String> = grant
            .get("skills")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();
        if let Some(custom) = policy_custom {
            for sid in &custom.skill_ids {
                granted_skill_ids.insert(sid.clone());
            }
        }
        let mut admitted_skills: Vec<DurableBotSkill> = Vec::new();
        if !granted_skill_ids.is_empty() {
            let home_dir = aiden_profile::home_dir(&self.env).unwrap_or_else(|| self.agent_dir.clone());
            let ws_opt = bot_home_dir.exists().then_some(bot_home_dir.as_path());
            let discovered = aiden_skills::discover_skill_candidates_in(
                ws_opt,
                &home_dir,
                &self.agent_dir,
                &aiden_skills::NoSkillDiscoveryHooks,
            )
            .await;
            for skill in discovered {
                if skill.model_invocable == Some(false) {
                    continue;
                }
                if !granted_skill_ids.contains(&skill.name) && !granted_skill_ids.contains(&skill.path) {
                    continue;
                }
                let mut h = Sha256::new();
                h.update(skill.path.as_bytes());
                let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
                admitted_skills.push(DurableBotSkill {
                    tool_name: format!("skill_{}", &hex[..24]),
                    label: sanitize_bot_capability_public_text(&skill.name, 80, "skill"),
                    description: sanitize_bot_capability_public_text(&skill.description, 240, ""),
                    instructions: skill.instructions,
                    path: PathBuf::from(skill.path),
                });
            }
        }

        // 4. Web search (strictly when granted).
        let mut web_search_granted = grant.get("webSearch").and_then(Value::as_bool).unwrap_or(false);
        if self.capability_store.get_bot_web_search_enabled(bot_id).unwrap_or(false) {
            web_search_granted = true;
        }
        if let Some(custom) = policy_custom
            && custom.other_capability_ids.iter().any(|id| id == "web" || id.contains("web_search"))
        {
            web_search_granted = true;
        }
        let ws_env_pairs: Vec<(String, String)> = self.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        let web_search_tool = if web_search_granted {
            serve_web_search_tool(&self.agent_dir.join("web-search.json"), &ws_env_pairs)
        } else {
            None
        };

        // 5. Vision analysis tool (strictly when a vision provider/model is granted).
        let vision_grant: Option<(String, String)> = grant
            .get("visionProvider")
            .and_then(Value::as_object)
            .and_then(|vp| {
                let p = vp.get("sourceProviderId").or_else(|| vp.get("providerId")).and_then(Value::as_str)?.trim();
                let m = vp
                    .get("sourceModelId")
                    .or_else(|| vp.get("modelId"))
                    .or_else(|| vp.get("model"))
                    .and_then(Value::as_str)?
                    .trim();
                (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
            })
            .or_else(|| {
                self.capability_store.get_bot_vision_model_authority(bot_id).ok().flatten().and_then(|v| {
                    let p = v.binding.source_provider_id.trim();
                    let m = v.binding.source_model_id.trim();
                    (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
                })
            });

        // 6. Live Bot subagent tool (strictly when subagents capability is granted; shares ONE
        //    60-minute clock across every helper call in this turn!).
        let subagents_granted = grant.get("subagents").and_then(Value::as_bool).unwrap_or(false)
            || policy_custom
                .is_some_and(|c| c.other_capability_ids.iter().any(|id| id == "subagents" || id.contains("subagent")));
        let revalidator = self.make_authority_revalidator(bot_id);
        let admission = build_durable_bot_admission(
            bot_id,
            &working_dir,
            &provider_id,
            &model_id,
            shell_enabled,
            bot_home_granted,
            policy.as_ref().map_or("custom", |p| p.access_mode.as_str()),
            Arc::clone(&revalidator),
        );
        let subagent_tool: Option<Arc<BotSubagentTool>> = if subagents_granted {
            let read_child_tools: Vec<AssembledChildTool> = admitted_specs
                .iter()
                .filter(|s| SUBAGENT_READ_TOOL_NAMES.contains(&s.name.as_str()))
                .map(|s| {
                    let spec = s.clone();
                    let adm = admission.clone();
                    AssembledChildTool {
                        name: spec.name.clone(),
                        label: spec.name.clone(),
                        description: spec.description.clone(),
                        parameters: aiden_json_to_serde(&spec.parameters),
                        execute: Arc::new(move |call_id: String, args| {
                            let spec = spec.clone();
                            let adm = adm.clone();
                            Box::pin(async move {
                                let out = execute_spec_tool_protected(
                                    &spec,
                                    &adm,
                                    &call_id,
                                    &args,
                                    &CancellationToken::new(),
                                )
                                .await?;
                                Ok(AgentToolResult { content: vec![Content::text(out)], ..AgentToolResult::default() })
                            })
                        }),
                    }
                })
                .collect();
            let stream_fn: Arc<dyn aiden_agent_core::StreamFn> = Arc::new(CliModelStreamFn::new(resolved.clone()));
            let reval_c = Arc::clone(&revalidator);
            let env_map: HashMap<String, String> = self.env.iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
            let told = Arc::clone(&hooks);
            let helpers = create_bot_subagent_tool(
                Arc::clone(&self.clock),
                self.agent_dir.clone(),
                working_dir.clone(),
                provider_id.clone(),
                model_id.clone(),
                Some(resolved.model.clone()),
                Some(stream_fn),
                read_child_tools,
                move || reval_c(),
                env_map,
            );
            Some(Arc::new(helpers.when_ended(move |ended| told.helper_ended(ended))))
        } else {
            None
        };

        // 7. Approval gating configuration (MCP always asks; write/edit/shell ask when configured).
        let approval_required_all_writes = grant.get("approvalRequired").and_then(Value::as_bool).unwrap_or(false)
            || grant.get("writeApproval").and_then(Value::as_bool).unwrap_or(false)
            || grant.get("approvalMode").and_then(Value::as_str) == Some("ask")
            || bot.get("approvalRequired").and_then(Value::as_bool).unwrap_or(false)
            || bot.get("approvalMode").and_then(Value::as_str) == Some("ask");
        let approval_required_shell =
            approval_required_all_writes || grant.get("shellApproval").and_then(Value::as_bool).unwrap_or(false);
        let approval_tools: HashSet<String> = grant
            .get("approvalTools")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(ToOwned::to_owned)).collect())
            .unwrap_or_default();

        // Collect turn + session image attachments for vision tool & image-capable models.
        let mut all_attachments: Vec<Value> = Vec::new();
        for entry in &history {
            if let Some(atts) = entry.get("attachments").and_then(Value::as_array) {
                all_attachments.extend(atts.iter().cloned());
            }
        }
        let routine_tools = self.turn_routine_tools(bot_id, input);

        let messaging_can_send = self.global_bot_messaging_enabled()
            && bot
                .get("messagesOtherBots")
                .and_then(Value::as_bool)
                .or_else(|| bot.get("botMessaging").and_then(|bm| bm.get("send")).and_then(Value::as_bool))
                .unwrap_or(true);

        let executor = Arc::new(DurableBotToolExecutor {
            bot_id: bot_id.to_owned(),
            agent_dir: self.agent_dir.clone(),
            env: self.env.clone(),
            clock: Arc::clone(&self.clock),
            pending_approvals: Arc::clone(&self.pending_approvals),
            signals: self.signals.clone(),
            sessions: self.sessions.clone(),
            submission_id: submission_id.to_owned(),
            routine_tools: routine_tools.clone(),
            memory_file: self.bot_memory_file(bot_id),
            admitted_specs: admitted_specs.clone(),
            admitted_mcp: admitted_mcp.clone(),
            admitted_skills: admitted_skills.clone(),
            web_search_tool: web_search_tool.clone(),
            vision_grant: vision_grant.clone(),
            subagent_tool: subagent_tool.clone(),
            attachments: all_attachments,
            approval_required_all_writes,
            approval_required_shell,
            approval_tools,
            routine_context: crate::bot_routines_proactive::resolve_cli_routine_turn_context(request_id),
            admission: admission.clone(),
            hooks: Arc::clone(&hooks),
            script_calls: AtomicU64::new(0),
        });

        // 8. Real sandboxed QuickJS `codemode` tool (`create_pi_codemode_tool`), offered ONLY when
        //    not explicitly disabled AND the Bot has at least one codemode-callable granted tool!
        let codemode_callable_count = admitted_specs.iter().filter(|s| bot_script_may_call(&s.name).is_ok()).count()
            + admitted_mcp.len()
            + usize::from(web_search_tool.is_some());
        let codemode_enabled =
            grant.get("codemode").and_then(Value::as_bool) != Some(false) && codemode_callable_count > 0;
        let codemode_tool: Option<Arc<dyn AgentTool>> = if codemode_enabled {
            Some(create_pi_codemode_tool(Arc::new(DurableBotCodemodeHost {
                executor: Arc::clone(&executor),
                cancel: cancel.clone(),
            })))
        } else {
            None
        };

        // 9. Build provider-agnostic `aiden_pi_ai::Tool` declarations strictly from admitted tools.
        let mut declared_tools: Vec<Tool> = Vec::new();
        for spec in &admitted_specs {
            declared_tools.push(Tool {
                name: spec.name.clone(),
                description: spec.description.clone(),
                parameters: spec.parameters.clone(),
                constrained_sampling: None,
            });
        }
        if let Some(ref cm) = codemode_tool {
            declared_tools.push(Tool {
                name: cm.name().to_owned(),
                description: cm.description().to_owned(),
                parameters: cm.parameters().clone(),
                constrained_sampling: None,
            });
        }
        if let Some(ref ws_tool) = web_search_tool {
            declared_tools.push(Tool {
                name: ws_tool.name.clone(),
                description: ws_tool.description.clone(),
                parameters: ws_tool.parameters.clone(),
                constrained_sampling: None,
            });
        }
        for (handle, _) in &admitted_mcp {
            declared_tools.push(Tool {
                name: handle.name.clone(),
                description: handle.remote_descriptor.description.clone().unwrap_or_else(|| handle.label.clone()),
                parameters: serde_to_aiden_json(&handle.parameters),
                constrained_sampling: None,
            });
        }
        for skill in &admitted_skills {
            declared_tools.push(Tool {
                name: skill.tool_name.clone(),
                description: format!("{}: {}", skill.label, skill.description),
                parameters: aiden_json::json!({ "type": "object", "properties": {} }),
                constrained_sampling: None,
            });
        }
        if vision_grant.is_some() {
            declared_tools.push(Tool {
                name: "analyze_image".to_owned(),
                description: "Analyze an image attachment from this Bot conversation using the granted vision model."
                    .to_owned(),
                parameters: aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "attachmentIndex": { "type": "integer", "minimum": 0 }
                    },
                    "required": ["prompt"]
                }),
                constrained_sampling: None,
            });
        }
        if subagent_tool.is_some() {
            declared_tools.push(Tool {
                name: "subagents".to_owned(),
                description: "Delegate a read-only investigation helper sharing this turn's 60-minute budget."
                    .to_owned(),
                parameters: aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "prompt": { "type": "string" },
                        "task": { "type": "string" }
                    }
                }),
                constrained_sampling: None,
            });
        }
        declared_tools.push(Tool {
            name: "bot_memory".to_owned(),
            description: "View or update this Bot's durable markdown memory.".to_owned(),
            parameters: aiden_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["view", "write"] },
                    "content": { "type": "string" }
                },
                "required": ["action"]
            }),
            constrained_sampling: None,
        });
        declared_tools.push(Tool {
            name: "bot_recall".to_owned(),
            description: "Search this Bot's durable memory.".to_owned(),
            parameters: aiden_json::json!({
                "type": "object",
                "properties": { "query": { "type": "string" } },
                "required": ["query"]
            }),
            constrained_sampling: None,
        });
        declared_tools.extend(routine_tools.iter().flat_map(|tools| tools.declarations()));
        if messaging_can_send {
            declared_tools.push(Tool {
                name: "message_bot".to_owned(),
                description: "Send a message to another Bot.".to_owned(),
                parameters: aiden_json::json!({
                    "type": "object",
                    "properties": {
                        "toBotId": { "type": "string" },
                        "text": { "type": "string" }
                    },
                    "required": ["toBotId", "text"]
                }),
                constrained_sampling: None,
            });
        }

        // 10. Reconstruct full conversation history (preserving user, assistant + toolCalls, and
        //     toolResult entries!) for multi-provider `aiden_pi_ai::Context`.
        let name = bot.get("name").and_then(Value::as_str).unwrap_or(bot_id);
        let offered = routine_tools.as_ref().map(BotTurnRoutineTools::names).unwrap_or_default();
        let memory_text = crate::bot_routines_proactive::usable_memory(&self.view_memory(bot_id), &offered);
        let system_prompt = crate::bot_routines_proactive::durable_bot_system_prompt(
            name,
            instructions,
            &working_dir,
            &memory_text,
            &offered,
        );

        let supports_images = resolved.model.input.iter().any(|i| i == "image");
        let mut messages: Vec<Message> = Vec::new();
        for entry in &history {
            if let Some(msg) =
                session_entry_to_pi_message(entry, &provider_id, &model_id, &resolved.model.api, supports_images)
            {
                messages.push(msg);
            }
        }
        // The turn was cut short after its answer was saved.
        if matches!(messages.last(), Some(Message::Assistant(_))) {
            return Ok(());
        }
        // The person's SessionStart hooks add to the first message since this server started.
        let resumed = messages.iter().any(|message| matches!(message, Message::Assistant(_)));
        let begun = self.sessions_begun.lock().unwrap_or_else(PoisonError::into_inner).insert(bot_id.to_owned());
        if begun && let Some(context) = hooks.session_context(resumed, cancel).await {
            add_to_last_user_message(&mut messages, context);
        }
        // How often a Stop hook made this turn go on already, before Resume too.
        let own = history.iter().rev().take_while(|entry| entry["submissionId"].as_str() != Some(submission_id));
        let mut continued = own.filter(|entry| by_hook(entry)).count();
        let write = |entry: Value| {
            let written = self.sessions.update(bot_id, |session| Ok::<_, String>(session.write(submission_id, entry)));
            self.sessions.emit(bot_id);
            if written? { Ok(()) } else { Err("Bot turn interrupted.".to_owned()) }
        };

        // 11. Run multi-provider agent turn loop via `ResolvedCliRuntime::stream_simple` (supports
        //     OpenAI Completions, OpenAI Responses, Anthropic Messages, Google, and OAuth/Codex!),
        //     recording spending after EVERY request and usage for the entire turn!
        let mut produced: Vec<AssistantMessage> = Vec::new();

        let turn_result: Result<(), DurableTurnError> = async {
            let mut rounds = 0;
            loop {
                if rounds == MAX_ROUNDS {
                    return Err(format!("Bot turn exceeded tool-round limit ({MAX_ROUNDS} rounds).").into());
                }
                rounds += 1;
                if cancel.is_cancelled() {
                    return Err("Bot turn interrupted.".to_owned().into());
                }
                // Re-verify authority & spending BEFORE every provider request!
                let _ = self.verify_bot_authority(bot_id)?;
                if self.is_paused(bot_id)? {
                    return Err(format!("paused_by_person: Bot {bot_id} is paused.").into());
                }
                if let Some(refusal) = self.spending.refusal(bot_id, bot_name, run_id_for_spend)? {
                    return Err(refusal.into());
                }

                // Resolve fresh credentials/runtime for this round (handles live OAuth refresh).
                let (_, _, round_resolved) = self.resolve_bound_bot_model(bot_id, bot)?;
                let context = Context {
                    system_prompt: Some(system_prompt.clone()),
                    messages: messages.clone(),
                    tools: (!declared_tools.is_empty()).then(|| declared_tools.clone()),
                };
                let opts =
                    SimpleStreamOptions { api_key: round_resolved.api_key.clone(), ..SimpleStreamOptions::default() };
                let abort = AbortHandle::new();
                let abort_c = abort.clone();
                let cancel_req = cancel.clone();
                let cancel_watch = tokio::spawn(async move {
                    cancel_req.cancelled().await;
                    abort_c.abort();
                });
                let model_for_cost = round_resolved.model.clone();
                let msg = tokio::task::spawn_blocking(move || {
                    round_resolved.stream_simple(&context, &opts, abort, None, None)
                })
                .await
                .map_err(|e| e.to_string())?
                .map_err(DurableTurnError::of_model);
                cancel_watch.abort();
                let msg = msg?;
                produced.push(msg.clone());

                // Record spending after EVERY completed provider request!
                let cost_usd = compute_bot_message_cost_usd(&msg, &model_for_cost);
                if msg.stop_reason != StopReason::Aborted {
                    self.spending.record_request(
                        bot_id,
                        run_id_for_spend,
                        cost_usd,
                        is_local_model,
                        auth_type.as_deref(),
                    )?;
                }

                if msg.stop_reason == StopReason::Aborted || cancel.is_cancelled() {
                    return Err("Bot turn interrupted.".to_owned().into());
                }
                if msg.stop_reason == StopReason::Error {
                    let error = msg.error_message.unwrap_or_else(|| "Bot model request failed.".to_owned());
                    let partial_text = MessageContent::Blocks(msg.content).text("\n");
                    return Err(DurableTurnError { partial_text, ..DurableTurnError::of_model(error) });
                }

                let mut round_text = String::new();
                let mut calls: Vec<ToolCall> = Vec::new();
                let mut thinking_blocks: Vec<Value> = Vec::new();
                for block in &msg.content {
                    match block {
                        Content::Text(tb) if !tb.text.is_empty() => {
                            if !round_text.is_empty() {
                                round_text.push('\n');
                            }
                            round_text.push_str(&tb.text);
                        }
                        Content::Thinking(th) => {
                            let mut th_obj = Map::new();
                            th_obj.insert("thinking".to_owned(), Value::String(th.thinking.clone()));
                            if let Some(ref sig) = th.thinking_signature {
                                th_obj.insert("thinkingSignature".to_owned(), Value::String(sig.clone()));
                            }
                            if let Some(redacted) = th.redacted {
                                th_obj.insert("redacted".to_owned(), Value::Bool(redacted));
                            }
                            thinking_blocks.push(Value::Object(th_obj));
                        }
                        Content::ToolCall(tc) => calls.push(tc.clone()),
                        _ => {}
                    }
                }
                let entry_ts = self.clock.now_ms();
                let mut assistant_entry = json!({
                    "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                    "role": "assistant",
                    "content": round_text,
                    "createdAt": entry_ts,
                });
                if let Some(aobj) = assistant_entry.as_object_mut() {
                    if !msg.content.is_empty()
                        && let Ok(serialized_blocks) = serde_json::to_value(&msg.content)
                    {
                        aobj.insert("contentBlocks".to_owned(), serialized_blocks);
                    }
                    if !thinking_blocks.is_empty() {
                        aobj.insert("thinkingBlocks".to_owned(), Value::Array(thinking_blocks));
                    }
                    if !calls.is_empty() {
                        let calls_val: Vec<Value> = calls
                            .iter()
                            .map(|tc| {
                                let mut tc_obj = Map::new();
                                tc_obj.insert("id".to_owned(), Value::String(tc.id.clone()));
                                tc_obj.insert("name".to_owned(), Value::String(tc.name.clone()));
                                tc_obj.insert(
                                    "arguments".to_owned(),
                                    aiden_json_to_serde(&aiden_json::Value::Object(tc.arguments.clone())),
                                );
                                if let Some(ref sig) = tc.thought_signature {
                                    tc_obj.insert("thoughtSignature".to_owned(), Value::String(sig.clone()));
                                }
                                if let Some(ref ns) = tc.namespace {
                                    tc_obj.insert("namespace".to_owned(), Value::String(ns.clone()));
                                }
                                Value::Object(tc_obj)
                            })
                            .collect();
                        aobj.insert("toolCalls".to_owned(), Value::Array(calls_val));
                    }
                }
                if calls.is_empty() {
                    // A reply cut off at the length limit isn't the Bot stopping.
                    let next = match msg.stop_reason {
                        StopReason::Stop => hooks.keep_going(continued, cancel).await,
                        _ => None,
                    };
                    let now = self.clock.now_ms();
                    let entry = next.as_deref().map(|next| hook_entry(next, now));
                    let written = self.sessions.update(bot_id, |session| {
                        Ok::<_, String>(session.write_answer(submission_id, assistant_entry, entry))
                    });
                    self.sessions.emit(bot_id);
                    let goes_on = written?.ok_or_else(|| "Bot turn interrupted.".to_owned())?;
                    let Some(next) = next.filter(|_| goes_on) else { return Ok(()) };
                    messages.push(Message::Assistant(msg));
                    messages.push(build_user_pi_message(&next, None, false, now as f64));
                    continued += 1;
                    rounds = 0;
                    continue;
                }
                write(assistant_entry)?;
                messages.push(Message::Assistant(msg));

                for tc in calls {
                    if cancel.is_cancelled() {
                        return Err("Bot turn interrupted.".to_owned().into());
                    }
                    let parsed_args = aiden_json_to_serde(&aiden_json::Value::Object(tc.arguments.clone()));
                    let call = HookedCall { id: &tc.id, name: &tc.name, args: &parsed_args };
                    let (output, is_error) = if tc.name == "codemode" {
                        if let Some(ref cm) = codemode_tool {
                            (revalidator)()?;
                            let sig = CancelSignal::new();
                            let sig_c = sig.clone();
                            let cancel_c = cancel.clone();
                            let w = tokio::spawn(async move {
                                cancel_c.cancelled().await;
                                sig_c.cancel();
                            });
                            let res = cm.execute(&tc.id, tc.arguments.clone(), sig, ToolUpdates::new()).await;
                            w.abort();
                            let (text, failed) = match res {
                                Ok(r) => (r.first_text().unwrap_or("").to_owned(), r.is_error.unwrap_or(false)),
                                Err(e) => (format!("Error: {}", e.0), true),
                            };
                            // The script's own calls asked the PreToolUse hooks, each for itself.
                            match executor.after_call(call, &text, failed, cancel).await {
                                Some(more) => (format!("{text}\n\n{more}"), failed),
                                None => (text, failed),
                            }
                        } else {
                            ("Error: Tool codemode is not granted to this Bot.".to_owned(), true)
                        }
                    } else if tc.name == "message_bot" {
                        if !messaging_can_send {
                            ("Error: Tool message_bot is not granted to this Bot.".to_owned(), true)
                        } else {
                            (revalidator)()?;
                            let to = parsed_args
                                .get("toBotId")
                                .or_else(|| parsed_args.get("bot"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let msg_txt = parsed_args
                                .get("text")
                                .or_else(|| parsed_args.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let send = async {
                                let sent = tokio::select! {
                                    sent = self.send_bot_message(bot_id, to, msg_txt, input.chain_depth, true) => sent?,
                                    () = cancel.cancelled() => return Err("Bot turn interrupted.".to_owned()),
                                };
                                let reply = sent["reply"]["reply"].as_str().unwrap_or("");
                                Ok((format!("<bot_reply from=\"{to}\">{reply}</bot_reply>"), false))
                            };
                            executor.with_hooks(call, cancel, send).await?
                        }
                    } else {
                        match executor.execute_tool(&tc.id, &tc.name, &parsed_args, false, cancel).await {
                            Ok((text, err_flag)) => (text, err_flag),
                            Err(e) => {
                                if cancel.is_cancelled() {
                                    return Err(e.into());
                                }
                                (format!("Error: {e}"), true)
                            }
                        }
                    };

                    let tr_ts = self.clock.now_ms();
                    write(json!({
                        "id": format!("msg_{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..12]),
                        "role": "toolResult",
                        "toolCallId": tc.id,
                        "toolName": tc.name,
                        "content": output,
                        "isError": is_error,
                        "createdAt": tr_ts,
                    }))?;
                    messages.push(Message::ToolResult(ToolResultMessage {
                        tool_call_id: tc.id,
                        tool_name: tc.name,
                        content: vec![Content::text(output)],
                        details: None,
                        is_error,
                        timestamp: tr_ts as f64,
                    }));
                }
            }
        }
        .await;

        mcp_pool.close().await;

        // Always record usage for every model request made during this durable Bot turn!
        if !produced.is_empty() {
            let dir = self.agent_dir.clone();
            let _ignored = tokio::task::spawn_blocking(move || record_usages(&dir, "chat", &produced)).await;
        }

        turn_result
    }
}
