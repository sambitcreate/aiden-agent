//! Bot peer messaging manager, exchange dialog, and durable pending journal
//! (`renderer/main/bots/bot-peers.tsx` + `bot-peer-journal.ts`).

mod view;

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

pub use view::{BotPeerExchangeProps, BotPeerManagerProps, bot_peer_exchange_dialogs, bot_peer_manager_dialogs};

/// Max age (24h) before an unconfirmed Stop requires a freshly matching pending host receipt.
pub const BOT_PEER_STOP_RETRY_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1_000;

/// Peer Bot summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerRef {
    pub bot_id: String,
    pub name: String,
    #[serde(default)]
    pub available: bool,
}

/// One approved Bot pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerPair {
    pub id: String,
    pub revision: String,
    pub peer: BotPeerRef,
}

/// Settings snapshot for a Bot's peer messaging (`BotPeerSettings`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerSettings {
    pub bot_id: String,
    pub revision: String,
    pub routing_description: String,
    pub pairs: Vec<BotPeerPair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_mutation_id: Option<String>,
}

/// Catalog of Bots available for pairing (`BotPeerCatalog`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerCatalog {
    pub revision: String,
    pub bots: Vec<BotPeerRef>,
}

/// Stop receipt attached to an exchange (`BotPeerStopReceipt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerStopReceipt {
    pub mutation_id: String,
    /// `"requested" | "uncertain" | "stopped" | "not_running" | "blocked"`
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub at: i64,
}

/// Detailed peer exchange (`BotPeerExchangeDetail`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerExchangeDetail {
    pub id: String,
    pub revision: String,
    pub title: String,
    pub direction: String,
    pub kind: String,
    pub state: String,
    pub return_state: String,
    pub sender: BotPeerRef,
    pub recipient: BotPeerRef,
    pub request_text: String,
    pub can_stop: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_stop: Option<BotPeerStopReceipt>,
    /// The outcome word and the text the other Bot sent back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<BotPeerExchangeResult>,
    /// Why it can't go on (`"mixed_inputs"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
}

/// The message or reply behind an exchange (`bots:peers:evidence`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerEvidence {
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

/// What an exchange came back with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerExchangeResult {
    pub outcome: String,
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

/// One row of the exchange list (`BotPeerExchangeSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerExchangeRow {
    pub id: String,
    pub title: String,
    pub direction: String,
    pub state: String,
    pub sender: BotPeerRef,
    pub recipient: BotPeerRef,
}

/// What a Stop came to (`stopOutcome`).
pub fn peer_stop_outcome(receipt: &BotPeerStopReceipt) -> &'static str {
    match (receipt.state.as_str(), receipt.reason.as_deref()) {
        ("stopped", _) => "The computer confirmed the linked work stopped.",
        ("not_running", _) => "The computer confirmed this exchange has no running work.",
        ("blocked", Some("mixed_inputs")) => "The computer refused Stop because this run includes other inputs.",
        ("blocked", _) => "The computer could not stop the linked work.",
        _ => "Stop is awaiting the computer’s acknowledgement.",
    }
}

/// `returnLabel`.
fn exchange_return_label(state: &str) -> &'static str {
    match state {
        "reserved" => "Return will follow",
        "waiting" => "Return waiting",
        "queued" => "Return queued",
        "delivered" => "Return delivered",
        _ => "No reply expected",
    }
}

/// `stateLabel`.
pub fn exchange_state_label(state: &str) -> &'static str {
    match state {
        "waiting" => "Waiting",
        "queued" => "Queued",
        "running" => "Working",
        "interrupted" => "Interrupted",
        "stopping" => "Stop awaiting acknowledgement",
        "completed" => "Completed",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        "expired" => "Expired",
        _ => "Outcome unconfirmed",
    }
}

/// Mutation request for peer settings (`BotPeerMutation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BotPeerMutation {
    Describe {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "mutationId")]
        mutation_id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
        #[serde(rename = "routingDescription")]
        routing_description: String,
    },
    Approve {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "mutationId")]
        mutation_id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
        #[serde(rename = "catalogRevision")]
        catalog_revision: String,
        #[serde(rename = "peerBotId")]
        peer_bot_id: String,
    },
    Revoke {
        #[serde(rename = "botId")]
        bot_id: String,
        #[serde(rename = "mutationId")]
        mutation_id: String,
        #[serde(rename = "expectedRevision")]
        expected_revision: String,
        #[serde(rename = "pairId")]
        pair_id: String,
        #[serde(rename = "pairRevision")]
        pair_revision: String,
    },
}

