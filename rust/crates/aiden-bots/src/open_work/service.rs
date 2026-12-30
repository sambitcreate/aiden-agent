//! Open Work service orchestrating store + execution/peer inspection & Stop
//! (`main/services/bot-open-work/service.ts`).

#![allow(clippy::type_complexity)]

use std::sync::Arc;

use serde_json::json;

use crate::open_work::parse::{
    parse_bot_open_work_evidence, parse_bot_open_work_mutation, parse_bot_open_work_snapshot,
};
use crate::open_work::stop::{
    BotLinkedWorkEvidence, BotLinkedWorkExecutionPort, BotLinkedWorkInspection, BotLinkedWorkStopOutcome,
};
use crate::open_work::store::{
    BotOpenWorkOrigin, BotOpenWorkStore, PeerReservation, PeerReservationInput, PublicationGuard,
};
use crate::open_work::types::*;

/// Optional peer exchange port used by [`BotOpenWorkService`].
pub trait BotOpenWorkPeerPort: Send + Sync {
    /// Inspect peer exchange state: `(execution_state, can_stop, peer_bot_id)`.
    fn inspect(&self, bot_id: &str, exchange_id: &str) -> Result<Option<(String, bool, String)>, String>;
    /// Stop a peer exchange.
    fn stop(&self, bot_id: &str, exchange_id: &str, mutation_id: &str) -> Result<BotLinkedWorkStopOutcome, String>;
    /// Read bounded evidence for a peer exchange.
    fn evidence(&self, bot_id: &str, exchange_id: &str, kind: &str) -> Result<Option<BotLinkedWorkEvidence>, String>;
}

/// Options for [`BotOpenWorkService`].
pub struct BotOpenWorkServiceOptions {
    /// Durable Open Work store.
    pub store: Arc<BotOpenWorkStore>,
    /// Optional peer exchange port.
    pub peer: Option<Box<dyn BotOpenWorkPeerPort>>,
    /// Linked work execution port.
    pub execution: Box<dyn BotLinkedWorkExecutionPort>,
    /// Optional change publisher.
    pub publish: Option<Box<dyn Fn(&str) + Send + Sync>>,
}

/// Open Work application service (`createBotOpenWorkService`).
pub struct BotOpenWorkService {
    store: Arc<BotOpenWorkStore>,
    peer: Option<Box<dyn BotOpenWorkPeerPort>>,
    execution: Box<dyn BotLinkedWorkExecutionPort>,
    publish: Option<Box<dyn Fn(&str) + Send + Sync>>,
}

impl BotOpenWorkService {
    /// Construct a new service.
    pub fn new(options: BotOpenWorkServiceOptions) -> Self {
        Self { store: options.store, peer: options.peer, execution: options.execution, publish: options.publish }
    }

