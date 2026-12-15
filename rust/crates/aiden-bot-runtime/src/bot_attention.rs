//! "Needs you" sidebar attention wiring (`main/services/bot-runtime/bot-attention.ts`).
//!
//! Wires the questions, approvals, hand-offs, access requests, issues, and plans change hooks to
//! a single `bots:attention` broadcast carrying only `{ botId }`, so no sensitive text travels on
//! this channel.

use std::sync::Arc;

use aiden_bots::issues::service::BotIssueService;
use aiden_bots::plans::plans::BotPlans;

use crate::bot_access_requests::BotAccessRequests;
use crate::bot_approvals::BotApprovals;
use crate::bot_handoffs::BotHandoffs;
use crate::bot_questions::BotQuestions;

/// Channel name for sidebar attention updates.
pub const BOTS_ATTENTION_CHANNEL: &str = "bots:attention";

/// Payload broadcast on [`BOTS_ATTENTION_CHANNEL`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAttentionPayload {
    /// Bot id whose attention summary should be re-read.
    pub bot_id: String,
}

/// Minimal `on_change` hook interface for attention sources.
pub trait BotAttentionSource: Send + Sync {
    /// Subscribe to change notifications for a Bot id; returns an unsubscribe closure.
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

impl BotAttentionSource for BotQuestions {
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let sub = self.on_change(move |bot_id| listener(bot_id));
        Box::new(move || sub.call())
    }
}

impl BotAttentionSource for BotApprovals {
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let sub = self.on_change(move |bot_id| listener(bot_id));
        Box::new(move || sub.call())
    }
}

impl BotAttentionSource for BotHandoffs {
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let sub = self.on_change(move |bot_id| listener(bot_id));
        Box::new(move || sub.call())
    }
}

impl BotAttentionSource for BotAccessRequests {
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let sub = self.on_change(move |bot_id| listener(bot_id));
        Box::new(move || sub.call())
    }
}

impl BotAttentionSource for BotIssueService {
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let stop = self.on_change(move |bot_id| listener(bot_id));
        Box::new(stop)
    }
}

impl BotAttentionSource for BotPlans {
    fn subscribe_attention(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        let sub = self.on_change(Arc::new(move |bot_id| listener(bot_id)));
        Box::new(move || sub.off())
    }
}

/// A no-op attention source (useful when an optional subsystem is not attached).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAttentionSource;

impl BotAttentionSource for NoopAttentionSource {
    fn subscribe_attention(&self, _listener: Arc<dyn Fn(&str) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }
}

/// Dependencies for [`wire_bot_attention`].
pub struct BotAttentionDeps<'a> {
    pub questions: &'a dyn BotAttentionSource,
    pub approvals: &'a dyn BotAttentionSource,
    pub handoffs: &'a dyn BotAttentionSource,
    pub access_requests: &'a dyn BotAttentionSource,
    pub issues: &'a dyn BotAttentionSource,
    pub plans: &'a dyn BotAttentionSource,
    pub broadcast: Arc<dyn Fn(&str, BotAttentionPayload) + Send + Sync>,
}

/// Handle returned by [`wire_bot_attention`]; call [`BotAttentionStop::stop`] to unsubscribe all.
pub struct BotAttentionStop {
    stops: Vec<Box<dyn FnOnce() + Send>>,
}

impl BotAttentionStop {
    /// Stop broadcasting `bots:attention` for all wired stores.
    pub fn stop(self) {
        for stop in self.stops {
            stop();
        }
    }
}

/// Start broadcasting `bots:attention`; the returned handle stops it.
pub fn wire_bot_attention(deps: BotAttentionDeps<'_>) -> BotAttentionStop {
    let broadcast = deps.broadcast;
    let listener: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |bot_id: &str| {
        broadcast(BOTS_ATTENTION_CHANNEL, BotAttentionPayload { bot_id: bot_id.to_owned() });
    });
    let stops = vec![
        deps.questions.subscribe_attention(Arc::clone(&listener)),
        deps.approvals.subscribe_attention(Arc::clone(&listener)),
        deps.handoffs.subscribe_attention(Arc::clone(&listener)),
        deps.access_requests.subscribe_attention(Arc::clone(&listener)),
        deps.issues.subscribe_attention(Arc::clone(&listener)),
        deps.plans.subscribe_attention(listener),
    ];
    BotAttentionStop { stops }
}
