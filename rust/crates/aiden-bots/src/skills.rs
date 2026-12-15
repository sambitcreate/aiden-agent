//! Bot skill validation and proposals:
//! `main/services/bot-skills/validate.ts`, `main/services/bot-skills/proposals.ts`,
//! and `renderer/shared/bot-skill-proposals.ts`.

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_fs::{WriteAtomic, write_file_atomic};
pub use aiden_skills::discovery::parse_skill_md;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::issues::store::bot_session_directory;
use crate::json_file::{slice_utf16, write_private_json};
use crate::memory::scan::{MemoryScanResult, scan_memory_text};
use crate::memory::transcript::ToolDeclaration;
use crate::routine_proposals::ProposalSuggestionBudgetPort;
use crate::skill_inventory::{BotSkillApprovals, bot_skill_content_fingerprint};
use crate::suggestion_budget::BOT_SUGGESTION_LIMIT_MESSAGE;

/// Stored proposals filename (`BOT_SKILL_PROPOSALS_FILE`).
pub const BOT_SKILL_PROPOSALS_FILE: &str = "skill-proposals.json";
/// Chat entry kind for a skill proposal (`BOT_SKILL_PROPOSAL_ENTRY_KIND`).
pub const BOT_SKILL_PROPOSAL_ENTRY_KIND: &str = "aiden.skill-proposal";
/// Chat entry kind for a skill proposal status (`BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND`).
pub const BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND: &str = "aiden.skill-proposal-status";
/// Maximum folder skill length offered for review (`FOLDER_SKILL_REVIEW_CHARS`).
pub const FOLDER_SKILL_REVIEW_CHARS: usize = 60_000;
/// Maximum pending proposals per Bot.
pub const BOT_SKILL_PROPOSAL_LIMIT_PENDING_PER_BOT: usize = 1;
/// Maximum description characters.
pub const BOT_SKILL_PROPOSAL_LIMIT_DESCRIPTION_CHARS: usize = 240;
/// Maximum instructions UTF-8 bytes (16 KB).
pub const BOT_SKILL_PROPOSAL_LIMIT_INSTRUCTIONS_BYTES: usize = 16 * 1024;
/// Maximum reason characters.
pub const BOT_SKILL_PROPOSAL_LIMIT_REASON_CHARS: usize = 280;
/// Maximum preview characters on a card.
pub const BOT_SKILL_PROPOSAL_LIMIT_PREVIEW_CHARS: usize = 64 * 1024;
const SETTLED_KEPT: usize = 50;

/// Check whether a relative or absolute path targets a Bot/agent skill directory
/// (`writesIntoSkillDirectory`).
pub fn writes_into_skill_directory(root: &Path, target: &str) -> bool {
    let candidate = Path::new(target);
    let rel = if candidate.is_absolute() { candidate.strip_prefix(root).unwrap_or(candidate) } else { candidate };
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => Some(os.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        return false;
    }
    if parts[0] == ".agents" {
        return true;
    }
    if parts.len() >= 2
        && matches!(parts[0].as_str(), ".aiden" | ".claude")
        && matches!(parts[1].as_str(), "skills" | "skill")
    {
        return true;
    }
    false
}

/// Draft skill input (`BotSkillDraft`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotSkillDraft {
    /// Lowercase slug name.
    pub name: String,
    /// When to use this skill.
    pub description: String,
    /// Skill instructions body.
    pub instructions: String,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn valid_skill_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    let is_alnum = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9');
    if !is_alnum(bytes[0]) || !is_alnum(bytes[bytes.len() - 1]) {
        return false;
    }
    bytes.iter().all(|&b| is_alnum(b) || b == b'-')
}

/// Format the `SKILL.md` file written for a skill (`botSkillFile`).
pub fn bot_skill_file(draft: &BotSkillDraft) -> String {
    let collapsed = draft.description.split_whitespace().collect::<Vec<_>>().join(" ");
    let quoted = serde_json::to_string(&collapsed).unwrap_or_else(|_| format!("\"{collapsed}\""));
    format!("---\nname: {}\ndescription: {quoted}\n---\n\n{}\n", draft.name, draft.instructions.trim())
}

