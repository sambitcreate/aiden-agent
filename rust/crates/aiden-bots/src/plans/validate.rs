//! Bot plan proposal validation and fingerprints: `main/services/bot-plans/validate.ts`.

use serde_json::{Map, Value};

use crate::rules::types::{BotRule, bot_locked_rules, bot_rule_label, normalize_bot_rule_text};

use super::domain::{
    ActionSurface, BotClassifiableAction, BotToolFacts, COMPUTER_USE_TOOL_NAME, ToolEffect, describe_mcp_action,
};
use super::model::{
    BOT_PLAN_LIMITS, BOT_PLAN_MAX_MS, BotAccessTarget, BotPlanAuthorization, BotPlanItem, BotPlanProposal,
    BotPlanRuleRef, BotPlanTool, BotPlanValidation, PlanFileAccess, bot_access_authorization_of, bot_tool_app,
    local_computer_noun, without_bot_handoff_controls,
};
use super::ports::{BotPlanAccessPort, PlanScope};
use super::support::{canonical_json, is_payment_host, parse_site_host, sha256_hex};

/// `BotPlanValidationContext`.
pub struct BotPlanValidationContext<'a> {
    /// Bot id.
    pub bot_id: String,
    /// Fresh tool facts.
    pub facts: BotToolFacts,
    /// Bot policy revision.
    pub policy_revision: String,
    /// Full binding revision.
    pub binding_revision: String,
    /// The Bot's effective rules.
    pub rules: Vec<BotRule>,
    /// Folder scope port.
    pub access: Option<&'a dyn BotPlanAccessPort>,
}

fn platform() -> Option<&'static str> {
    if cfg!(target_os = "macos") { Some("darwin") } else { Some("linux") }
}

fn rule_label(rule: &BotRule) -> String {
    bot_rule_label(rule.action_class, rule.text.as_deref(), platform())
}

fn rule_value(rule: &BotRule) -> Value {
    let mut map = Map::new();
    map.insert("id".to_owned(), Value::String(rule.id.clone()));
    map.insert("behavior".to_owned(), Value::String(rule.behavior.as_str().to_owned()));
    map.insert("locked".to_owned(), Value::Bool(rule.locked));
    if let Some(action_class) = rule.action_class {
        map.insert("actionClass".to_owned(), Value::String(action_class.as_str().to_owned()));
    }
    if let Some(text) = &rule.text {
        let normalized = normalize_bot_rule_text(&without_bot_handoff_controls(text));
        map.insert("text".to_owned(), Value::String(normalized));
    }
    Value::Object(map)
}

/// `botPlanRuleFingerprint`.
pub fn bot_plan_rule_fingerprint(rule: &BotRule) -> String {
    sha256_hex(&canonical_json(&rule_value(rule)))
}

fn hash_canonical(value: &Value) -> String {
    sha256_hex(&canonical_json(value))
}

/// `botPlanProposalFingerprint`.
pub fn bot_plan_proposal_fingerprint(proposal: &BotPlanProposal) -> String {
    let items = serde_json::to_value(&proposal.items).unwrap_or(Value::Array(Vec::new()));
    let mut authorization = Map::new();
    authorization.insert("policyRevision".to_owned(), Value::String(proposal.authorization.policy_revision.clone()));
    authorization.insert("bindingRevision".to_owned(), Value::String(proposal.authorization.binding_revision.clone()));
    authorization.insert(
        "rules".to_owned(),
        serde_json::to_value(&proposal.authorization.rules).unwrap_or(Value::Array(Vec::new())),
    );
    if let Some(folder) = &proposal.authorization.folder {
        authorization.insert("folder".to_owned(), serde_json::to_value(folder).unwrap_or(Value::Null));
    }
    let mut payload = Map::new();
    payload.insert("title".to_owned(), Value::String(proposal.title.clone()));
    payload.insert("why".to_owned(), Value::String(proposal.why.clone()));
    payload.insert("steps".to_owned(), Value::Array(proposal.steps.iter().cloned().map(Value::String).collect()));
    payload.insert("items".to_owned(), items);
    payload.insert("authorization".to_owned(), Value::Object(authorization));
    hash_canonical(&Value::Object(payload))
}

