//! Isolated subagent inference authority & Bot/root accounting:
//! `main/services/subagents/subagent-bot-runtime.test.ts`.

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::capability::abort::BotAbortSignal;

/// Provider authority fence attached to a selected model runtime.
pub struct SubagentProviderAuthority {
    /// Optional cancellation signal.
    pub signal: Option<BotAbortSignal>,
    /// Revalidate originating authority before crossing worker IPC.
    pub revalidate: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// Prepared isolated stream configuration.
#[derive(Clone)]
pub struct PreparedIsolatedStream {
    /// Prepared model id (must match requested model id).
    pub model_id: String,
    /// API key for the isolated request.
    pub api_key: String,
    /// Optional headers.
    pub headers: HashMap<String, String>,
    /// Optional env vars.
    pub env: HashMap<String, String>,
    /// Optional credential lease signal.
    pub lease_signal: Option<BotAbortSignal>,
}

/// Request sent across worker IPC to an isolated inference process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentInferenceRequest {
    /// Model id.
    pub model_id: String,
    /// Provider id.
    pub provider_id: String,
    /// API key.
    pub api_key: String,
    /// Headers.
    pub headers: HashMap<String, String>,
    /// Environment variables.
    pub env: HashMap<String, String>,
    /// Optional reasoning/thinking level.
    pub reasoning: Option<String>,
}

/// Terminal stop reason of an isolated inference turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentStopReason {
    /// Completed normally.
    Stop,
    /// Aborted by authority or lease signal.
    Aborted,
    /// Refused or failed with error.
    Error,
}

/// Answer returned from an isolated inference turn.
#[derive(Debug, Clone)]
pub struct SubagentAnswer {
    /// Stop reason.
    pub stop_reason: SubagentStopReason,
    /// Response text.
    pub text: String,
    /// Cost in USD.
    pub cost_usd: f64,
}

/// Call-site options that must never override selected source credentials.
#[derive(Clone, Default)]
pub struct SubagentCallOptions {
    /// Ambient API key (must be beaten by selected source auth).
    pub api_key: Option<String>,
    /// Ambient headers (must be beaten by selected source headers).
    pub headers: HashMap<String, String>,
    /// Ambient env (must be beaten by selected source env).
    pub env: HashMap<String, String>,
    /// Optional reasoning level.
    pub reasoning: Option<String>,
    /// Optional header transform hook.
    pub transform_headers:
        Option<Arc<dyn Fn(HashMap<String, String>) -> Result<HashMap<String, String>, String> + Send + Sync>>,
}

/// Isolated inference runner enforcing provider authority before worker IPC.
pub struct IsolatedSubagentRuntime {
    /// Model id.
    pub model_id: String,
    /// Provider id.
    pub provider_id: String,
    /// Authority fence.
    pub authority: SubagentProviderAuthority,
    /// Optional Codex-style isolated stream preparer.
    pub prepare_isolated_stream: Option<Arc<dyn Fn(&str) -> Result<PreparedIsolatedStream, String> + Send + Sync>>,
    /// Source auth loader `(api_key, headers, env)`.
    pub get_auth:
        Arc<dyn Fn() -> Result<(String, HashMap<String, String>, HashMap<String, String>), String> + Send + Sync>,
    /// Worker IPC sink.
    pub send_to_worker: Arc<dyn Fn(SubagentInferenceRequest) -> Result<SubagentAnswer, String> + Send + Sync>,
}

