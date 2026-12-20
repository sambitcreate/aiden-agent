//! Bot peer messaging manager, exchange dialog, and durable pending journal
//! (`renderer/main/bots/bot-peers.tsx` + `bot-peer-journal.ts`).

use std::collections::{BTreeMap, HashSet};

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, TextEdit, col, el, row, text, text_input};
use serde::{Deserialize, Serialize};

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
    ReviewApprove { peer_bot_id: String, peer_name: String },
    ReviewRevoke { pair_id: String, pair_revision: String, peer_name: String },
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
}

/// Manager dialog state (`BotPeerManagerDialog`).
#[derive(Debug, Clone)]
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

/// Renders `BotPeerManagerDialog` (`bot-peers.tsx`).
pub fn bot_peer_manager_dialog<S: 'static>(
    state: &BotPeerManagerState,
    saved_changes: &[BotPeerAttempt],
    on_action: crate::ActionCallback<S, BotPeerDialogAction>,
    p: &Pal,
    t: &Type,
) -> El {
    bot_peer_manager_dialog_impl(state, saved_changes, None, on_action, p, t)
}

/// Renders `BotPeerManagerDialog` with a real text input for the routing description and the list of
/// exchanges.
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_peer_manager_dialog_with_edits<S: 'static>(
    state: &BotPeerManagerState,
    saved_changes: &[BotPeerAttempt],
    exchanges: &[BotPeerExchangeRow],
    description: &TextEdit,
    access: fn(&mut S) -> &mut TextEdit,
    on_action: crate::ActionCallback<S, BotPeerDialogAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let cb = on_action.clone();
    let body = bot_peer_manager_dialog_impl(state, saved_changes, Some((description, access)), on_action, p, t);
    let rows = if exchanges.is_empty() {
        vec![field(
            "bot-peer-exchanges-empty",
            "No exchanges yet.",
            None,
            el(),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )]
    } else {
        exchanges
            .iter()
            .map(|exchange| {
                let with = if exchange.direction == "sent" {
                    format!("To {}", exchange.recipient.name)
                } else {
                    format!("From {}", exchange.sender.name)
                };
                let cb = cb.clone();
                let id = exchange.id.clone();
                field(
                    &format!("bot-peer-exchange-{}", exchange.id),
                    &exchange.title,
                    Some(&format!("{with} · {}", exchange_state_label(&exchange.state))),
                    Button::new(format!("bot-peer-view-{}", exchange.id), "View exchange")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::ViewExchange(id.clone())))
                        .build(p, t),
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                )
            })
            .collect()
    };
    body.child(field_set("bot-peer-exchanges-set", "Exchanges", None, rows, Chrome::Settings, p, t))
}

/// A text field's value and where its edits go.
type EditSlot<'a, S> = (&'a TextEdit, fn(&mut S) -> &mut TextEdit);