impl BotPeerMutation {
    pub fn bot_id(&self) -> &str {
        match self {
            Self::Describe { bot_id, .. } | Self::Approve { bot_id, .. } | Self::Revoke { bot_id, .. } => bot_id,
        }
    }

    pub fn mutation_id(&self) -> &str {
        match self {
            Self::Describe { mutation_id, .. }
            | Self::Approve { mutation_id, .. }
            | Self::Revoke { mutation_id, .. } => mutation_id,
        }
    }
}

/// Stop mutation request (`BotPeerStopMutation`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerStopMutation {
    pub bot_id: String,
    pub exchange_id: String,
    pub mutation_id: String,
    pub expected_revision: String,
}

/// One durable pending peer attempt (`BotPeerAttempt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotPeerAttemptKind {
    Settings { request: BotPeerMutation },
    Stop { request: BotPeerStopMutation },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotPeerAttempt {
    pub kind: BotPeerAttemptKind,
    pub created_at: i64,
    pub attempts: u32,
}

impl BotPeerAttempt {
    pub fn bot_id(&self) -> &str {
        match &self.kind {
            BotPeerAttemptKind::Settings { request } => request.bot_id(),
            BotPeerAttemptKind::Stop { request } => &request.bot_id,
        }
    }

    pub fn mutation_id(&self) -> &str {
        match &self.kind {
            BotPeerAttemptKind::Settings { request } => request.mutation_id(),
            BotPeerAttemptKind::Stop { request } => &request.mutation_id,
        }
    }
}

/// Durable journal for pending peer settings and Stop requests (`bot-peer-journal.ts`).
#[derive(Debug, Clone, Default)]
pub struct BotPeerJournal {
    entries: BTreeMap<String, BotPeerAttempt>,
    deleted_bots: HashSet<String>,
}

impl BotPeerJournal {
    pub fn pending(&self, bot_id: &str) -> Vec<BotPeerAttempt> {
        self.entries.values().filter(|a| a.bot_id() == bot_id).cloned().collect()
    }

    pub fn pending_bot_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.entries.values().map(|a| a.bot_id().to_owned()).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Records or retries an attempt. Enforces deletion fencing and 24h Stop expiry rule.
    pub fn record(
        &mut self,
        kind: BotPeerAttemptKind,
        now_ms: i64,
        retry: bool,
        fresh_exchange: Option<&BotPeerExchangeDetail>,
    ) -> Result<BotPeerAttempt, String> {
        let bot_id = match &kind {
            BotPeerAttemptKind::Settings { request } => request.bot_id().to_owned(),
            BotPeerAttemptKind::Stop { request } => request.bot_id.clone(),
        };
        if self.deleted_bots.contains(&bot_id) {
            return Err("This Bot was deleted; pending changes cannot be recorded.".to_owned());
        }
        let mutation_id = match &kind {
            BotPeerAttemptKind::Settings { request } => request.mutation_id().to_owned(),
            BotPeerAttemptKind::Stop { request } => request.mutation_id.clone(),
        };
        let key = format!("{bot_id}:{mutation_id}");
        if let Some(existing) = self.entries.get_mut(&key) {
            if retry && matches!(existing.kind, BotPeerAttemptKind::Stop { .. }) {
                let age = now_ms - existing.created_at;
                if age >= BOT_PEER_STOP_RETRY_MAX_AGE_MS {
                    let host_matches = fresh_exchange.and_then(|ex| ex.last_stop.as_ref()).is_some_and(|s| {
                        s.mutation_id == mutation_id && (s.state == "requested" || s.state == "uncertain")
                    });
                    if !host_matches {
                        return Err(
                            "This saved Stop is too old to retry without a matching pending receipt from the computer."
                                .to_owned(),
                        );
                    }
                }
            }
            existing.attempts += 1;
            return Ok(existing.clone());
        }
        let attempt = BotPeerAttempt { kind, created_at: now_ms, attempts: 1 };
        self.entries.insert(key, attempt.clone());
        Ok(attempt)
    }

    pub fn clear(&mut self, bot_id: &str, mutation_id: &str) {
        self.entries.remove(&format!("{bot_id}:{mutation_id}"));
    }

