//! Requests that wait out a provider's usage limit instead of failing: a chat's own, its helpers' and a
//! Bot's (`streamSimpleWaitingOutUsageLimits` in main/services/usage-limit-stream.ts).

use std::sync::{Arc, Mutex, PoisonError};

use aiden_generation_core::contracts::UsageOwner;
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, Message, Model};
use aiden_providers::runtime::resolve_model_runtime_with;

use super::{PiRuntime, UsageLimitWaitBridge, usage_notice};
use crate::app::UiEvent;
use crate::turns::Event;

impl PiRuntime {
    /// TS `SubagentRuntimeRegistry.childStreamOptions` for a chat's helper: its requests wait out
    /// provider usage limits as the parent chat's would (the wait is the chat's), the chat's
    /// spending limit is checked again before every send (also after Retry now), and each
    /// response's cost counts toward the chat (`createSpendingMeter({ owner: chat })`).
    #[allow(clippy::too_many_arguments, reason = "mirrors stream_child_with_thinking plus the owning chat")]
    pub fn stream_child_for_chat(
        &self,
        chat_id: &str,
        provider_id: &str,
        model_id: &str,
        thinking_level: Option<&str>,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let Some(bridge) = self.usage_limits.clone().filter(|_| !chat_id.is_empty()) else {
            return self.stream_child_with_thinking(
                provider_id,
                model_id,
                thinking_level,
                system_prompt,
                messages,
                tools,
            );
        };
        let resolved = resolve_model_runtime_with(&self.dependencies(None), provider_id, model_id, None, None)?;
        let model = resolved.model.clone();
        let local = aiden_provider_prefs::helpers::is_local_provider_deployment(
            resolved.provider.deployment.as_deref(),
            Some(resolved.provider.base_url.as_str()),
        );
        let meter = aiden_limits::meter::SpendingMeter::new(aiden_limits::meter::SpendingMeterOptions {
            spending: bridge.limits.spending.clone(),
            owner: aiden_limits::spending_core::SpendingOwner::chat(chat_id),
            counts: Box::new(move || Ok(!local)),
            refuse: false,
        });
        let request = ChildRequest::new(provider_id, model_id, thinking_level, system_prompt, messages, tools);
        let count = move |answer: &AssistantMessage| {
            meter.count(Some(answer.usage.cost.total));
        };
        let send = move |runtime: &Self| request.send(runtime);
        Ok(self.waiting_stream(bridge, model, UsageOwner::Chat(chat_id.to_owned()), send, count))
    }

    /// One request of a Bot's reply, routine or background work: it waits out provider usage limits as the
    /// Bot's (`createBotRuntimeModels({ usageLimits })` in bot-session-main.ts). `bot_id` is the Bot whose
    /// budget pays. The Bot's own ledger counts and refuses its spending, so nothing is counted here.
    #[allow(clippy::too_many_arguments, reason = "mirrors stream_child_with_thinking plus the owning Bot")]
    pub fn stream_child_for_bot(
        &self,
        bot_id: &str,
        provider_id: &str,
        model_id: &str,
        thinking_level: Option<&str>,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        let request = ChildRequest::new(provider_id, model_id, thinking_level, system_prompt, messages, tools);
        if aiden_acp::shared::is_acp_harness_provider(provider_id) {
            return request.send(self);
        }
        let model = resolve_model_runtime_with(&self.dependencies(None), provider_id, model_id, None, None)?.model;
        self.stream_for_bot(bot_id, model, move |runtime| request.send(runtime))
    }

