//! Bot skill inventory and home-skill content approvals:
//! `main/services/bot-skill-inventory.ts` and `main/services/bot-skill-approvals.ts`.

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_skills::core::DiscoveredSkill;
use aiden_skills::{
    ConfiguredSkill, ResolvedSkillCandidate, SkillRegistryCandidate, SkillSource, configured_skill_candidate,
    discovered_skill_candidate, resolve_skill_candidates,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::issues::store::bot_session_directory;
use crate::json_file::write_private_json;

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let mut h = Sha256::new();
        h.update(key);
        k_block[..32].copy_from_slice(&h.finalize());
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer.finalize());
    out
}

/// Stored approvals filename (`BOT_SKILL_APPROVALS_FILE`).
pub const BOT_SKILL_APPROVALS_FILE: &str = "skill-approvals.json";
/// Maximum skills in Bot capability inventory (`BOT_CAPABILITY_LIMITS.skills`).
pub const BOT_CAPABILITY_SKILLS_LIMIT: usize = 256;

/// Exact content fingerprint of a Bot home skill (`botSkillContentFingerprint`).
pub fn bot_skill_content_fingerprint(name: &str, description: &str, instructions: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"aiden-bot-home-skill-v1\0");
    h.update(name.as_bytes());
    h.update(b"\0");
    h.update(description.as_bytes());
    h.update(b"\0");
    h.update(instructions.as_bytes());
    let digest = h.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Durable per-Bot home-skill approvals store (`createBotSkillApprovals`).
#[derive(Clone)]
pub struct BotSkillApprovals {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl BotSkillApprovals {
    /// Create a new approvals store rooted at `profile_dir`.
    pub fn new(profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>) -> Self {
        Self { profile_dir, locks: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_SKILL_APPROVALS_FILE))
    }

    fn load_unlocked(&self, bot_id: &str) -> HashMap<String, String> {
        let Ok(path) = self.file_of(bot_id) else { return HashMap::new() };
        let Ok(text) = fs::read_to_string(&path) else { return HashMap::new() };
        let Ok(Value::Object(root)) = serde_json::from_str::<Value>(&text) else { return HashMap::new() };
        let Some(Value::Object(map)) = root.get("approved") else { return HashMap::new() };
        let mut out = HashMap::new();
        for (k, v) in map {
            if let Some(s) = v.as_str()
                && s.len() == 64
                && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            {
                out.insert(k.clone(), s.to_owned());
            }
        }
        out
    }

    fn save_unlocked(&self, bot_id: &str, approved: &HashMap<String, String>) -> Result<(), String> {
        write_private_json(&self.file_of(bot_id)?, &json!({ "version": 1, "approved": approved }))
    }

    /// Check whether `stable_id` is approved for `content_fingerprint`.
    pub fn is_approved(&self, bot_id: &str, stable_id: &str, content_fingerprint: &str) -> bool {
        self.load_unlocked(bot_id).get(stable_id).is_some_and(|fp| fp == content_fingerprint)
    }

    /// Record approval of `stable_id` for `content_fingerprint`.
    pub fn approve(&self, bot_id: &str, stable_id: &str, content_fingerprint: &str) -> Result<(), String> {
        let lock = self.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load_unlocked(bot_id);
        map.insert(stable_id.to_owned(), content_fingerprint.to_owned());
        self.save_unlocked(bot_id, &map)
    }

    /// Revoke approval for `stable_id`.
    pub fn revoke(&self, bot_id: &str, stable_id: &str) -> Result<(), String> {
        let lock = self.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load_unlocked(bot_id);
        map.remove(stable_id);
        self.save_unlocked(bot_id, &map)
    }

    /// List all approved `(stable_id -> fingerprint)` entries for `bot_id`.
    pub fn list(&self, bot_id: &str) -> HashMap<String, String> {
        self.load_unlocked(bot_id)
    }
}

/// Configured skill entry (`Skill`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfiguredSkillInput {
    /// Configured skill id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Instructions body.
    pub instructions: String,
    /// Whether enabled.
    pub enabled: bool,
}