    /// Project a live snapshot with execution and peer state.
    pub fn snapshot(&self, bot_id: &str) -> Result<BotOpenWorkSnapshot, String> {
        let mut view = self.store.snapshot(bot_id)?;
        for item in &mut view.items {
            if let BotOpenWorkSource::Peer { exchange_id, peer_bot_id, .. } = &mut item.source {
                match self.peer.as_ref().and_then(|p| p.inspect(bot_id, exchange_id).ok().flatten()) {
                    Some((state, can_stop, resolved_peer)) => {
                        *peer_bot_id = resolved_peer;
                        item.execution = BotOpenWorkExecution { state, can_stop, blocked_reason: None };
                    }
                    None => {
                        item.execution = BotOpenWorkExecution {
                            state: "idle".to_owned(),
                            can_stop: false,
                            blocked_reason: Some("host_unavailable".to_owned()),
                        };
                    }
                }
                continue;
            }
            let Some(input) = item.source.linked_input() else {
                item.execution = BotOpenWorkExecution {
                    state: "idle".to_owned(),
                    can_stop: false,
                    blocked_reason: Some("not_linked".to_owned()),
                };
                continue;
            };
            let sub_id = input.submission_id.to_owned();
            match self.execution.inspect(bot_id, input) {
                Ok(state) => {
                    let stopping =
                        item.last_stop.as_ref().is_some_and(|s| s.state == "requested" || s.state == "uncertain");
                    if let BotLinkedWorkInspection::Terminal { result_entry_id: Some(ref eid), .. } = state {
                        let res_ref = BotOpenWorkSubmissionRef { submission_id: sub_id.clone(), entry_id: eid.clone() };
                        item.links.retain(|l| !matches!(l, BotOpenWorkLink::Result { .. }));
                        item.links
                            .push(BotOpenWorkLink::Result { submission_id: sub_id.clone(), entry_id: eid.clone() });
                        if let Some(comp) = &mut item.completion {
                            comp.result = Some(res_ref);
                        }
                    }
                    let mixed = match &state {
                        BotLinkedWorkInspection::Running { input_submission_ids, .. }
                        | BotLinkedWorkInspection::Interrupted { input_submission_ids, .. } => {
                            input_submission_ids.len() != 1 || input_submission_ids[0] != sub_id
                        }
                        _ => false,
                    };
                    let state_str = if stopping {
                        "stopping"
                    } else {
                        match state {
                            BotLinkedWorkInspection::Queued => "queued",
                            BotLinkedWorkInspection::Running { .. } => "running",
                            BotLinkedWorkInspection::Interrupted { .. } => "interrupted",
                            BotLinkedWorkInspection::Terminal { .. } | BotLinkedWorkInspection::Missing => "idle",
                        }
                    };
                    let can_stop = !stopping
                        && !mixed
                        && matches!(
                            state,
                            BotLinkedWorkInspection::Queued
                                | BotLinkedWorkInspection::Running { .. }
                                | BotLinkedWorkInspection::Interrupted { .. }
                        );
                    item.execution = BotOpenWorkExecution {
                        state: state_str.to_owned(),
                        can_stop,
                        blocked_reason: mixed.then(|| "mixed_inputs".to_owned()),
                    };
                }
                Err(_) => {
                    item.execution = BotOpenWorkExecution {
                        state: "idle".to_owned(),
                        can_stop: false,
                        blocked_reason: Some("host_unavailable".to_owned()),
                    };
                }
            }
        }
        parse_bot_open_work_snapshot(&json!(view))
    }

    /// Store-only snapshot for tool calls (avoids re-entering host execution locks).
    pub fn tool_snapshot(&self, bot_id: &str) -> Result<BotOpenWorkSnapshot, String> {
        self.store.snapshot(bot_id)
    }

    fn enrich(&self, bot_id: &str, result: BotOpenWorkResult) -> BotOpenWorkResult {
        match result {
            BotOpenWorkResult::Ok { ok, mutation_id, replayed, item_id, snapshot, undo, stop } => {
                let enriched = self.snapshot(bot_id).unwrap_or(snapshot);
                BotOpenWorkResult::Ok { ok, mutation_id, replayed, item_id, snapshot: enriched, undo, stop }
            }
            BotOpenWorkResult::Err { ok, code, error, snapshot } => {
                let enriched = snapshot.map(|s| self.snapshot(bot_id).unwrap_or(s));
                BotOpenWorkResult::Err { ok, code, error, snapshot: enriched }
            }
        }
    }

