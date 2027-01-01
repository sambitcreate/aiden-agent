//! Keeps the prompt cache of a settled chat warm while its phone may still write
//! (`main/services/pi-cache-warming.ts`, as `packages/cli/src/daemon-chats.ts` uses it).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use aiden_generation_core::prompt_cache::{CacheModel, with_prompt_cache_breakpoints_payload};
use aiden_json::Value;
use aiden_pi_ai::AbortHandle;
use aiden_pi_ai::transport::PayloadFn;
use aiden_pi_ai::types::{Context, Model, SimpleStreamOptions, StopReason};

use super::usage::record_usages;
use super::{
    CliModelRuntime, DaemonChats, IDLE_WARM_LIMIT, IdleWarmerHandle, NEXT_WARMER_ID, lock, memory_enabled_for,
    profile_warms_caches,
};

/// Waits for the time between two cache refreshes.
pub type WarmingTimer = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// A settled chat, and what its last request sent.
pub(super) struct IdleWarmerParams {
    pub(super) chat_id: String,
    pub(super) document_id: String,
    pub(super) provider_id: String,
    pub(super) model_id: String,
    pub(super) settled_updated_at: Option<f64>,
    pub(super) settled_msg_count: usize,
    pub(super) settled_model: Option<String>,
    pub(super) replay_context: Context,
    pub(super) replay_options: SimpleStreamOptions,
    pub(super) stable_head: Option<String>,
    pub(super) told_facts_in_request: Vec<String>,
    pub(super) workspace_root: Option<PathBuf>,
    pub(super) delay_ms: u64,
}

impl DaemonChats {
    /// Spawns a real background idle cache-warming timer loop (up to [`IDLE_WARM_LIMIT`] refreshes)
    /// attached to a settled attended chat.
    pub(super) fn arm_idle_warmer(self: &Arc<Self>, params: IdleWarmerParams) {
        self.cancel_idle_warmer(&params.chat_id);
        let (timer, delay) = (Arc::clone(&self.warming_timer), Duration::from_millis(params.delay_ms));
        let warmer_id = NEXT_WARMER_ID.fetch_add(1, Ordering::SeqCst);
        let cancel = self.warmers_shutdown.child_token();
        let cancel_bg = cancel.clone();
        lock(&self.idle_warmers).insert(
            params.chat_id.clone(),
            IdleWarmerHandle { id: warmer_id, document_id: params.document_id.clone(), cancel },
        );
        let params = Arc::new(params);
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut refreshes_sent = 0usize;
            while refreshes_sent < IDLE_WARM_LIMIT {
                tokio::select! {
                    biased;
                    () = cancel_bg.cancelled() => break,
                    () = timer(delay) => {}
                }
                if cancel_bg.is_cancelled() {
                    break;
                }
                let abort = AbortHandle::new();
                let abort_c = abort.clone();
                let cancel_req = cancel_bg.clone();
                let watch = tokio::spawn(async move {
                    cancel_req.cancelled().await;
                    abort_c.abort();
                });
                let (this_c, params_c) = (Arc::clone(&this), Arc::clone(&params));
                let refreshed = tokio::task::spawn_blocking(move || this_c.refresh_idle_cache(&params_c, abort)).await;
                watch.abort();
                // Nothing went out, or it did not work: no further one is tried.
                if !refreshed.is_ok_and(|went_well| went_well) {
                    break;
                }
                refreshes_sent += 1;
            }
            let mut map = lock(&this.idle_warmers);
            if map.get(&params.chat_id).is_some_and(|h| h.id == warmer_id) {
                map.remove(&params.chat_id);
            }
        });
    }

    /// One refresh of a settled chat's prompt cache. Returns whether the next one may follow.
    fn refresh_idle_cache(&self, params: &IdleWarmerParams, abort: AbortHandle) -> bool {
        if !self.idle_warmer_still_valid(params) {
            return false;
        }
        let Ok(runtime) = CliModelRuntime::open_with_env(&self.agent_dir, self.env.clone()) else { return false };
        let Ok(resolved) = runtime.resolve_runtime_from_context(&params.provider_id, &params.model_id) else {
            return false;
        };
        // Asked again: a fact can be forgotten, or warming turned off, while the keys were read
        // (`pi-cache-warming.ts` `refresh`).
        if abort.is_aborted() || !self.idle_warmer_still_valid(params) {
            return false;
        }
        let on_payload: Option<Box<PayloadFn>> = params.stable_head.clone().map(|head| {
            Box::new(move |payload: &Value, payload_model: &Model| {
                let sent_to = CacheModel { id: Some(&payload_model.id), name: Some(&payload_model.name) };
                with_prompt_cache_breakpoints_payload(payload, &payload_model.api, Some(head.as_str()), sent_to)
            }) as Box<PayloadFn>
        });
        let options = SimpleStreamOptions { max_tokens: Some(1.0), ..params.replay_options.clone() };
        let Ok(reply) = resolved.stream_simple(&params.replay_context, &options, abort, None, on_payload.as_deref())
        else {
            return false;
        };
        // Paid for like any other request, also when it was stopped or failed.
        if let Err(error) = record_usages(&self.state_dir, "cache-warm", std::slice::from_ref(&reply)) {
            self.log_diagnostic(&format!("failed to record a cache refresh for chat {}: {error}", params.chat_id));
        }
        !matches!(reply.stop_reason, StopReason::Error | StopReason::Aborted)
    }

    fn idle_warmer_still_valid(&self, params: &IdleWarmerParams) -> bool {
        let IdleWarmerParams { chat_id, told_facts_in_request, .. } = params;
        let workspace_root = params.workspace_root.as_deref();
        if !profile_warms_caches(&self.agent_dir) {
            return false;
        }
        let Ok(Some(chat)) = self.chat_store.get(chat_id) else {
            return false;
        };
        let now_updated = chat.get("updatedAt").and_then(Value::as_f64);
        let now_count = chat.get("messages").and_then(Value::as_array).map_or(0, Vec::len);
        let now_model = chat.get("model").and_then(Value::as_str);
        if now_updated != params.settled_updated_at
            || now_count != params.settled_msg_count
            || now_model != params.settled_model.as_deref()
        {
            return false;
        }
        if !told_facts_in_request.is_empty() {
            let mem_on = memory_enabled_for(&self.state_dir, workspace_root).unwrap_or(false);
            if !mem_on {
                return false;
            }
            let approved = self.approved_memory_facts(workspace_root);
            for told in told_facts_in_request {
                if !approved.iter().any(|a| a == told) {
                    return false;
                }
            }
        }
        true
    }
}