/// Minimal unified diff (`wholeFileDiff`).
pub fn whole_file_diff(before: &str, after: &str) -> String {
    let a: Vec<&str> = before.split('\n').collect();
    let b: Vec<&str> = after.split('\n').collect();
    let mut lines = vec!["--- current".to_owned(), "+++ proposed".to_owned()];
    let max = a.len().max(b.len());
    for i in 0..max {
        match (a.get(i), b.get(i)) {
            (Some(la), Some(lb)) if la == lb => lines.push(format!(" {la}")),
            (la, lb) => {
                if let Some(x) = la {
                    lines.push(format!("-{x}"));
                }
                if let Some(y) = lb {
                    lines.push(format!("+{y}"));
                }
            }
        }
    }
    lines.join("\n")
}

/// Validation result (`validateBotSkillProposal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotSkillValidationResult {
    /// Valid proposal.
    Ok {
        /// Full rendered `SKILL.md`.
        file: String,
        /// Card preview (diff or full file).
        preview: String,
        /// Whether this updates an existing home skill.
        update: bool,
    },
    /// Invalid proposal with descriptive messages.
    Err {
        /// Refusal messages.
        errors: Vec<String>,
    },
}

/// Validate a skill proposal (`validateBotSkillProposal`).
pub fn validate_bot_skill_proposal(
    input: &BotSkillDraft,
    existing_sources: &HashMap<String, String>,
    current: Option<&str>,
) -> BotSkillValidationResult {
    let mut errors = Vec::new();
    let name = input.name.trim();
    let description = input.description.trim();
    let instructions = input.instructions.trim();

    if !valid_skill_name(name) {
        errors.push(format!("Name must be lowercase letters, numbers and dashes (got “{name}”)."));
    }
    if let Some(source) = existing_sources.get(name)
        && !(source == "workspace" && current.is_some())
    {
        errors.push(format!("A {source} skill is already named “{name}”, so this one would be hidden."));
    }
    if description.is_empty() {
        errors.push("The description must say when to use this skill; an unused skill does nothing.".to_owned());
    } else if description.chars().count() > BOT_SKILL_PROPOSAL_LIMIT_DESCRIPTION_CHARS {
        errors.push(format!("The description is at most {BOT_SKILL_PROPOSAL_LIMIT_DESCRIPTION_CHARS} characters."));
    }
    let bytes = instructions.len();
    if instructions.is_empty() {
        errors.push("The instructions are empty, so the skill would never load.".to_owned());
    } else if bytes > BOT_SKILL_PROPOSAL_LIMIT_INSTRUCTIONS_BYTES {
        let kb = bytes.div_ceil(1024);
        errors.push(format!("Instructions are {kb} KB; the limit is 16 KB."));
    }
    for text in [description, instructions] {
        if let MemoryScanResult::Blocked(threat) = scan_memory_text(text) {
            errors.push(format!("This text was blocked: {}.", threat.as_str()));
            break;
        }
    }
    if !errors.is_empty() {
        return BotSkillValidationResult::Err { errors };
    }
    let file = bot_skill_file(&BotSkillDraft {
        name: name.to_owned(),
        description: description.to_owned(),
        instructions: instructions.to_owned(),
    });
    let collapsed_desc = description.split_whitespace().collect::<Vec<_>>().join(" ");
    // Read back by the loader itself, so what is approved is what would load.
    let parsed = parse_skill_md(&file);
    let roundtrip_ok = parsed.as_ref().is_some_and(|p| {
        p.frontmatter.name.as_deref() == Some(name)
            && p.frontmatter.description.as_deref().unwrap_or("") == collapsed_desc
            && p.body == instructions
    });
    if !roundtrip_ok {
        return BotSkillValidationResult::Err {
            errors: vec![
                "The skill would not read back as written; remove unusual characters from its name or description."
                    .to_owned(),
            ],
        };
    }
    let diff = match current {
        Some(cur) => whole_file_diff(cur, &file),
        None => file.clone(),
    };
    let preview = if utf16_len(&diff) <= BOT_SKILL_PROPOSAL_LIMIT_PREVIEW_CHARS { diff } else { file.clone() };
    BotSkillValidationResult::Ok { file, preview, update: current.is_some() }
}