fn bot_peer_manager_dialog_impl<S: 'static>(
    state: &BotPeerManagerState,
    saved_changes: &[BotPeerAttempt],
    description: Option<EditSlot<'_, S>>,
    on_action: crate::ActionCallback<S, BotPeerDialogAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let disabled = state.busy || !saved_changes.is_empty();
    let mut body = col()
        .key("bot-peer-manager-dialog")
        .role("dialog")
        .label(format!("Bot messaging · {}", state.bot_name))
        .gap(12.0);

    if let Some(err) = &state.error {
        body = body.child(
            el().key("bot-peer-error")
                .role("alert")
                .child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(msg) = &state.message {
        body = body
            .child(el().key("bot-peer-status").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    for row_attempt in saved_changes {
        if let BotPeerAttemptKind::Settings { request } = &row_attempt.kind {
            let req = request.clone();
            let cb = on_action.clone();
            body = body.child(field(
                &format!("bot-peer-retry-{}", request.mutation_id()),
                "Saved change awaiting confirmation",
                Some("Keep the original request until the computer confirms its outcome."),
                Button::new(format!("bot-peer-retry-btn-{}", request.mutation_id()), "Retry saved change")
                    .size(Size::Small)
                    .disabled(state.busy)
                    .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::RetrySavedChange(req.clone())))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
    }

    if let (Some(settings), Some(draft)) = (&state.settings, &state.draft) {
        let mut desc_rows = vec![field(
            "bot-peer-desc-field",
            "When other Bots should ask me",
            Some("A short description of this Bot’s role. This helps route requests; it grants no access."),
            match description {
                Some((edit, access)) => {
                    let cb_desc = on_action.clone();
                    row()
                        .w_full()
                        .min_w(0.0)
                        .px(8.0)
                        .py(6.0)
                        .radius(aiden_theme::generated::RADII.control)
                        .fill(p.input)
                        .border(1.0, p.border_field)
                        .child(
                            text_input(edit, t.regular)
                                .key("bot-peer-desc-input")
                                .role("textbox")
                                .label("When other Bots should ask me")
                                .w_full()
                                .min_w(0.0)
                                .color(p.text)
                                .disabled(disabled)
                                .on_edit(access)
                                .on_input_change(move |s: &mut S, _tx| {
                                    let value = access(s).text.clone();
                                    cb_desc(s, BotPeerDialogAction::EditDescription(value));
                                }),
                        )
                }
                None => el()
                    .key("bot-peer-desc-input")
                    .role("textbox")
                    .label("When other Bots should ask me")
                    .disabled(disabled)
                    .child(text(draft.clone()).font(t.regular).color(p.text)),
            },
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        )];
        if let Some(conflict) = &state.conflict {
            let cb = on_action.clone();
            let conflict_desc = if conflict.routing_description.is_empty() {
                "The computer has a newer version of these settings."
            } else {
                conflict.routing_description.as_str()
            };
            desc_rows.push(field(
                "bot-peer-conflict-row",
                "Changed on another device",
                Some(conflict_desc),
                Button::new("bot-peer-use-latest", "Use latest revision for my description")
                    .size(Size::Small)
                    .disabled(disabled)
                    .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::UseLatestRevision))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
        let cb_save = on_action.clone();
        desc_rows.push(field(
            "bot-peer-save-desc-row",
            "",
            None,
            Button::new("bot-peer-save-desc", "Save description")
                .size(Size::Small)
                .variant(Variant::Accent)
                .disabled(disabled || !state.dirty() || state.conflict.is_some())
                .on_press(move |s: &mut S, _tx| cb_save(s, BotPeerDialogAction::SaveDescription))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        body =
            body.child(field_set("bot-peer-desc-set", "Routing description", None, desc_rows, Chrome::Settings, p, t));

        let mut pair_rows: Vec<El> = Vec::new();
        if settings.pairs.is_empty() {
            pair_rows.push(field(
                "bot-peer-pairs-empty",
                "No Bot pairs approved.",
                None,
                el(),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        } else {
            for pair in &settings.pairs {
                let review = BotPeerDialogAction::ReviewRevoke {
                    pair_id: pair.id.clone(),
                    pair_revision: pair.revision.clone(),
                    peer_name: pair.peer.name.clone(),
                };
                let cb = on_action.clone();
                pair_rows.push(field(
                    &format!("bot-peer-pair-{}", pair.id),
                    &pair.peer.name,
                    Some(&format!("{} and {} can message each other.", state.bot_name, pair.peer.name)),
                    Button::new(format!("bot-peer-revoke-{}", pair.id), "Revoke")
                        .aria_label(format!("Revoke pair with {}", pair.peer.name))
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .disabled(disabled)
                        .on_press(move |s: &mut S, _tx| cb(s, review.clone()))
                        .build(p, t),
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                ));
            }
        }
        let available: Vec<&BotPeerRef> = state
            .catalog
            .iter()
            .flat_map(|catalog| &catalog.bots)
            .filter(|bot| bot.bot_id != state.bot_id)
            .filter(|bot| !settings.pairs.iter().any(|pair| pair.peer.bot_id == bot.bot_id))
            .collect();
        if !available.is_empty() {
            let mut options =
                row().key("bot-peer-candidates").role("radiogroup").label("Bot to approve").wrap().gap(4.0);
            for bot in available {
                let picked = bot.bot_id == state.candidate;
                let name = if bot.available { bot.name.clone() } else { format!("{} · Unavailable", bot.name) };
                let id = bot.bot_id.clone();
                let cb = on_action.clone();
                options = options.child(
                    Button::new(format!("bot-peer-candidate-{}", bot.bot_id), name)
                        .size(Size::Small)
                        .variant(if picked { Variant::Filled } else { Variant::Transparent })
                        .disabled(disabled || !bot.available)
                        .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::ChooseCandidate(id.clone())))
                        .build(p, t)
                        .role("radio")
                        .checked(picked),
                );
            }
            pair_rows.push(options);
        }
        let chosen = state.catalog.as_ref().and_then(|c| {
            c.bots.iter().find(|b| {
                b.bot_id == state.candidate
                    && b.available
                    && b.bot_id != state.bot_id
                    && !settings.pairs.iter().any(|pair| pair.peer.bot_id == b.bot_id)
            })
        });
        let cb_review = on_action.clone();
        let chosen_pair = chosen.map(|b| (b.bot_id.clone(), b.name.clone()));
        pair_rows.push(field(
            "bot-peer-add-row",
            "Add a Bot pair",
            None,
            Button::new("bot-peer-review-pair", "Review pair")
                .size(Size::Small)
                .variant(Variant::Accent)
                .disabled(disabled || chosen_pair.is_none())
                .on_press(move |s: &mut S, _tx| {
                    if let Some((id, name)) = &chosen_pair {
                        cb_review(
                            s,
                            BotPeerDialogAction::ReviewApprove { peer_bot_id: id.clone(), peer_name: name.clone() },
                        );
                    }
                })
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
        body = body.child(field_set("bot-peer-pairs-set", "Approved pairs", None, pair_rows, Chrome::Settings, p, t));
    }

    if let Some(conf) = &state.confirmation {
        let is_approve = matches!(conf.request, BotPeerMutation::Approve { .. });
        let req = conf.request.clone();
        let cb_ok = on_action.clone();
        let cb_cancel = on_action;
        let dialog = col()
            .key("bot-peer-confirm-dialog")
            .role(if is_approve { "dialog" } else { "alertdialog" })
            .label(if is_approve { "Approve Bot pair" } else { "Revoke Bot pair" })
            .gap(8.0)
            .child(text(format!("{} ↔ {}", state.bot_name, conf.peer_name)).font(t.strong).color(p.text))
            .child(
                text(if is_approve {
                    "Both Bots may send requests to each other. Each recipient keeps its own access and rules."
                } else {
                    "This removes the pair’s permission to exchange requests. A Stop acknowledgement is still needed to confirm cancellation of work already running."
                })
                .font(t.small)
                .color(p.text2),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("bot-peer-confirm-cancel", "Cancel")
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx| cb_cancel(s, BotPeerDialogAction::CancelConfirmation))
                            .build(p, t),
                    )
                    .child(
                        Button::new(
                            "bot-peer-confirm-ok",
                            if is_approve { "Approve both directions" } else { "Revoke pair" },
                        )
                        .size(Size::Small)
                        .variant(if is_approve { Variant::Accent } else { Variant::Destructive })
                        .disabled(disabled)
                        .on_press(move |s: &mut S, _tx| cb_ok(s, BotPeerDialogAction::ConfirmMutation(req.clone())))
                        .build(p, t),
                    ),
            );
        body = body.child(dialog);
    }

    body
}

/// Renders `BotPeerExchangeDialog` (`bot-peers.tsx:166-238`).
#[allow(clippy::too_many_arguments, reason = "view function mirrors component props")]
pub fn bot_peer_exchange_dialog<S: 'static>(
    exchange: Option<&BotPeerExchangeDetail>,
    saved_stops: &[BotPeerAttempt],
    confirm_stop: bool,
    busy: bool,
    error: Option<&str>,
    message: Option<&str>,
    on_action: crate::ActionCallback<S, BotPeerDialogAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col().key("bot-peer-exchange-dialog").role("dialog").label("Bot exchange").gap(12.0);
    if let Some(err) = error {
        body = body.child(
            el().key("bot-ex-error")
                .role("alert")
                .child(text(err.to_owned()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(msg) = message {
        body =
            body.child(el().key("bot-ex-msg").role("status").child(text(msg.to_owned()).font(t.small).color(p.text2)));
    }
    for row_attempt in saved_stops {
        if let BotPeerAttemptKind::Stop { request } = &row_attempt.kind {
            let req = request.clone();
            let cb = on_action.clone();
            body = body.child(field(
                &format!("bot-ex-retry-stop-{}", request.mutation_id),
                "Saved Stop awaiting confirmation",
                Some("A sent Stop does not confirm cancellation. The original request is retained."),
                Button::new("bot-ex-retry-stop-btn", "Retry saved Stop")
                    .size(Size::Small)
                    .disabled(busy)
                    .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::RetrySavedStop(req.clone())))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
    }
    if let Some(ex) = exchange {
        body = body.child(
            col()
                .key("bot-ex-request")
                .gap(4.0)
                .child(text(ex.title.clone()).font(t.strong).color(p.text))
                .child(
                    text(format!("{} → {} · {}", ex.sender.name, ex.recipient.name, exchange_state_label(&ex.state)))
                        .font(t.small)
                        .color(p.text2),
                )
                .child(text(ex.request_text.clone()).font(t.small).color(p.text)),
        );
        if let Some(result) = &ex.result {
            let mut shown = col()
                .key("bot-ex-result")
                .gap(4.0)
                .child(text(format!("Result · {}", result.outcome)).font(t.strong).color(p.text))
                .child(text(result.text.clone()).font(t.small).color(p.text));
            if result.truncated {
                shown = shown.child(text("Result shortened by the computer.").font(t.small).color(p.text3));
            }
            body = body.child(shown);
        }
        let host_stop_pending = ex.state == "stopping"
            || ex.last_stop.as_ref().is_some_and(|s| s.state == "requested" || s.state == "uncertain");
        if host_stop_pending && saved_stops.is_empty() {
            let cb = on_action.clone();
            body = body.child(field(
                "bot-ex-host-stop-pending",
                "Stop awaiting acknowledgement",
                Some("The computer already has a pending Stop. Refresh to read its outcome; this device cannot replace the original request."),
                Button::new("bot-ex-refresh", "Refresh exchange")
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::RefreshExchange))
                    .build(p, t),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        }
        if ex.can_stop && !host_stop_pending {
            let cb = on_action.clone();
            body = body.child(
                Button::new("bot-ex-stop", "Stop exchange")
                    .size(Size::Small)
                    .disabled(busy || !saved_stops.is_empty())
                    .on_press(move |s: &mut S, _tx| cb(s, BotPeerDialogAction::RequestStop))
                    .build(p, t),
            );
        }
    }
    if confirm_stop {
        let cb_ok = on_action.clone();
        let cb_cancel = on_action;
        body = body.child(
            col().key("bot-ex-confirm-stop-dialog").role("alertdialog").label("Stop this exchange?").gap(8.0).child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("bot-ex-stop-cancel", "Cancel")
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .on_press(move |s: &mut S, _tx| cb_cancel(s, BotPeerDialogAction::CancelStop))
                            .build(p, t),
                    )
                    .child(
                        Button::new("bot-ex-stop-confirm", "Confirm Stop")
                            .size(Size::Small)
                            .variant(Variant::Destructive)
                            .disabled(busy)
                            .on_press(move |s: &mut S, _tx| cb_ok(s, BotPeerDialogAction::ConfirmStop))
                            .build(p, t),
                    ),
            ),
        );
    }
    body
}