/// Discovered skill entry (`DiscoveredSkill`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSkillInput {
    /// Discovered stable id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Instructions body.
    pub instructions: String,
    /// Source (`"global"` or `"workspace"`).
    pub source: String,
    /// Absolute path to `SKILL.md`.
    pub path: String,
    /// Whether model can invoke automatically (default `true`).
    pub model_invocable: Option<bool>,
    /// Whether user can invoke via menu (default `true`).
    pub user_invocable: Option<bool>,
}

/// Resolved capability skill (`BotResolvedSkill`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotCapabilityResolvedSkill {
    /// Opaque HMAC source id (`skill:<b64url>`).
    pub source_id: String,
    /// Display label.
    pub label: String,
    /// Description.
    pub description: String,
    /// Instructions.
    pub instructions: String,
    /// Whether available for automatic model invocation.
    pub available: bool,
    /// Incarnation partition (`"global"` or `"bot:<id>"`).
    pub incarnation_partition: String,
}

/// Runtime-bound skill including main-only stable id and file path (`BotRuntimeResolvedSkill`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRuntimeResolvedSkill {
    /// Capability skill view.
    pub skill: BotCapabilityResolvedSkill,
    /// Main-only registry stable id.
    pub runtime_stable_id: String,
    /// Main-only discovered file path.
    pub runtime_path: Option<String>,
}

/// Dependencies for `resolve_bot_capability_skills` and `resolve_bot_runtime_skill_bindings`.
pub struct BotSkillInventoryDeps {
    /// Optional global enable check.
    pub is_enabled: Option<Box<dyn Fn() -> Result<bool, String> + Send + Sync>>,
    /// Load 32-byte HMAC identity key.
    pub load_identity_key: Box<dyn Fn() -> Result<Vec<u8>, String> + Send + Sync>,
    /// List configured skills.
    pub list_configured: Box<dyn Fn() -> Result<Vec<ConfiguredSkillInput>, String> + Send + Sync>,
    /// Optional Bot id (when resolving for a specific Bot).
    pub bot_id: Option<String>,
    /// Optional Bot managed home path loader.
    pub load_bot_home_path: Option<Box<dyn Fn() -> Result<String, String> + Send + Sync>>,
    /// Discover global (`None`) or workspace (`Some(root)`) skills.
    pub discover: Box<dyn Fn(Option<&str>) -> Result<Vec<DiscoveredSkillInput>, String> + Send + Sync>,
    /// Optional home-skill content approval check (fail closed when `None`).
    pub is_home_skill_approved: Option<Box<dyn Fn(&str, &str) -> Result<bool, String> + Send + Sync>>,
    /// Optional callback for unapproved home skills.
    pub on_unapproved_home_skills: Option<Box<dyn Fn(&[DiscoveredSkillInput]) + Send + Sync>>,
}

fn safe_source_id(key: &[u8], source: &str, stable_id: &str) -> String {
    let mut msg = Vec::new();
    msg.extend_from_slice(b"aiden-bot-skill-source-v1\0");
    msg.extend_from_slice(source.as_bytes());
    msg.push(0);
    msg.extend_from_slice(stable_id.as_bytes());
    format!("skill:{}", URL_SAFE_NO_PAD.encode(hmac_sha256(key, &msg)))
}

/// `discoveredSkillCandidate(skill)`: a Bot's inventory has no workspace permission of its own.
fn discovered_candidate(skill: DiscoveredSkillInput) -> SkillRegistryCandidate {
    let source = if skill.source == "workspace" { SkillSource::Workspace } else { SkillSource::Global };
    let discovered = DiscoveredSkill {
        id: skill.id,
        name: skill.name,
        description: skill.description,
        instructions: skill.instructions,
        model_invocable: skill.model_invocable,
        user_invocable: skill.user_invocable,
        source,
        path: skill.path,
    };
    discovered_skill_candidate(&discovered, None)
}

fn available(skill: &ResolvedSkillCandidate) -> bool {
    skill.available && skill.candidate.model_invocable != Some(false)
}