/// Path to a Bot's home skill file (`botHomeSkillFile`).
pub fn bot_home_skill_file(home: &Path, name: &str) -> PathBuf {
    home.join(".aiden").join("skills").join(name).join("SKILL.md")
}

/// Card data for a skill proposal (`BotSkillProposalEntryData`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotSkillProposalCard {
    /// Proposal id.
    pub proposal_id: String,
    /// Skill name.
    pub name: String,
    /// Skill description.
    pub description: String,
    /// Optional reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Origin (`"bot"` or `"folder"`).
    pub origin: String,
    /// Preview text.
    pub preview: String,
    /// Whether this updates an existing skill.
    pub update: bool,
}

/// Parse a skill proposal card (`botSkillProposalOf`).
pub fn bot_skill_proposal_of(value: &Value) -> Option<BotSkillProposalCard> {
    let card: BotSkillProposalCard = serde_json::from_value(value.clone()).ok()?;
    if !matches!(card.origin.as_str(), "bot" | "folder") || value.get("reason").is_some_and(Value::is_null) {
        return None;
    }
    Some(BotSkillProposalCard {
        name: slice_utf16(&card.name, 200),
        description: slice_utf16(&card.description, 400),
        reason: card.reason.map(|reason| slice_utf16(&reason, 400)),
        preview: slice_utf16(&card.preview, BOT_SKILL_PROPOSAL_LIMIT_PREVIEW_CHARS),
        ..card
    })
}

/// A change of one home skill, for the learning history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSkillAddedChange {
    /// Skill name.
    pub name: String,
    /// The file before, when it replaced one.
    pub before: Option<String>,
    /// The file now.
    pub after: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredProposal {
    proposal_id: String,
    origin: String,
    name: String,
    description: String,
    instructions: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<String>,
    status: String,
    created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decided_at: Option<i64>,
}

/// Outcome of `BotSkillProposalService::propose`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotSkillProposeOutcome {
    /// Proposed and card appended.
    Ok {
        /// Proposal id.
        proposal_id: String,
    },
    /// Refused (`"invalid" | "too_many_pending" | "suggestion_limit"`).
    Refused {
        /// Refusal code.
        code: String,
        /// Refusal messages.
        errors: Vec<String>,
    },
}

/// Outcome of `BotSkillProposalService::answer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotSkillAnswerOutcome {
    /// Settled (`"added"` or `"dismissed"`).
    Ok {
        /// Settled status.
        status: String,
    },
    /// Proposal not found.
    NotFound,
}

/// Dependencies for `BotSkillProposalService`.
pub struct BotSkillProposalDeps {
    /// Profile directory provider.
    pub profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Bot home path provider.
    pub home_path: Arc<dyn Fn(&str) -> Result<PathBuf, String> + Send + Sync>,
    /// Home skill approvals store.
    pub approvals: BotSkillApprovals,
    /// Existing skill sources map `(name -> source)`.
    pub existing_sources: Arc<dyn Fn(&str) -> Result<HashMap<String, String>, String> + Send + Sync>,
    /// Append chat entry callback.
    pub append_entry: Arc<dyn Fn(&str, &str, Value) -> Result<(), String> + Send + Sync>,
    /// Invalidate runtime skill inventory.
    pub invalidate: Arc<dyn Fn() + Send + Sync>,
    /// Records an added skill in the learning history.
    pub record_added: Option<Arc<dyn Fn(&str, &BotSkillAddedChange) -> Result<(), String> + Send + Sync>>,
    /// The shared cap on a Bot's own suggestions (routines, skills, lessons).
    pub suggestion_budget: Option<Arc<dyn ProposalSuggestionBudgetPort>>,
    /// Clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Id generator.
    pub new_id: Arc<dyn Fn() -> String + Send + Sync>,
}

