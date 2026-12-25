//! What one durable Bot on `aiden serve` may use now: its folders, command line, connections, skills
//! and helpers, read from its grant each time (`admitted` in `packages/cli/src/bot-durable.ts`).

use aiden_mcp::identity::has_mcp_agent_tool_name_shape;
use futures_util::{StreamExt as _, TryStreamExt as _};

use super::super::*;

/// `MAX_CONCURRENT_BOT_MCP_LOADS` in packages/cli/src/bots.ts.
const CONNECTIONS_AT_ONCE: usize = 4;

/// A skill the Bot may read.
#[derive(Clone)]
pub(in crate::serve_startup) struct BotSkill {
    pub(in crate::serve_startup) tool_name: String,
    pub(in crate::serve_startup) label: String,
    pub(in crate::serve_startup) description: String,
    pub(in crate::serve_startup) instructions: String,
    pub(in crate::serve_startup) path: PathBuf,
}

/// Which calls wait for the person. A connection's call always does.
pub(in crate::serve_startup) struct BotApprovalRules {
    all_writes: bool,
    shell: bool,
    tools: HashSet<String>,
}

impl BotApprovalRules {
    pub(in crate::serve_startup) fn asks(&self, tool_name: &str) -> bool {
        self.tools.contains(tool_name)
            || match tool_name {
                "write_file" | "edit_file" => self.all_writes,
                "run_command" => self.shell,
                _ => false,
            }
    }
}

/// Everything one Bot may use.
pub(in crate::serve_startup) struct BotAccess {
    pub(in crate::serve_startup) working_dir: PathBuf,
    /// File tools, `run_command` and `web_search`.
    pub(in crate::serve_startup) specs: Vec<ToolSpec>,
    pub(in crate::serve_startup) mcp: Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)>,
    pub(in crate::serve_startup) skills: Vec<BotSkill>,
    /// The provider and model that read images.
    pub(in crate::serve_startup) vision: Option<(String, String)>,
    pub(in crate::serve_startup) subagents: bool,
    pub(in crate::serve_startup) codemode: bool,
    pub(in crate::serve_startup) messages_bots: bool,
    pub(in crate::serve_startup) admission: BotToolAdmissionPort,
    pub(in crate::serve_startup) model: (String, String, ResolvedCliRuntime),
}

/// Where the Bot may work, and its file tools and command line there.
struct BotPlaces {
    working_dir: PathBuf,
    specs: Vec<ToolSpec>,
    shell: bool,
    bot_home: bool,
}