    /// Apply a person mutation, executing and acknowledging any linked Stop durably.
    pub fn mutate_by_person(&self, bot_id: &str, command: BotOpenWorkMutation) -> BotOpenWorkResult {
        let Ok(command) = parse_bot_open_work_mutation(&json!(command)) else {
            return BotOpenWorkResult::Err {
                ok: false,
                code: BotOpenWorkErrorCode::Invalid,
                error: "Review the Open work fields and try again.".to_owned(),
                snapshot: None,
            };
        };
        let mut result = match self.store.mutate(bot_id, command.clone(), "person", None) {
            Ok(r) => r,
            Err(_) => {
                return BotOpenWorkResult::Err {
                    ok: false,
                    code: BotOpenWorkErrorCode::Unavailable,
                    error: "Open work could not confirm this change. Retry the same action to check its outcome."
                        .to_owned(),
                    snapshot: None,
                };
            }
        };
        let accepted_new = matches!(result, BotOpenWorkResult::Ok { replayed: false, .. });

        if let BotOpenWorkResult::Ok { ref snapshot, stop: Some(ref stop_rec), .. } = result
            && matches!(command, BotOpenWorkMutation::Stop { .. } | BotOpenWorkMutation::StopAndDismiss { .. })
            && (stop_rec.state == "requested" || stop_rec.state == "uncertain")
        {
            let target_id = match &command {
                BotOpenWorkMutation::Stop { id, .. } | BotOpenWorkMutation::StopAndDismiss { id, .. } => id.as_str(),
                _ => "",
            };
            let source_item = snapshot.items.iter().find(|i| i.id == target_id);
            let (state_str, reason) = match source_item {
                Some(item) => match &item.source {
                    BotOpenWorkSource::Peer { exchange_id, .. } => {
                        match self.peer.as_ref().map(|p| p.stop(bot_id, exchange_id, command.mutation_id())) {
                            Some(Ok(BotLinkedWorkStopOutcome::MixedInputs)) => {
                                ("blocked", Some("mixed_inputs".to_owned()))
                            }
                            Some(Ok(other)) => (other.as_str(), None),
                            _ => ("uncertain", Some("host_unavailable".to_owned())),
                        }
                    }
                    other => match other.linked_input() {
                        Some(input) => match self.execution.stop(bot_id, input, Some(command.mutation_id())) {
                            Ok(BotLinkedWorkStopOutcome::MixedInputs) => ("blocked", Some("mixed_inputs".to_owned())),
                            Ok(outcome) => (outcome.as_str(), None),
                            Err(_) => ("uncertain", Some("host_unavailable".to_owned())),
                        },
                        None => ("not_running", None),
                    },
                },
                None => ("not_running", None),
            };
            match self.store.acknowledge_stop(bot_id, command.mutation_id(), state_str, reason) {
                Ok(acked) => result = acked,
                Err(_) => {
                    if let Ok(rechecked) = self.store.mutate(bot_id, command, "person", None) {
                        result = rechecked;
                    }
                }
            }
        }

        if (accepted_new || matches!(result, BotOpenWorkResult::Ok { replayed: false, .. }))
            && let Some(pub_fn) = &self.publish
        {
            pub_fn(bot_id);
        }
        self.enrich(bot_id, result)
    }

    /// Apply a Bot-initiated mutation (Stop and Undo belong strictly to the person).
    pub fn mutate_by_bot(
        &self,
        bot_id: &str,
        command: BotOpenWorkMutation,
        origin: BotOpenWorkOrigin,
    ) -> Result<BotOpenWorkResult, String> {
        if matches!(
            command,
            BotOpenWorkMutation::Stop { .. }
                | BotOpenWorkMutation::StopAndDismiss { .. }
                | BotOpenWorkMutation::Undo { .. }
        ) {
            return Ok(BotOpenWorkResult::Err {
                ok: false,
                code: BotOpenWorkErrorCode::Invalid,
                error: "Stopping linked work and Undo belong to the person.".to_owned(),
                snapshot: None,
            });
        }
        if let BotOpenWorkSource::Peer { ref exchange_id, .. } = origin.source
            && !matches!(command, BotOpenWorkMutation::Add { .. })
        {
            let target_id = match &command {
                BotOpenWorkMutation::Edit { id, .. } | BotOpenWorkMutation::Dismiss { id, .. } => id.as_str(),
                _ => "",
            };
            let snap = self.store.snapshot(bot_id)?;
            let allowed = snap.items.iter().find(|i| i.id == target_id).is_some_and(
                |i| matches!(&i.source, BotOpenWorkSource::Peer { exchange_id: ex, .. } if ex == exchange_id),
            );
            if !allowed {
                return Ok(BotOpenWorkResult::Err {
                    ok: false,
                    code: BotOpenWorkErrorCode::Invalid,
                    error: "Peer work can update only its own linked exchange items.".to_owned(),
                    snapshot: None,
                });
            }
        }
        let result = self.store.mutate(bot_id, command, "bot", Some(origin))?;
        if matches!(result, BotOpenWorkResult::Ok { replayed: false, .. })
            && let Some(pub_fn) = &self.publish
        {
            pub_fn(bot_id);
        }
        Ok(result)
    }