/// Durable Bot skill proposal service (`createBotSkillProposalService`).
#[derive(Clone)]
pub struct BotSkillProposalService {
    inner: Arc<ProposalInner>,
}

struct ProposalInner {
    deps: BotSkillProposalDeps,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl ProposalInner {
    fn bot_lock(&self, bot_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.deps.profile_dir)(), bot_id)?.join(BOT_SKILL_PROPOSALS_FILE))
    }

    fn load_unlocked(&self, bot_id: &str) -> Vec<StoredProposal> {
        let Ok(path) = self.file_of(bot_id) else { return Vec::new() };
        let Ok(text) = fs::read_to_string(&path) else { return Vec::new() };
        let records: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        records.into_iter().filter_map(|record| serde_json::from_value(record).ok()).collect()
    }

    fn save_unlocked(&self, bot_id: &str, records: &[StoredProposal]) -> Result<(), String> {
        let settled_indices: Vec<usize> =
            records.iter().enumerate().filter(|(_, r)| r.status != "pending").map(|(i, _)| i).collect();
        let keep_settled_from = settled_indices.len().saturating_sub(SETTLED_KEPT);
        let kept_settled: std::collections::HashSet<usize> =
            settled_indices[keep_settled_from..].iter().copied().collect();
        let filtered: Vec<&StoredProposal> = records
            .iter()
            .enumerate()
            .filter(|(i, r)| r.status == "pending" || kept_settled.contains(i))
            .map(|(_, r)| r)
            .collect();
        write_private_json(&self.file_of(bot_id)?, &filtered)
    }
}

impl BotSkillProposalService {
    /// Create a new skill proposal service.
    pub fn new(deps: BotSkillProposalDeps) -> Self {
        Self { inner: Arc::new(ProposalInner { deps, locks: Mutex::new(HashMap::new()) }) }
    }

    /// Propose a new or updated home skill (`propose`).
    pub fn propose(
        &self,
        bot_id: &str,
        draft: &BotSkillDraft,
        reason: Option<&str>,
    ) -> Result<BotSkillProposeOutcome, String> {
        self.propose_with(bot_id, draft, reason, &|kind, data| (self.inner.deps.append_entry)(bot_id, kind, data))
    }

    /// [`Self::propose`], showing the card through the calling tool's own conversation write.
    pub fn propose_with(
        &self,
        bot_id: &str,
        draft: &BotSkillDraft,
        reason: Option<&str>,
        append: &dyn Fn(&str, Value) -> Result<(), String>,
    ) -> Result<BotSkillProposeOutcome, String> {
        let lock = self.inner.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut records = self.inner.load_unlocked(bot_id);
        if records.iter().filter(|r| r.status == "pending").count() >= BOT_SKILL_PROPOSAL_LIMIT_PENDING_PER_BOT {
            return Ok(BotSkillProposeOutcome::Refused {
                code: "too_many_pending".into(),
                errors: vec!["The person has a skill to look at already. Wait for their answer.".into()],
            });
        }
        let reason_trimmed = reason.map(str::trim).filter(|s| !s.is_empty());
        if let Some(r) = reason_trimmed
            && r.chars().count() > BOT_SKILL_PROPOSAL_LIMIT_REASON_CHARS
        {
            return Ok(BotSkillProposeOutcome::Refused {
                code: "invalid".into(),
                errors: vec![format!("The reason is at most {BOT_SKILL_PROPOSAL_LIMIT_REASON_CHARS} characters.")],
            });
        }
        let home = (self.inner.deps.home_path)(bot_id)?;
        let current = fs::read_to_string(bot_home_skill_file(&home, draft.name.trim())).ok();
        let existing = (self.inner.deps.existing_sources)(bot_id)?;
        let (file, preview, update) = match validate_bot_skill_proposal(draft, &existing, current.as_deref()) {
            BotSkillValidationResult::Ok { file, preview, update } => (file, preview, update),
            BotSkillValidationResult::Err { errors } => {
                return Ok(BotSkillProposeOutcome::Refused { code: "invalid".into(), errors });
            }
        };
        let proposal_id = (self.inner.deps.new_id)();
        let desc = draft.description.split_whitespace().collect::<Vec<_>>().join(" ");
        let record = StoredProposal {
            proposal_id: proposal_id.clone(),
            origin: "bot".into(),
            name: draft.name.trim().to_owned(),
            description: desc.clone(),
            instructions: draft.instructions.trim().to_owned(),
            reason: reason_trimmed.map(str::to_owned),
            file: Some(file),
            status: "pending".into(),
            created_at: (self.inner.deps.now)(),
            decided_at: None,
        };
        let card = BotSkillProposalCard {
            proposal_id: proposal_id.clone(),
            name: record.name.clone(),
            description: desc,
            reason: record.reason.clone(),
            origin: "bot".into(),
            preview,
            update,
        };
        records.push(record);
        let card = serde_json::to_value(&card).map_err(|e| e.to_string())?;
        let mut show = || {
            self.inner.save_unlocked(bot_id, &records)?;
            append(BOT_SKILL_PROPOSAL_ENTRY_KIND, card.clone())?;
            Ok(true)
        };
        // A skill the Bot offers is one of its own suggestions; a skill found in its folder is not.
        let offered = match &self.inner.deps.suggestion_budget {
            Some(budget) => budget.offer(bot_id, "skill", false, &mut show)?,
            None => show()?,
        };
        if !offered {
            return Ok(BotSkillProposeOutcome::Refused {
                code: "suggestion_limit".into(),
                errors: vec![BOT_SUGGESTION_LIMIT_MESSAGE.into()],
            });
        }
        Ok(BotSkillProposeOutcome::Ok { proposal_id })
    }