    /// [`Self::stream_child_for_bot`] for a request that `send` makes its own way: with the runtime it is
    /// given, whose client reports each response to the wait.
    pub fn stream_for_bot(
        &self,
        bot_id: &str,
        model: Model,
        send: impl Fn(&Self) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> + Send + 'static,
    ) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        match self.usage_limits.clone() {
            Some(bridge) => Ok(self.waiting_stream(bridge, model, UsageOwner::Bot(bot_id.to_owned()), send, |_| {})),
            None => send(self),
        }
    }

    /// What `send` asks, on a thread of its own, sent again after each usage limit it waits out.
    fn waiting_stream(
        &self,
        bridge: Arc<UsageLimitWaitBridge>,
        model: Model,
        owner: UsageOwner,
        send: impl Fn(&Self) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> + Send + 'static,
        count: impl Fn(&AssistantMessage) + Send + 'static,
    ) -> (aiden_pi_ai::EventStream, AbortHandle) {
        let (tx, rx) = std::sync::mpsc::channel::<AssistantMessageEvent>();
        let abort = self.stream_shutdown.new_abort();
        let gate_abort = aiden_limits::usage_limit_gate::AbortSignal::new();
        let active_abort: Arc<Mutex<Option<AbortHandle>>> = Arc::new(Mutex::new(None));
        // Closed when the request has ended, however it ended.
        let (open, ended) = std::sync::mpsc::channel::<()>();
        {
            // pi's `AbortSignal` is a flag: watch it while the request (or its wait) is open, on a thread
            // of its own. A Stop that waits for this reply to end may hold the caller's runtime.
            let abort = abort.clone();
            let gate_abort = gate_abort.clone();
            let active_abort = Arc::clone(&active_abort);
            std::thread::spawn(move || {
                let tick = std::time::Duration::from_millis(25);
                while !abort.is_aborted() && ended.recv_timeout(tick) == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                }
                if abort.is_aborted() {
                    gate_abort.abort();
                    if let Some(handle) = active_abort.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                        handle.abort();
                    }
                }
            });
        }
        let runtime = self.clone();
        std::thread::spawn(move || {
            let _open = open;
            run_usage_limited_attempts(
                runtime,
                bridge,
                model,
                owner,
                gate_abort,
                active_abort,
                |event| {
                    if let AssistantMessageEvent::Done { message, .. }
                    | AssistantMessageEvent::Error { error: message, .. } = &event
                    {
                        count(message);
                    }
                    tx.send(event).is_ok()
                },
                send,
            );
        });
        (aiden_pi_ai::EventStream::new(rx, abort.clone()), abort)
    }
}

/// One model call that may have to be sent more than once.
struct ChildRequest {
    provider_id: String,
    model_id: String,
    thinking_level: Option<String>,
    system_prompt: String,
    messages: Vec<Message>,
    tools: Vec<aiden_pi_ai::Tool>,
}

impl ChildRequest {
    fn new(
        provider_id: &str,
        model_id: &str,
        thinking_level: Option<&str>,
        system_prompt: String,
        messages: Vec<Message>,
        tools: Vec<aiden_pi_ai::Tool>,
    ) -> Self {
        Self {
            provider_id: provider_id.to_owned(),
            model_id: model_id.to_owned(),
            thinking_level: thinking_level.map(str::to_owned),
            system_prompt,
            messages,
            tools,
        }
    }

    fn send(&self, runtime: &PiRuntime) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String> {
        runtime.stream_child_with_thinking(
            &self.provider_id,
            &self.model_id,
            self.thinking_level.as_deref(),
            self.system_prompt.clone(),
            self.messages.clone(),
            self.tools.clone(),
        )
    }
}