fn resolved_bot_skills(deps: &BotSkillInventoryDeps) -> Result<(Vec<u8>, Vec<ResolvedSkillCandidate>), String> {
    if let Some(ref is_en) = deps.is_enabled
        && !is_en()?
    {
        return Ok((vec![0u8; 32], Vec::new()));
    }
    let key = (deps.load_identity_key)()?;
    if key.len() != 32 {
        return Err("Bot skill identity key is invalid.".to_owned());
    }
    let configured = (deps.list_configured)()?;
    let home = match deps.load_bot_home_path {
        Some(ref f) => Some(f()?),
        None => None,
    };
    let global_discovered = (deps.discover)(None)?;
    if let Some(ref is_en) = deps.is_enabled
        && !is_en()?
    {
        return Ok((key, Vec::new()));
    }

    let home_skills: Vec<DiscoveredSkillInput> = match home.as_deref() {
        Some(h) => (deps.discover)(Some(h))?.into_iter().filter(|s| s.source == "workspace").collect(),
        None => Vec::new(),
    };
    let mut workspace_approved = Vec::new();
    let mut unapproved = Vec::new();
    for skill in home_skills {
        let fp = bot_skill_content_fingerprint(&skill.name, &skill.description, &skill.instructions);
        let ok = match deps.is_home_skill_approved {
            Some(ref check) => check(&skill.id, &fp)?,
            None => false,
        };
        if ok {
            workspace_approved.push(skill);
        } else {
            unapproved.push(skill);
        }
    }
    if !unapproved.is_empty()
        && let Some(ref cb) = deps.on_unapproved_home_skills
    {
        cb(&unapproved);
    }
    if let Some(ref is_en) = deps.is_enabled
        && !is_en()?
    {
        return Ok((key, Vec::new()));
    }

    // The registry's own candidates and identities, so a grant names the skill a turn runs.
    let configured = configured.into_iter().map(|skill| {
        configured_skill_candidate(&ConfiguredSkill {
            id: skill.id,
            name: skill.name,
            description: skill.description,
            instructions: skill.instructions,
            enabled: skill.enabled,
        })
    });
    let global = global_discovered.into_iter().filter(|skill| skill.source == "global").map(discovered_candidate);
    let candidates: Vec<SkillRegistryCandidate> =
        configured.chain(global).chain(workspace_approved.into_iter().map(discovered_candidate)).collect();
    let mut resolved = resolve_skill_candidates(&candidates);
    // Unavailable entries stay for saved selections, but never crowd out the ones that can run.
    resolved.sort_by_key(|skill| !available(skill));
    resolved.truncate(BOT_CAPABILITY_SKILLS_LIMIT);
    Ok((key, resolved))
}

/// One resolved skill as a Bot's inventory shows it.
fn capability_skill(key: &[u8], bot_id: Option<&str>, skill: &ResolvedSkillCandidate) -> BotCapabilityResolvedSkill {
    let candidate = &skill.candidate;
    BotCapabilityResolvedSkill {
        source_id: safe_source_id(key, candidate.source.as_str(), &candidate.stable_id),
        label: candidate.name.clone(),
        description: candidate.description.clone(),
        instructions: candidate.instructions.clone(),
        available: available(skill),
        incarnation_partition: match candidate.source {
            SkillSource::Workspace => format!("bot:{}", bot_id.unwrap_or("undefined")),
            _ => "global".into(),
        },
    }
}

/// Resolve capability-safe skills (`resolveBotCapabilitySkills`).
pub fn resolve_bot_capability_skills(deps: &BotSkillInventoryDeps) -> Result<Vec<BotCapabilityResolvedSkill>, String> {
    let (key, skills) = resolved_bot_skills(deps)?;
    Ok(skills.iter().map(|skill| capability_skill(&key, deps.bot_id.as_deref(), skill)).collect())
}

/// Resolve runtime skill bindings (`resolveBotRuntimeSkillBindings`).
pub fn resolve_bot_runtime_skill_bindings(
    deps: &BotSkillInventoryDeps,
) -> Result<Vec<BotRuntimeResolvedSkill>, String> {
    let (key, skills) = resolved_bot_skills(deps)?;
    Ok(skills
        .into_iter()
        .map(|skill| BotRuntimeResolvedSkill {
            skill: capability_skill(&key, deps.bot_id.as_deref(), &skill),
            runtime_stable_id: skill.candidate.stable_id,
            runtime_path: skill.candidate.path,
        })
        .collect())
}
