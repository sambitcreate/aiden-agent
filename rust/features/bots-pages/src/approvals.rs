//! Bot tool approvals state, grouping, and card model (`renderer/main/bots/bot-approvals.tsx`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Always-allow eligibility metadata on a Bot approval prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotApprovalAlways {
    pub key: String,
    pub count: usize,
}

/// A pending Bot tool approval prompt (`BotApprovalPrompt`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotApprovalPrompt {
    pub bot_id: String,
    pub wait_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<BotApprovalAlways>,
    #[serde(default)]
    pub auto_would_judge: bool,
}

/// Event emitted when a Bot approval wait is settled elsewhere (`bots:approvalSettled`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotApprovalSettled {
    pub bot_id: String,
    pub wait_id: String,
}

/// Live state machine mirroring `useBotApprovals(botId, onWithdrawn)` in `bot-approvals.tsx`.
///
/// Tracks the active `bot_id`, drops stale prompts immediately when switching Bots or stopping
/// listening (`None`), ignores out-of-date initial fetch responses, and merges pushed prompts.
#[derive(Debug, Clone, Default)]
pub struct BotApprovalsState {
    owner: Option<String>,
    generation: u64,
    prompts: Vec<BotApprovalPrompt>,
}

impl BotApprovalsState {
    pub fn new(bot_id: Option<String>) -> Self {
        Self { owner: bot_id, generation: 1, prompts: Vec::new() }
    }

    /// Current active Bot id (`None` when stopped listening, e.g. bubbled chat).
    pub fn bot_id(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    /// Generation token for matching async `pendingApprovals` responses.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Current waiting approval prompts in arrival order.
    pub fn prompts(&self) -> &[BotApprovalPrompt] {
        &self.prompts
    }

    /// Switches the listened Bot (or stops listening with `None`), clearing stale cards immediately.
    /// Returns `Some(generation)` if a new `pendingApprovals` read should be started.
    pub fn set_bot_id(&mut self, next: Option<String>) -> Option<u64> {
        if self.owner == next {
            return None;
        }
        self.owner = next;
        self.prompts.clear();
        self.generation = self.generation.wrapping_add(1);
        self.owner.as_ref().map(|_| self.generation)
    }

    /// Applies the result of `bots:pendingApprovals` if `generation` is still current.
    pub fn apply_pending(&mut self, generation: u64, pending: Vec<BotApprovalPrompt>) {
        if generation != self.generation || self.owner.is_none() {
            return;
        }
        merge_prompts(&mut self.prompts, pending);
    }

    /// Handles a pushed `bots:approval` notification.
    pub fn on_approval(&mut self, prompt: BotApprovalPrompt) {
        if self.owner.as_deref() == Some(prompt.bot_id.as_str()) {
            merge_prompts(&mut self.prompts, vec![prompt]);
        }
    }

    /// Handles a pushed `bots:approvalSettled` notification. Returns `true` if the wait was
    /// currently shown (meaning it was withdrawn from underneath this view).
    pub fn on_settled(&mut self, settled: &BotApprovalSettled) -> bool {
        if self.owner.as_deref() != Some(settled.bot_id.as_str()) {
            return false;
        }
        let before = self.prompts.len();
        self.prompts.retain(|p| p.wait_id != settled.wait_id);
        self.prompts.len() < before
    }

    /// Optimistically removes a prompt after the person answered it locally.
    pub fn remove(&mut self, wait_id: &str) {
        self.prompts.retain(|p| p.wait_id != wait_id);
    }

    /// Restores a prompt when sending its answer failed.
    pub fn restore(&mut self, prompt: BotApprovalPrompt) {
        if self.owner.as_deref() == Some(prompt.bot_id.as_str()) {
            merge_prompts(&mut self.prompts, vec![prompt]);
        }
    }
}

fn merge_prompts(current: &mut Vec<BotApprovalPrompt>, next: Vec<BotApprovalPrompt>) {
    for prompt in next {
        if let Some(existing) = current.iter_mut().find(|p| p.wait_id == prompt.wait_id) {
            *existing = prompt;
        } else {
            current.push(prompt);
        }
    }
}

/// Grouping key for identical pending approvals (`botApprovalGroupKey`).
pub fn bot_approval_group_key(prompt: &BotApprovalPrompt) -> String {
    if let (Some(args), Some(run)) = (&prompt.arguments_hash, &prompt.run_hash)
        && !args.is_empty()
        && !run.is_empty()
    {
        serde_json::json!([
            prompt.bot_id,
            run,
            args,
            prompt.tool_name,
            prompt.summary,
            prompt.always.as_ref().map(|a| a.key.as_str())
        ])
        .to_string()
    } else {
        serde_json::json!(["wait", prompt.bot_id, prompt.wait_id]).to_string()
    }
}

/// Groups identical pending approvals in one reply into shared cards (`groupBotApprovalPrompts`).
pub fn group_bot_approval_prompts(prompts: &[BotApprovalPrompt]) -> Vec<Vec<BotApprovalPrompt>> {
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, Vec<BotApprovalPrompt>> = BTreeMap::new();
    for prompt in prompts {
        let key = bot_approval_group_key(prompt);
        let entry = map.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            Vec::new()
        });
        entry.push(prompt.clone());
    }
    order.into_iter().filter_map(|k| map.remove(&k)).collect()
}

/// Metadata passed to a host-supplied real approval-card renderer (such as `ChatApprovalCard`),
/// carrying the Bot's identity, Always-allow copy, repeat count note, Auto-mode suggestion,
/// busy/error state, and `aiden-approvals` card headline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotApprovalCardSlotProps {
    /// The Bot's id.
    pub bot_id: String,
    /// The Bot's display name (`requester`, e.g. `"Ada"`).
    pub requester: String,
    /// All grouped wait ids represented by this single card (first wait is primary).
    pub wait_ids: Vec<String>,
    /// Primary approval prompt in the group.
    pub prompt: BotApprovalPrompt,
    /// `aiden_approvals::card_model::approval_headline` for the primary prompt.
    pub headline: String,
    /// Accessible card label: `"Request from {requester}: {headline}"`.
    pub card_label: String,
    /// Live-status announcement: `"{requester} needs approval for {tool}"`.
    pub live_status: String,
    /// Always-allow option `(label, hint)` when `prompt.always` is present:
    /// `("Always allow for {requester}", "{requester} won’t ask again for this. Undo in Settings → Approvals & Automation → Approvals.")`.
    pub always_option: Option<(String, String)>,
    /// Repeat-count notes (e.g. `"You’ve allowed this N times in the last 2 weeks."` when count >= 3).
    pub notes: Vec<String>,
    /// Whether the Auto-mode suggestion (`"Switch to Auto"`) should be offered.
    pub offer_auto: bool,
    /// Whether an answer is currently in flight for any wait in this group.
    pub busy: bool,
    /// Last error from answering this approval group, if any.
    pub error: Option<String>,
    /// Whether keyboard shortcuts (`⌘↩` / `⌘⌫`) are active for this card.
    pub keyboard_shortcuts: bool,
    /// Total number of pending Needs-you cards.
    pub pending_count: usize,
}