fn object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn keys_allowed(map: &Map<String, Value>, allowed: &[&str]) -> bool {
    map.keys().all(|key| allowed.contains(&key.as_str()))
}

fn clean_text(text: &str, max: usize) -> Option<String> {
    let cleaned = without_bot_handoff_controls(text);
    let mut collapsed = String::with_capacity(cleaned.len());
    let mut pending_space = false;
    for ch in cleaned.chars() {
        if ch.is_whitespace() {
            if !collapsed.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            collapsed.push(' ');
            pending_space = false;
        }
        collapsed.push(ch);
    }
    if collapsed.is_empty() || collapsed.chars().count() > max {
        return None;
    }
    Some(collapsed)
}

fn clean(value: Option<&Value>, max: usize) -> Option<String> {
    clean_text(value?.as_str()?, max)
}

fn count_of(raw: &Map<String, Value>, index: usize, problems: &mut Vec<String>) -> Option<i64> {
    let Some(value) = raw.get("max") else {
        return Some(BOT_PLAN_LIMITS.default_max);
    };
    let valid = value
        .as_i64()
        .filter(|max| (1..=BOT_PLAN_LIMITS.max_ceiling).contains(max))
        .filter(|_| value.is_i64() || value.is_u64());
    match valid {
        Some(max) => Some(max),
        None => {
            problems.push(format!("Item {} needs a limit from 1 to {}.", index + 1, BOT_PLAN_LIMITS.max_ceiling));
            None
        }
    }
}