/// TS `withUsageLimitWait(streamFn, limits)` with a chat's `beforeSendRefusal`: one request
/// that waits out a provider usage limit on the shared gate, rechecks a chat's
/// spending limit before every send (including after Retry now), and forwards the
/// answer's events through `send` (false once the reader is gone). `attempt` sends one request.
#[allow(clippy::too_many_arguments, reason = "the TS closure's captured state, passed whole")]
pub(super) fn run_usage_limited_attempts(
    runtime: PiRuntime,
    bridge: Arc<UsageLimitWaitBridge>,
    model: Model,
    owner: UsageOwner,
    gate_abort: aiden_limits::usage_limit_gate::AbortSignal,
    active_abort: Arc<Mutex<Option<aiden_pi_ai::AbortHandle>>>,
    send: impl Fn(AssistantMessageEvent) -> bool,
    attempt: impl Fn(&PiRuntime) -> Result<(aiden_pi_ai::EventStream, AbortHandle), String>,
) {
    use aiden_generation_core::contracts::UsageLimitWaitView;
    use aiden_limits::usage_limit_stream::{
        ResponseRecorder, UsageLimitStreamOptions, stream_waiting_out_usage_limits, terminal_message,
    };

    // A Bot's own chat reads its wait from the gate; a chat is sent the change.
    let (chat_id, is_bot) = match &owner {
        UsageOwner::Chat(id) => (id.clone(), false),
        UsageOwner::Bot(_) => (String::new(), true),
    };
    let provider_label = bridge.limits.provider_label_for(&model.provider);
    // `usage-limits:changed` -> the live row's "Waiting for …". A request without a chat shows none.
    let show: Arc<dyn Fn(Event) + Send + Sync> = {
        let (ui, has_chat) = (bridge.ui.clone(), !chat_id.is_empty());
        Arc::new(move |event| {
            if has_chat {
                ui.send(UiEvent::Turns(event));
            } else if is_bot {
                ui.wake();
            }
        })
    };
    let cleared = || Event::UsageLimitCleared { chat_id: chat_id.clone() };
    let now: Arc<dyn Fn() -> f64 + Send + Sync> = {
        let clock = Arc::clone(&bridge.clock);
        Arc::new(move || clock.now_ms() as f64)
    };
    let zone: Arc<dyn aiden_limits::zone::LocalZone> = Arc::new(crate::turns::limits::IanaLocalZone::system());
    let give_up = usage_notice::on_give_up(&bridge, &owner, Arc::clone(&zone));
    let limits = UsageLimitStreamOptions {
        gate: bridge.limits.gate.clone(),
        owner: owner.clone(),
        provider_label: provider_label.clone(),
        max_wait_ms: {
            let limits = bridge.limits.clone();
            Arc::new(move || limits.max_wait_ms())
        },
        before_send_refusal: (!chat_id.is_empty()).then(|| {
            let (limits, show, chat_id, owner) =
                (bridge.limits.clone(), Arc::clone(&show), chat_id.clone(), owner.clone());
            let check: Arc<dyn Fn() -> Option<String> + Send + Sync> = Arc::new(move || {
                let spending = limits.check_spending_refusal(&owner)?;
                show(Event::UsageLimitSpendingRefused { chat_id: chat_id.clone(), spending: spending.clone() });
                Some(crate::turns::spending_refusal(&spending))
            });
            check
        }),
        now: Arc::clone(&now),
        random: Arc::new(|| {
            let digits: String =
                aiden_core::IdSource::uuid(&aiden_core::RandomIds).chars().filter(|c| *c != '-').take(12).collect();
            u64::from_str_radix(&digits, 16).map_or(0.5, |bits| bits as f64 / (1u64 << 48) as f64)
        }),
        zone,
        on_held: {
            let (show, chat_id) = (Arc::clone(&show), chat_id.clone());
            Some(Arc::new(move |wait: aiden_limits::usage_limit_gate::UsageLimitWait| {
                show(Event::UsageLimitWaiting {
                    chat_id: chat_id.clone(),
                    wait: UsageLimitWaitView {
                        owner: wait.owner,
                        provider_label: wait.provider_label,
                        model_id: wait.model_id,
                        next_try_at: wait.next_try_at,
                        reset_at: wait.reset_at,
                        trying: wait.trying,
                    },
                });
            }))
        },
        on_wait: None,
        on_give_up: give_up,
        mark_failure: Some(aiden_compaction::mark_usage_limit_failure),
    };

    let mut call = |recorder: &ResponseRecorder| {
        let recorder = recorder.clone();
        let mut attempt_runtime = runtime.clone();
        attempt_runtime.client = attempt_runtime
            .client
            .with_response_observer(Arc::new(move |status, headers| recorder.record(status, &headers)));
        let (events, abort) = attempt(&attempt_runtime)?;
        *active_abort.lock().unwrap_or_else(PoisonError::into_inner) = Some(abort.clone());
        if gate_abort.aborted() {
            abort.abort();
        }
        Ok(events)
    };
    let mut opened = false;
    let mut forward = |event: AssistantMessageEvent| {
        if !std::mem::replace(&mut opened, true) {
            show(cleared());
        }
        let sent = send(event);
        if !sent && let Some(abort) = active_abort.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            abort.abort();
        }
        sent
    };
    let outcome = stream_waiting_out_usage_limits(&model, Some(&gate_abort), &mut call, &limits, &mut forward);
    if let Err(error) = outcome {
        let error = terminal_message(&model, aiden_pi_ai::StopReason::Error, &error, now());
        forward(AssistantMessageEvent::Error { reason: aiden_pi_ai::StopReason::Error, error });
    }
}