    /// Read bounded source or result evidence for an item.
    pub fn evidence(&self, bot_id: &str, item_id: &str, kind: &str) -> Result<Option<BotOpenWorkEvidence>, String> {
        if kind != "source" && kind != "result" {
            return Ok(None);
        }
        let snap = self.store.snapshot(bot_id)?;
        let Some(item) = snap.items.into_iter().find(|i| i.id == item_id) else {
            return Ok(None);
        };
        let ev = match &item.source {
            BotOpenWorkSource::Peer { exchange_id, .. } => match &self.peer {
                Some(p) => p.evidence(bot_id, exchange_id, kind)?,
                None => None,
            },
            other => match other.linked_input() {
                Some(input) => self.execution.evidence(bot_id, input, kind)?,
                None => None,
            },
        };
        ev.map(|evidence| {
            parse_bot_open_work_evidence(&json!(BotOpenWorkEvidence {
                item_id: item_id.to_owned(),
                kind: kind.to_owned(),
                submission_id: evidence.submission_id,
                entry_id: evidence.entry_id,
                title: item.title,
                text: evidence.text,
                truncated: evidence.truncated,
                created_at: evidence.created_at,
            }))
        })
        .transpose()
    }

    /// Forward peer reservation calls to the underlying store.
    pub fn reserve_peer(
        &self,
        bot_id: &str,
        input: PeerReservationInput,
        guard: Option<&dyn PublicationGuard>,
    ) -> Result<(), String> {
        self.store.reserve_peer(bot_id, input, guard)
    }

    /// Forward peer activation to the underlying store.
    pub fn activate_peer(
        &self,
        bot_id: &str,
        exchange_id: &str,
        source: Option<(String, String)>,
        guard: Option<&dyn PublicationGuard>,
    ) -> Result<(), String> {
        self.store.activate_peer(bot_id, exchange_id, source, guard)
    }

    /// Forward peer completion to the underlying store.
    pub fn complete_peer(
        &self,
        bot_id: &str,
        exchange_id: &str,
        outcome: &str,
        at: i64,
        guard: Option<&dyn PublicationGuard>,
    ) -> Result<(), String> {
        self.store.complete_peer(bot_id, exchange_id, outcome, at, guard)
    }

    /// List peer reservations.
    pub fn peer_reservations(&self, bot_id: &str) -> Result<Vec<PeerReservation>, String> {
        self.store.peer_reservations(bot_id)
    }

    /// Release an expired peer reservation.
    pub fn release_peer_reservation(&self, bot_id: &str, exchange_id: &str, expires_at: i64) -> Result<(), String> {
        self.store.release_peer_reservation(bot_id, exchange_id, expires_at)
    }

    /// Discard a peer reservation that was never admitted.
    pub fn discard_peer_reservation(&self, bot_id: &str, exchange_id: &str) -> Result<(), String> {
        self.store.discard_peer_reservation(bot_id, exchange_id)
    }

    /// Forget a deleted Bot.
    pub fn forget_bot(&self, bot_id: &str) -> Result<(), String> {
        self.store.forget_bot(bot_id)?;
        if let Some(pub_fn) = &self.publish {
            pub_fn(bot_id);
        }
        Ok(())
    }
}