/// `validateBotPlanProposal`.
pub fn validate_bot_plan_proposal(input: &Value, context: &BotPlanValidationContext<'_>) -> BotPlanValidation {
    let mut problems: Vec<String> = Vec::new();
    let Some(input_map) = object(input).filter(|map| keys_allowed(map, &["title", "why", "steps", "covers"])) else {
        return BotPlanValidation::Err(vec!["Use only title, why, steps and covers.".to_owned()]);
    };
    let title = clean(input_map.get("title"), BOT_PLAN_LIMITS.title_chars);
    let why = clean(input_map.get("why"), BOT_PLAN_LIMITS.why_chars);
    if title.is_none() {
        problems.push(format!("Give the plan a title of up to {} characters.", BOT_PLAN_LIMITS.title_chars));
    }
    if why.is_none() {
        problems.push(format!("Give a reason of up to {} characters.", BOT_PLAN_LIMITS.why_chars));
    }
    let mut steps: Vec<String> = Vec::new();
    let raw_steps = input_map.get("steps").and_then(Value::as_array);
    match raw_steps {
        Some(list) if !list.is_empty() && list.len() <= BOT_PLAN_LIMITS.steps => {
            for step in list {
                let text = object(step)
                    .filter(|step_map| keys_allowed(step_map, &["text"]))
                    .and_then(|step_map| clean(step_map.get("text"), BOT_PLAN_LIMITS.step_chars));
                match text {
                    Some(text) => steps.push(text),
                    None => problems
                        .push(format!("Each step needs only text, up to {} characters.", BOT_PLAN_LIMITS.step_chars)),
                }
            }
        }
        _ => problems.push(format!("Use 1 to {} steps.", BOT_PLAN_LIMITS.steps)),
    }
    let Some(covers) = input_map.get("covers").and_then(Value::as_array) else {
        problems.push(format!("Use 1 to {} coverage items.", BOT_PLAN_LIMITS.covers));
        return BotPlanValidation::Err(problems);
    };
    if covers.is_empty() || covers.len() > BOT_PLAN_LIMITS.covers {
        problems.push(format!("Use 1 to {} coverage items.", BOT_PLAN_LIMITS.covers));
        return BotPlanValidation::Err(problems);
    }
    if context.policy_revision.is_empty() || context.binding_revision.is_empty() {
        problems.push("The Bot's current authorization is unavailable.".to_owned());
    }
    let mut items: Vec<BotPlanItem> = Vec::new();
    let mut rules: Vec<BotPlanRuleRef> = Vec::new();
    let mut folder: Option<super::model::BotAccessAuthorization> = None;
    let mut outside = 0usize;
    for (index, raw) in covers.iter().enumerate() {
        let id = format!("i{}", index + 1);
        let Some(raw_map) = object(raw) else {
            problems.push(format!("Item {} isn't a coverage item.", index + 1));
            continue;
        };
        if raw_map.contains_key("connector") {
            let shape_ok = keys_allowed(raw_map, &["connector", "action", "tools", "max"])
                && clean(raw_map.get("connector"), BOT_PLAN_LIMITS.action_chars).is_some()
                && clean(raw_map.get("action"), BOT_PLAN_LIMITS.action_chars).is_some();
            let tool_names: Option<Vec<String>> = raw_map.get("tools").and_then(Value::as_array).and_then(|tools| {
                if tools.is_empty() || tools.len() > BOT_PLAN_LIMITS.tools_per_item {
                    return None;
                }
                let mut names = Vec::with_capacity(tools.len());
                let mut seen = std::collections::BTreeSet::new();
                for tool in tools {
                    let name = tool.as_str()?;
                    if name.is_empty() || name.len() > 256 || !seen.insert(name.to_owned()) {
                        return None;
                    }
                    names.push(name.to_owned());
                }
                Some(names)
            });
            let Some(tool_names) = tool_names.filter(|_| shape_ok) else {
                problems.push(format!(
                    "Item {} needs a connector, action and 1 to {} exact tool names.",
                    index + 1,
                    BOT_PLAN_LIMITS.tools_per_item
                ));
                continue;
            };
            let max = count_of(raw_map, index, &mut problems);
            let mut tools: Vec<BotPlanTool> = Vec::new();
            for name in &tool_names {
                if name == COMPUTER_USE_TOOL_NAME {
                    problems.push("Computer Use on the person's Mac always asks on its own card.".to_owned());
                    continue;
                }
                match check_connector_tool(name, &context.facts) {
                    ConnectorTool::Action(action) => {
                        if action.surface != ActionSurface::Mcp
                            || action.server_id.as_deref().unwrap_or("").is_empty()
                            || action.remote_name.as_deref().unwrap_or("").is_empty()
                        {
                            problems.push(format!("{name} isn't a granted connected-app tool."));
                            continue;
                        }
                        let remote_name = action.remote_name.clone().unwrap_or_default();
                        let title = action
                            .annotations
                            .as_ref()
                            .and_then(|annotations| annotations.title.as_deref())
                            .and_then(|title| clean_text(title, 200))
                            .unwrap_or_else(|| remote_name.clone());
                        tools.push(BotPlanTool {
                            model_name: name.clone(),
                            server_id: action.server_id.clone().unwrap_or_default(),
                            remote_name,
                            title,
                        });
                    }
                    ConnectorTool::Missing => {
                        problems.push(format!("{name} isn't a granted connected-app tool."));
                    }
                    ConnectorTool::NotMutating => {
                        problems.push(format!("{name} doesn't need approval; leave it out."));
                    }
                    ConnectorTool::Unverifiable => {
                        problems.push(format!("{name}'s current tool binding couldn't be verified."));
                    }
                }
            }
            let mut servers = std::collections::BTreeSet::new();
            for tool in &tools {
                servers.insert(tool.server_id.clone());
            }
            if servers.len() > 1 {
                problems.push("A connector item must name tools from one connection.".to_owned());
            }
            if let Some(max) = max
                && tools.len() == tool_names.len()
                && let Some(first) = tools.first()
            {
                let connector_clean = clean(raw_map.get("connector"), BOT_PLAN_LIMITS.action_chars).unwrap_or_default();
                let action_clean = clean(raw_map.get("action"), BOT_PLAN_LIMITS.action_chars).unwrap_or_default();
                let app = bot_tool_app(&first.model_name).unwrap_or(connector_clean);
                items.push(BotPlanItem::Connector { id, app, action: action_clean, tools, max });
            }
        } else if raw_map.contains_key("site") {
            let shape_ok = keys_allowed(raw_map, &["site", "action", "max"]);
            let raw_site = raw_map.get("site").and_then(Value::as_str);
            let site_ok = shape_ok
                && raw_site.is_some_and(|site| site.len() <= 2048)
                && raw_map.get("action").and_then(Value::as_str) == Some("browse");
            let Some(raw_site) = raw_site.filter(|_| site_ok) else {
                problems.push(format!("Item {} needs a site and action browse.", index + 1));
                continue;
            };
            let max = count_of(raw_map, index, &mut problems);
            let mut host: Option<String> = None;
            if let Some(parsed) = parse_site_host(raw_site)
                && parsed.http
                && !parsed.has_credentials
                && parsed.hostname.len() <= 253
                && !parsed.hostname.is_empty()
                && parsed
                    .hostname
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
                && parsed.hostname.contains('.')
                && !parsed.hostname.ends_with('.')
            {
                host = Some(parsed.hostname.to_lowercase());
            }
            match host {
                None => problems.push(format!("{raw_site} isn't a site hostname.")),
                Some(host) if is_payment_host(&host) => problems.push("Payments always go to the person.".to_owned()),
                Some(_) if !context.facts.authority.other_capabilities.iter().any(|c| c.kind == "browser") => {
                    problems.push("The browser is off for this Bot.".to_owned());
                }
                Some(host) => {
                    if let Some(max) = max {
                        items.push(BotPlanItem::Site { id, host, max });
                    }
                }
            }
        } else if raw_map.contains_key("files") {
            let raw_files = raw_map.get("files").and_then(Value::as_str);
            let action = match raw_map.get("action").and_then(Value::as_str) {
                Some("read") => Some(PlanFileAccess::Read),
                Some("write") => Some(PlanFileAccess::Write),
                _ => None,
            };
            let shape_ok = keys_allowed(raw_map, &["files", "action"])
                && action.is_some()
                && raw_files
                    .is_some_and(|files| !files.trim().is_empty() && !files.contains('\0') && files.len() <= 4096);
            let (Some(raw_files), Some(action)) = (raw_files.filter(|_| shape_ok), action.filter(|_| shape_ok)) else {
                problems.push(format!("Item {} needs a folder and read or write access.", index + 1));
                continue;
            };
            let requested = raw_files.trim();
            if requested == "/" || requested == super::model::BOT_WHOLE_MAC_REQUEST {
                problems.push(format!("Ask for the whole {} with request_access on its own.", local_computer_noun()));
                continue;
            }
            let scope = match context.access {
                Some(access) => access.scope_of(&context.bot_id, requested, action),
                None => PlanScope::Invalid,
            };
            match scope {
                PlanScope::Inside => {
                    items.push(BotPlanItem::Files { id, path: requested.to_owned(), access: action, grant: false });
                }
                PlanScope::Outside { authorization } => {
                    let captured = bot_access_authorization_of(&authorization);
                    match captured {
                        Some(captured) if captured.target == BotAccessTarget::Folder => {
                            outside += 1;
                            if outside > 1 {
                                problems.push("A plan can open one folder outside this Bot's access.".to_owned());
                            } else {
                                folder = Some(captured.clone());
                                items.push(BotPlanItem::Files { id, path: captured.root, access: action, grant: true });
                            }
                        }
                        _ => problems.push(format!("{requested} isn't a folder this Bot can use.")),
                    }
                }
                PlanScope::Invalid => problems.push(format!("{requested} isn't a folder this Bot can use.")),
            }
        } else if raw_map.contains_key("shell") {
            if !keys_allowed(raw_map, &["shell"]) || raw_map.get("shell").and_then(Value::as_str) != Some("bot_home") {
                problems.push("Commands can be declared only in the Bot's own folder.".to_owned());
            } else if !context.facts.authority.shell.enabled {
                problems.push("The shell is off for this Bot.".to_owned());
            } else {
                items.push(BotPlanItem::Shell { id });
            }
        } else if raw_map.contains_key("rule") {
            if !keys_allowed(raw_map, &["rule", "max"]) || clean(raw_map.get("rule"), 200).is_none() {
                problems.push(format!("Item {} needs an exact rule id or label.", index + 1));
                continue;
            }
            let max = count_of(raw_map, index, &mut problems);
            let name = clean(raw_map.get("rule"), 200).unwrap_or_default();
            let lowered = name.to_lowercase();
            let locked = bot_locked_rules();
            let found = locked
                .iter()
                .chain(context.rules.iter())
                .find(|rule| rule.id == name || rule_label(rule).to_lowercase() == lowered)
                .cloned();
            match found {
                None => problems.push(format!("{name} isn't one of this Bot's rules.")),
                Some(rule) if rule.locked || locked.iter().any(|locked_rule| locked_rule.id == rule.id) => {
                    problems.push("Passwords, codes and money always go to the person.".to_owned());
                }
                Some(rule) if rule.behavior != crate::rules::types::BotRuleBehavior::Ask => {
                    problems.push(format!("{} hands steps to the person; a plan can't cover it.", rule_label(&rule)));
                }
                Some(rule) => {
                    if let Some(max) = max {
                        let fingerprint = bot_plan_rule_fingerprint(&rule);
                        rules.push(BotPlanRuleRef { id: rule.id.clone(), fingerprint: fingerprint.clone() });
                        items.push(BotPlanItem::Rule {
                            id,
                            rule_id: rule.id.clone(),
                            rule_fingerprint: fingerprint,
                            label: rule_label(&rule),
                            max,
                        });
                    }
                }
            }
        } else {
            problems.push(format!("Item {} isn't a recognized coverage item.", index + 1));
        }
    }
    if !problems.is_empty() {
        return BotPlanValidation::Err(problems);
    }
    let Some(title) = title else {
        return BotPlanValidation::Err(vec!["Give the plan a title of up to 80 characters.".to_owned()]);
    };
    let Some(why) = why else {
        return BotPlanValidation::Err(vec!["Give a reason of up to 300 characters.".to_owned()]);
    };
    let mut proposal = BotPlanProposal {
        title,
        why,
        steps,
        items,
        authorization: BotPlanAuthorization {
            policy_revision: context.policy_revision.clone(),
            binding_revision: context.binding_revision.clone(),
            proposal_fingerprint: String::new(),
            rules,
            folder,
        },
    };
    proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);
    BotPlanValidation::Ok(proposal)
}

enum ConnectorTool {
    Action(BotClassifiableAction),
    Missing,
    NotMutating,
    Unverifiable,
}

fn check_connector_tool(name: &str, facts: &BotToolFacts) -> ConnectorTool {
    let tools = match (facts.mcp_tools)() {
        Ok(tools) => tools,
        Err(_) => return ConnectorTool::Unverifiable,
    };
    let Some(grant) = tools.get(name) else { return ConnectorTool::Missing };
    if grant.effect != ToolEffect::Mutating {
        return ConnectorTool::NotMutating;
    }
    match describe_mcp_action(name, facts) {
        Ok(Some(action)) => ConnectorTool::Action(action),
        Ok(None) => ConnectorTool::Missing,
        Err(_) => ConnectorTool::Unverifiable,
    }
}

// Compile-time check that the ceiling constant used in messages matches the limit table.
const _: () = assert!(BOT_PLAN_MAX_MS == 3_600_000);