fn granted(grant: &Value, key: &str) -> HashSet<String> {
    let listed = grant.get(key).and_then(Value::as_array);
    listed.into_iter().flatten().filter_map(|id| id.as_str().map(ToOwned::to_owned)).collect()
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
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let grant = self.verify_bot_authority(bot_id)?;
        let model = self.resolve_bound_bot_model(bot_id, &bot)?;
        let mut places = self.bot_places(bot_id, &bot, &grant, wanted.is_none())?;
        if wanted.is_none_or(|name| name == "web_search") {
            places.specs.extend(self.granted_web_search(bot_id, &grant));
        }
        let mcp = match wanted {
            Some(name) if !has_mcp_agent_tool_name_shape(name) => Vec::new(),
            _ => self.granted_connections(bot_id, &grant, wanted.is_some()).await?,
        };
        let skills = match wanted {
            Some(name) if !name.starts_with("skill_") => Vec::new(),
            _ => self.granted_skills(bot_id, &grant).await,
        };
        let custom = self.capability_store.get_bot_policy(bot_id).ok();
        let policy_custom = custom.as_ref().and_then(|policy| policy.custom.as_ref());
        let subagents_granted = grant.get("subagents").and_then(Value::as_bool).unwrap_or(false)
            || policy_custom
                .is_some_and(|c| c.other_capability_ids.iter().any(|id| id == "subagents" || id.contains("subagent")));
        let messaging_can_send = self.global_bot_messaging_enabled()
            && bot
                .get("messagesOtherBots")
                .and_then(Value::as_bool)
                .or_else(|| bot.get("botMessaging").and_then(|bm| bm.get("send")).and_then(Value::as_bool))
                .unwrap_or(true);
        let admission = build_durable_bot_admission(
            bot_id,
            &places.working_dir,
            &model.0,
            &model.1,
            places.shell,
            places.bot_home,
            custom.as_ref().map_or("custom", |policy| policy.access_mode.as_str()),
            self.make_authority_revalidator(bot_id),
        );
        Ok(BotAccess {
            working_dir: places.working_dir,
            specs: places.specs,
            mcp,
            skills,
            vision: self.granted_vision(bot_id, &grant),
            subagents: subagents_granted,
            codemode: grant.get("codemode").and_then(Value::as_bool) != Some(false),
            messages_bots: messaging_can_send,
            admission,
            model,
        })
    }

    /// Whether `bot_id` may call its tools from a script.
    pub(in crate::serve_startup) fn bot_may_script(&self, bot_id: &str) -> Result<bool, String> {
        Ok(self.verify_bot_authority(bot_id)?.get("codemode").and_then(Value::as_bool) != Some(false))
    }

    /// The folder `bot_id` works in now. One that is gone stays gone until the next turn.
    pub(in crate::serve_startup) fn bot_working_dir(&self, bot_id: &str) -> Result<PathBuf, String> {
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let grant = self.verify_bot_authority(bot_id)?;
        Ok(self.bot_places(bot_id, &bot, &grant, false)?.working_dir)
    }

    pub(in crate::serve_startup) fn bot_approval_rules(&self, bot_id: &str) -> Result<BotApprovalRules, String> {
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let grant = self.verify_bot_authority(bot_id)?;
        let approval_required_all_writes = grant.get("approvalRequired").and_then(Value::as_bool).unwrap_or(false)
            || grant.get("writeApproval").and_then(Value::as_bool).unwrap_or(false)
            || grant.get("approvalMode").and_then(Value::as_str) == Some("ask")
            || bot.get("approvalRequired").and_then(Value::as_bool).unwrap_or(false)
            || bot.get("approvalMode").and_then(Value::as_str) == Some("ask");
        let approval_required_shell =
            approval_required_all_writes || grant.get("shellApproval").and_then(Value::as_bool).unwrap_or(false);
        Ok(BotApprovalRules {
            all_writes: approval_required_all_writes,
            shell: approval_required_shell,
            tools: granted(&grant, "approvalTools"),
        })
    }

    /// `create` makes the Bot's own folder when it has none.
    fn bot_places(&self, bot_id: &str, bot: &Value, grant: &Value, create: bool) -> Result<BotPlaces, String> {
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
            if create {
                ensure_private_dir_0700(&bot_home_dir)?;
            }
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
                    return Err("The approved Bot folder changed.".to_owned());
                }
                let live_fp = approved_root_scope_fingerprint(candidate, Some(&actual_id));
                match expected_loc_fingerprints.get(&loc_id) {
                    Some(expected_fp) if expected_fp == &live_fp => {}
                    _ => return Err("The approved Bot folder changed.".to_owned()),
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
        if create && (shell_enabled || working_dir == bot_home_dir) {
            ensure_private_dir_0700(&working_dir)?;
        }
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
            let coding = build_pinned_coding_tools(
                &working_dir,
                CodingToolsOptions::new(self.env_pairs(), Arc::clone(&self.clock)),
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
        Ok(BotPlaces { working_dir, specs: admitted_specs, shell: shell_enabled, bot_home: bot_home_granted })
    }

    /// The connection tools with a stored grant that their live descriptor still matches. The grant is
    /// never taken from the live descriptor. Every granted connection has to answer (`loadBotMcpTools` in
    /// packages/cli/src/bots.ts), except for `one_call`.
    async fn granted_connections(
        &self,
        bot_id: &str,
        grant: &Value,
        one_call: bool,
    ) -> Result<Vec<(McpAgentToolHandle, BotRuntimeMcpToolAuthority)>, String> {
        let policy = self.capability_store.get_bot_policy(bot_id).ok();
        let policy_binding = self.capability_store.get_bot_binding(bot_id).ok().flatten();
        let policy_custom = policy.as_ref().and_then(|p| p.custom.as_ref());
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
        if granted_mcp_ids.is_empty() || (stored_mcp_tool_grants.is_empty() && stored_unscoped_mcp_grants.is_empty()) {
            return Ok(Vec::new());
        }
        let servers = self.host.mcp.list_servers().await?.into_iter();
        let servers = servers.filter(|server| server["id"].as_str().is_some_and(|id| granted_mcp_ids.contains(id)));
        let loads = servers.map(|server| async move {
            let loaded = if server["enabled"].as_bool() == Some(false) {
                Err("MCP connection changed or was disabled.".to_owned())
            } else {
                self.host.mcp.agent_tools(&server).await
            };
            loaded.or_else(|reason| {
                // A call only needs the connection that has its tool.
                if one_call {
                    return Ok(Vec::new());
                }
                let name = server["name"].as_str().or(server["id"].as_str()).unwrap_or_default();
                Err(format!("MCP server \"{name}\" is unavailable: {reason}"))
            })
        });
        let handles: Vec<Vec<McpAgentToolHandle>> =
            futures_util::stream::iter(loads).buffered(CONNECTIONS_AT_ONCE).try_collect().await?;
        let admitted = handles.into_iter().flatten().filter_map(|handle| {
            let remote = &handle.remote_descriptor;
            let grant = stored_mcp_tool_grants
                .get(&(handle.server_id.clone(), remote.name.clone()))
                .or_else(|| stored_unscoped_mcp_grants.iter().find(|grant| grant.name == remote.name))?
                .clone();
            let chosen = custom_tool_allowlist.is_empty()
                || custom_tool_allowlist.contains(&handle.name)
                || custom_tool_allowlist.contains(&remote.name);
            (chosen && bot_mcp_live_tool_matches_grant(&grant, Some(remote))).then_some((handle, grant))
        });
        Ok(admitted.collect())
    }

    async fn granted_skills(&self, bot_id: &str, grant: &Value) -> Vec<BotSkill> {
        let policy = self.capability_store.get_bot_policy(bot_id).ok();
        let policy_custom = policy.as_ref().and_then(|p| p.custom.as_ref());
        let bot_home_dir = self.bot_workspace_dir(bot_id);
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
        let mut admitted_skills: Vec<BotSkill> = Vec::new();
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
                admitted_skills.push(BotSkill {
                    tool_name: format!("skill_{}", &hex[..24]),
                    label: sanitize_bot_capability_public_text(&skill.name, 80, "skill"),
                    description: sanitize_bot_capability_public_text(&skill.description, 240, ""),
                    instructions: skill.instructions,
                    path: PathBuf::from(skill.path),
                });
            }
        }
        admitted_skills
    }

    fn granted_web_search(&self, bot_id: &str, grant: &Value) -> Option<ToolSpec> {
        let policy = self.capability_store.get_bot_policy(bot_id).ok();
        let policy_custom = policy.as_ref().and_then(|p| p.custom.as_ref());
        let mut web_search_granted = grant.get("webSearch").and_then(Value::as_bool).unwrap_or(false);
        if self.capability_store.get_bot_web_search_enabled(bot_id).unwrap_or(false) {
            web_search_granted = true;
        }
        if let Some(custom) = policy_custom
            && custom.other_capability_ids.iter().any(|id| id == "web" || id.contains("web_search"))
        {
            web_search_granted = true;
        }
        if !web_search_granted {
            return None;
        }
        serve_web_search_tool(&self.agent_dir.join("web-search.json"), &self.env_pairs())
    }

    fn granted_vision(&self, bot_id: &str, grant: &Value) -> Option<(String, String)> {
        grant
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
            })
    }
}