    /// Create a review card for a hand-placed folder skill (`reviewExisting`).
    pub fn review_existing(&self, bot_id: &str, skill: &BotSkillDraft) -> Result<(), String> {
        let lock = self.inner.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if utf16_len(&skill.instructions) > FOLDER_SKILL_REVIEW_CHARS {
            return Ok(());
        }
        let mut records = self.inner.load_unlocked(bot_id);
        let fp = bot_skill_content_fingerprint(&skill.name, &skill.description, &skill.instructions);
        if records.iter().any(|r| {
            r.origin == "folder" && bot_skill_content_fingerprint(&r.name, &r.description, &r.instructions) == fp
        }) {
            return Ok(());
        }
        let proposal_id = (self.inner.deps.new_id)();
        let record = StoredProposal {
            proposal_id: proposal_id.clone(),
            origin: "folder".into(),
            name: skill.name.clone(),
            description: skill.description.clone(),
            instructions: skill.instructions.clone(),
            reason: None,
            file: None,
            status: "pending".into(),
            created_at: (self.inner.deps.now)(),
            decided_at: None,
        };
        let card = BotSkillProposalCard {
            proposal_id,
            name: record.name.clone(),
            description: record.description.clone(),
            reason: None,
            origin: "folder".into(),
            preview: skill.instructions.clone(),
            update: false,
        };
        records.push(record);
        self.inner.save_unlocked(bot_id, &records)?;
        let val = serde_json::to_value(&card).map_err(|e| e.to_string())?;
        (self.inner.deps.append_entry)(bot_id, BOT_SKILL_PROPOSAL_ENTRY_KIND, val)
    }