    /// Settles a pending settings attempt if `settings.last_mutation_id` matches.
    pub fn settle_settings(&mut self, settings: &BotPeerSettings) -> bool {
        let Some(last) = &settings.last_mutation_id else {
            return false;
        };
        let key = format!("{}:{last}", settings.bot_id);
        self.entries.remove(&key).is_some()
    }

    /// Settles a pending Stop attempt when the host reports a terminal stop state (`stopped`, `not_running`, `blocked`).
    pub fn settle_stop(&mut self, bot_id: &str, exchange: &BotPeerExchangeDetail) -> bool {
        let Some(stop) = &exchange.last_stop else {
            return false;
        };
        let terminal = matches!(stop.state.as_str(), "stopped" | "not_running" | "blocked");
        if !terminal {
            return false;
        }
        let key = format!("{bot_id}:{}", stop.mutation_id);
        self.entries.remove(&key).is_some()
    }

    /// Confirmed Bot deletion: clears all pending peer journals and fences late recreation.
    pub fn forget_bot(&mut self, bot_id: &str) -> bool {
        self.deleted_bots.insert(bot_id.to_owned());
        let before = self.entries.len();
        self.entries.retain(|_, v| v.bot_id() != bot_id);
        self.entries.len() < before
    }
}

/// Confirmation modal state in `BotPeerManagerDialog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPeerConfirmation {
    pub peer_name: String,
    pub request: BotPeerMutation,
}

/// Actions emitted by `BotPeerManagerDialog` and `BotPeerExchangeDialog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPeerDialogAction {
    ReviewApprove {
        peer_bot_id: String,
        peer_name: String,
    },
    ReviewRevoke {
        pair_id: String,
        pair_revision: String,
        peer_name: String,
    },
    EditDescription(String),
    ChooseCandidate(String),
    ViewExchange(String),
    CloseExchange,
    ConfirmMutation(BotPeerMutation),
    CancelConfirmation,
    SaveDescription,
    UseLatestRevision,
    RetrySavedChange(BotPeerMutation),
    RequestStop,
    ConfirmStop,
    CancelStop,
    RetrySavedStop(BotPeerStopMutation),
    RefreshExchange,
    /// Shows the message behind the exchange (`"source"`) or its reply (`"result"`).
    ReadEvidence(&'static str),
    /// Close the manager; asks first when the description was changed.
    Close,
    KeepEditing,
    Discard,
    /// Read what could not be read again.
    Reload,
}

/// Manager dialog state (`BotPeerManagerDialog`).
#[derive(Debug, Clone, Default)]
pub struct BotPeerManagerState {
    pub bot_id: String,
    pub bot_name: String,
    pub settings: Option<BotPeerSettings>,
    pub catalog: Option<BotPeerCatalog>,
    pub baseline: Option<BotPeerSettings>,
    pub conflict: Option<BotPeerSettings>,
    pub draft: Option<String>,
    pub candidate: String,
    pub confirmation: Option<BotPeerConfirmation>,
    pub busy: bool,
    pub error: Option<String>,
    pub message: Option<String>,
    /// "Discard changes?" is asked.
    pub leaving: bool,
    pub settings_failed: bool,
    pub catalog_failed: bool,
    pub exchanges: BotPeerExchanges,
}

/// The Bot's exchanges, as far as they were read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum BotPeerExchanges {
    #[default]
    Loading,
    Failed,
    Read(Vec<BotPeerExchangeRow>),
}

impl BotPeerManagerState {
    /// Applies a fresh host settings snapshot while protecting an unsaved description draft
    /// from silent rebasing over a concurrent phone/other-device edit (`acceptSettings`).
    pub fn accept_settings(&mut self, latest: BotPeerSettings, description_saved: bool) {
        let overlapping = !description_saved
            && self.baseline.as_ref().is_some_and(|b| {
                self.draft.as_deref().is_some_and(|d| d != b.routing_description)
                    && latest.routing_description != b.routing_description
            });
        // Compared with the old baseline: an untouched draft follows a newer description.
        let untouched = self.draft.as_deref() == self.baseline.as_ref().map(|b| b.routing_description.as_str());
        if description_saved || self.draft.is_none() || untouched {
            self.draft = Some(latest.routing_description.clone());
        }
        if !overlapping {
            self.baseline = Some(latest.clone());
        }
        self.conflict = if overlapping { Some(latest.clone()) } else { None };
        self.settings = Some(latest);
    }

    pub fn dirty(&self) -> bool {
        match (&self.draft, &self.baseline) {
            (Some(d), Some(b)) => d != &b.routing_description,
            _ => false,
        }
    }
}