impl IsolatedSubagentRuntime {
    /// Run one isolated inference call, revalidating authority before and after every preparation step.
    pub fn run(&self, call_opts: &SubagentCallOptions) -> SubagentAnswer {
        if let Some(ref sig) = self.authority.signal
            && sig.aborted()
        {
            return SubagentAnswer { stop_reason: SubagentStopReason::Aborted, text: String::new(), cost_usd: 0.0 };
        }
        if (self.authority.revalidate)().is_err() {
            return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
        }

        let (api_key, mut headers, mut env) = if let Some(ref prep) = self.prepare_isolated_stream {
            let Ok(prepared) = prep(&self.model_id) else {
                return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
            };
            if let Some(ref ls) = prepared.lease_signal
                && ls.aborted()
            {
                return SubagentAnswer { stop_reason: SubagentStopReason::Aborted, text: String::new(), cost_usd: 0.0 };
            }
            if prepared.model_id != self.model_id {
                return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
            }
            (prepared.api_key, prepared.headers, prepared.env)
        } else {
            let Ok((k, h, e)) = (self.get_auth)() else {
                return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
            };
            (k, h, e)
        };

        // Revalidate after preparation before transforming headers or sending to worker.
        if let Some(ref sig) = self.authority.signal
            && sig.aborted()
        {
            return SubagentAnswer { stop_reason: SubagentStopReason::Aborted, text: String::new(), cost_usd: 0.0 };
        }
        if (self.authority.revalidate)().is_err() {
            return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
        }

        // Merge ambient headers/env with selected source taking precedence.
        let mut merged_headers = call_opts.headers.clone();
        if let Some(ref tf) = call_opts.transform_headers {
            let Ok(transformed) = tf(merged_headers) else {
                return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
            };
            merged_headers = transformed;
            // Revalidate after awaited transformHeaders!
            if (self.authority.revalidate)().is_err() {
                return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
            }
        }
        for (k, v) in headers.drain() {
            merged_headers.insert(k, v);
        }
        let mut merged_env = call_opts.env.clone();
        for (k, v) in env.drain() {
            merged_env.insert(k, v);
        }

        if let Some(ref sig) = self.authority.signal
            && sig.aborted()
        {
            return SubagentAnswer { stop_reason: SubagentStopReason::Aborted, text: String::new(), cost_usd: 0.0 };
        }
        if (self.authority.revalidate)().is_err() {
            return SubagentAnswer { stop_reason: SubagentStopReason::Error, text: String::new(), cost_usd: 0.0 };
        }

        let req = SubagentInferenceRequest {
            model_id: self.model_id.clone(),
            provider_id: self.provider_id.clone(),
            api_key,
            headers: merged_headers,
            env: merged_env,
            reasoning: call_opts.reasoning.clone(),
        };
        (self.send_to_worker)(req).unwrap_or(SubagentAnswer {
            stop_reason: SubagentStopReason::Error,
            text: String::new(),
            cost_usd: 0.0,
        })
    }
}

/// Bot/root spending ledger for subagent dispatches.
#[derive(Default, Clone)]
pub struct SubagentBotSpendingLedger {
    inner: Arc<Mutex<SpendingState>>,
}

#[derive(Default)]
struct SpendingState {
    bot_usd: HashMap<String, f64>,
    run_usd: HashMap<String, f64>,
    dispatches: HashMap<String, f64>,
}

impl SubagentBotSpendingLedger {
    /// Record a single dispatch across recipient Bot, root Bot, and root run scopes.
    pub fn record_dispatch(&self, dispatch_id: &str, bot_ids: &[&str], run_ids: &[&str], cost_usd: f64) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.dispatches.contains_key(dispatch_id) {
            return;
        }
        st.dispatches.insert(dispatch_id.to_owned(), cost_usd);
        for &b in bot_ids {
            *st.bot_usd.entry(b.to_owned()).or_insert(0.0) += cost_usd;
        }
        for &r in run_ids {
            *st.run_usd.entry(r.to_owned()).or_insert(0.0) += cost_usd;
        }
    }

    /// Spent USD for `bot_id`.
    pub fn bot_spent(&self, bot_id: &str) -> f64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).bot_usd.get(bot_id).copied().unwrap_or(0.0)
    }

    /// Spent USD for `run_id`.
    pub fn run_spent(&self, run_id: &str) -> f64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).run_usd.get(run_id).copied().unwrap_or(0.0)
    }

    /// Number of recorded dispatches.
    pub fn dispatch_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).dispatches.len()
    }
}