    /// Answer a proposal, returning `NotFound` if missing (`answer`).
    pub fn answer(&self, bot_id: &str, proposal_id: &str, decision: &str) -> Result<BotSkillAnswerOutcome, String> {
        let lock = self.inner.bot_lock(bot_id);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut records = self.inner.load_unlocked(bot_id);
        let Some(idx) = records.iter().position(|r| r.proposal_id == proposal_id) else {
            return Ok(BotSkillAnswerOutcome::NotFound);
        };
        if records[idx].status != "pending" {
            return Ok(BotSkillAnswerOutcome::Ok { status: records[idx].status.clone() });
        }
        if decision == "add" {
            if records[idx].origin == "bot" {
                let home = (self.inner.deps.home_path)(bot_id)?;
                let target = bot_home_skill_file(&home, &records[idx].name);
                let before = fs::read_to_string(&target).ok();
                let after = records[idx].file.clone().ok_or("The skill file is missing.")?;
                let options = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..WriteAtomic::default() };
                write_file_atomic(&target, after.as_bytes(), options).map_err(|error| error.to_string())?;
                if let Some(record_added) = &self.inner.deps.record_added {
                    record_added(bot_id, &BotSkillAddedChange { name: records[idx].name.clone(), before, after })?;
                }
            }
            let fp = bot_skill_content_fingerprint(
                &records[idx].name,
                &records[idx].description,
                &records[idx].instructions,
            );
            self.inner.deps.approvals.approve(bot_id, &fp, &fp)?;
            (self.inner.deps.invalidate)();
        }
        let status = if decision == "add" { "added" } else { "dismissed" };
        (self.inner.deps.append_entry)(
            bot_id,
            BOT_SKILL_PROPOSAL_STATUS_ENTRY_KIND,
            json!({ "proposalId": records[idx].proposal_id, "status": status }),
        )?;
        records[idx].status = status.to_owned();
        records[idx].decided_at = Some((self.inner.deps.now)());
        self.inner.save_unlocked(bot_id, &records)?;
        Ok(BotSkillAnswerOutcome::Ok { status: status.to_owned() })
    }

    /// Desktop `respond`: errors if proposal is not found.
    pub fn respond(&self, bot_id: &str, proposal_id: &str, decision: &str) -> Result<String, String> {
        match self.answer(bot_id, proposal_id, decision)? {
            BotSkillAnswerOutcome::Ok { status } => Ok(status),
            BotSkillAnswerOutcome::NotFound => Err("This skill suggestion is no longer available.".to_owned()),
        }
    }
}

/// `PROPOSE_SKILL_TOOL_NAME`.
pub const PROPOSE_SKILL_TOOL_NAME: &str = "propose_skill";

/// The `propose_skill` declaration. Offered only on turns the person is present for; nothing loads
/// until they press Add on the card.
pub fn propose_skill_tool_declaration() -> ToolDeclaration {
    ToolDeclaration {
        name: PROPOSE_SKILL_TOOL_NAME.into(),
        description: "Propose a skill when you just completed a multi-step procedure the person liked and will want again. A skill costs nothing until it is used. Prefer it to adding long notes to memory. The person sees the skill on a card and decides; it loads only if they add it. name: lowercase letters, numbers and dashes. description: when to use it. instructions: the steps, at most 16 KB.".into(),
        parameters: json!({
            "type": "object",
            "required": ["name", "description", "instructions"],
            "properties": {
                "name": { "type": "string", "maxLength": 48 },
                "description": { "type": "string", "maxLength": BOT_SKILL_PROPOSAL_LIMIT_DESCRIPTION_CHARS },
                "instructions": { "type": "string" },
                "reason": {
                    "type": "string",
                    "maxLength": BOT_SKILL_PROPOSAL_LIMIT_REASON_CHARS,
                    "description": "One line on why it would help them."
                }
            },
            "additionalProperties": false
        }),
    }
}

/// One `propose_skill` call: the JSON the model reads, and whether it is an error.
pub fn execute_propose_skill_tool(
    service: &BotSkillProposalService,
    bot_id: &str,
    params: &Value,
    append: &dyn Fn(&str, Value) -> Result<(), String>,
) -> Result<(Value, bool), String> {
    let text = |key: &str| params.get(key).and_then(Value::as_str);
    let draft = BotSkillDraft {
        name: text("name").unwrap_or_default().to_owned(),
        description: text("description").unwrap_or_default().to_owned(),
        instructions: text("instructions").unwrap_or_default().to_owned(),
    };
    Ok(match service.propose_with(bot_id, &draft, text("reason"), append)? {
        BotSkillProposeOutcome::Ok { .. } => (
            json!({
                "ok": true,
                "message": "I've shown the person the skill. Don't ask again unless they bring it up."
            }),
            false,
        ),
        BotSkillProposeOutcome::Refused { code, errors } => {
            (json!({ "ok": false, "code": code, "errors": errors }), true)
        }
    })
}
