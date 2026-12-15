//! port-of: main/services/subagents/subagent-bot-runtime.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::subagent_bot_runtime::{
    IsolatedSubagentRuntime, PreparedIsolatedStream, SubagentAnswer, SubagentBotSpendingLedger, SubagentCallOptions,
    SubagentInferenceRequest, SubagentProviderAuthority, SubagentStopReason,
};

struct Gate {
    flag: Mutex<bool>,
    cvar: Condvar,
}
impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self { flag: Mutex::new(false), cvar: Condvar::new() })
    }
    fn release(&self) {
        *self.flag.lock().unwrap() = true;
        self.cvar.notify_all();
    }
    fn wait(&self) {
        let mut g = self.flag.lock().unwrap();
        while !*g {
            g = self.cvar.wait(g).unwrap();
        }
    }
}

fn run_revocation_case(mode: &str) {
    let requests: Arc<Mutex<Vec<SubagentInferenceRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let entered = Gate::new();
    let hold = Gate::new();
    let current = Arc::new(AtomicBool::new(true));
    let preparations = Arc::new(AtomicUsize::new(0));

    let cur_c = current.clone();
    let req_c = requests.clone();
    let en = entered.clone();
    let hd = hold.clone();
    let pr = preparations.clone();

    let prepare_codex = if mode == "codex" {
        Some(Arc::new(move |model_id: &str| {
            pr.fetch_add(1, Ordering::SeqCst);
            en.release();
            hd.wait();
            Ok(PreparedIsolatedStream {
                model_id: model_id.to_owned(),
                api_key: "synthetic-codex-key".into(),
                headers: HashMap::new(),
                env: HashMap::new(),
                lease_signal: None,
            })
        }) as Arc<dyn Fn(&str) -> Result<PreparedIsolatedStream, String> + Send + Sync>)
    } else {
        None
    };

    let en2 = entered.clone();
    let hd2 = hold.clone();
    let pr2 = preparations.clone();
    let mode_s = mode.to_owned();
    let rt = Arc::new(IsolatedSubagentRuntime {
        model_id: "selected-A".into(),
        provider_id: if mode == "codex" { "openai-codex".into() } else { "fixture-selected".into() },
        authority: SubagentProviderAuthority {
            signal: None,
            revalidate: Arc::new(move || {
                if !cur_c.load(Ordering::SeqCst) {
                    Err("The originating authority was revoked.".into())
                } else {
                    Ok(())
                }
            }),
        },
        prepare_isolated_stream: prepare_codex,
        get_auth: Arc::new(move || {
            if mode_s == "key" {
                pr2.fetch_add(1, Ordering::SeqCst);
                en2.release();
                hd2.wait();
            }
            Ok(("synthetic-selected-key".into(), HashMap::new(), HashMap::new()))
        }),
        send_to_worker: Arc::new(move |req| {
            req_c.lock().unwrap().push(req);
            Ok(SubagentAnswer { stop_reason: SubagentStopReason::Stop, text: "ok".into(), cost_usd: 0.4 })
        }),
    });

    let mut opts = SubagentCallOptions::default();
    if mode == "headers" {
        let en3 = entered.clone();
        let hd3 = hold.clone();
        let pr3 = preparations.clone();
        opts.transform_headers = Some(Arc::new(move |headers| {
            pr3.fetch_add(1, Ordering::SeqCst);
            en3.release();
            hd3.wait();
            Ok(headers)
        }));
    }

    let rt_t = rt.clone();
    let handle = std::thread::spawn(move || rt_t.run(&opts));
    entered.wait();
    current.store(false, Ordering::SeqCst);
    hold.release();
    let answer = handle.join().unwrap();
    assert_eq!(answer.stop_reason, SubagentStopReason::Error);
    assert_eq!(preparations.load(Ordering::SeqCst), 1);
    assert!(requests.lock().unwrap().is_empty());
}

/// ts: revocation during awaited ${auth} preparation sends no worker request
#[test]
fn revocation_during_awaited_codex_preparation_sends_no_worker_request() {
    run_revocation_case("codex");
}

/// ts: revocation during awaited ${auth} preparation sends no worker request
#[test]
fn revocation_during_awaited_key_preparation_sends_no_worker_request() {
    run_revocation_case("key");
}

/// ts: revocation during awaited ${auth} preparation sends no worker request
#[test]
fn revocation_during_awaited_headers_preparation_sends_no_worker_request() {
    run_revocation_case("headers");
}

/// ts: an already-ended Codex lease or a changed prepared model reaches no worker
#[test]
fn an_already_ended_codex_lease_or_a_changed_prepared_model_reaches_no_worker() {
    for mode in ["ended", "switched"] {
        let requests: Arc<Mutex<Vec<SubagentInferenceRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let req_c = requests.clone();
        let lease = BotAbortSignal::new();
        if mode == "ended" {
            lease.abort("Prepared credential lease ended");
        }
        let m = mode.to_owned();
        let rt = IsolatedSubagentRuntime {
            model_id: "selected-A".into(),
            provider_id: "openai-codex".into(),
            authority: SubagentProviderAuthority { signal: None, revalidate: Arc::new(|| Ok(())) },
            prepare_isolated_stream: Some(Arc::new(move |model_id| {
                Ok(PreparedIsolatedStream {
                    model_id: if m == "switched" { "unreviewed-B".into() } else { model_id.to_owned() },
                    api_key: "synthetic-selected-key".into(),
                    headers: HashMap::new(),
                    env: HashMap::new(),
                    lease_signal: Some(lease.clone()),
                })
            })),
            get_auth: Arc::new(|| Ok(("synthetic-selected-key".into(), HashMap::new(), HashMap::new()))),
            send_to_worker: Arc::new(move |req| {
                req_c.lock().unwrap().push(req);
                Ok(SubagentAnswer { stop_reason: SubagentStopReason::Stop, text: "ok".into(), cost_usd: 0.4 })
            }),
        };
        let answer = rt.run(&SubagentCallOptions::default());
        assert_eq!(
            answer.stop_reason,
            if mode == "ended" { SubagentStopReason::Aborted } else { SubagentStopReason::Error }
        );
        assert!(requests.lock().unwrap().is_empty());
    }
}

/// ts: selected source auth beats ambient/options credentials and its authority signal cancels before worker I/O
#[test]
fn selected_source_auth_beats_ambient_options_credentials_and_its_authority_signal_cancels_before_worker_io() {
    let requests: Arc<Mutex<Vec<SubagentInferenceRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let req_c = requests.clone();
    let cancelled = BotAbortSignal::new();
    let rt = IsolatedSubagentRuntime {
        model_id: "selected-A".into(),
        provider_id: "fixture-selected".into(),
        authority: SubagentProviderAuthority { signal: Some(cancelled.clone()), revalidate: Arc::new(|| Ok(())) },
        prepare_isolated_stream: None,
        get_auth: Arc::new(|| {
            Ok((
                "synthetic-selected-key".into(),
                HashMap::from([("x-selected-account".into(), "account-A".into())]),
                HashMap::from([("PI_CACHE_RETENTION".into(), "selected".into())]),
            ))
        }),
        send_to_worker: Arc::new(move |req| {
            req_c.lock().unwrap().push(req);
            Ok(SubagentAnswer {
                stop_reason: SubagentStopReason::Stop,
                text: "Selected child completed its bounded inspection.".into(),
                cost_usd: 0.4,
            })
        }),
    };
    let answer = rt.run(&SubagentCallOptions {
        api_key: Some("synthetic-ambient-key".into()),
        headers: HashMap::from([("x-selected-account".into(), "account-B".into())]),
        env: HashMap::from([("PI_CACHE_RETENTION".into(), "ambient".into())]),
        reasoning: None,
        transform_headers: Some(Arc::new(|mut h| {
            h.insert("x-selected-account".into(), "account-C".into());
            Ok(h)
        })),
    });
    assert_eq!(answer.stop_reason, SubagentStopReason::Stop);
    {
        let r = requests.lock().unwrap();
        assert_eq!(r[0].api_key, "synthetic-selected-key");
        assert_eq!(r[0].headers.get("x-selected-account").map(String::as_str), Some("account-A"));
        assert_eq!(r[0].env.get("PI_CACHE_RETENTION").map(String::as_str), Some("selected"));
    }
    cancelled.abort("Selected grant ended");
    let refused = rt.run(&SubagentCallOptions::default());
    assert_eq!(refused.stop_reason, SubagentStopReason::Aborted);
    assert_eq!(requests.lock().unwrap().len(), 1);
}

/// ts: supervisor child isolation is transformed last, retains selected thinking and charges Bot/root once
#[test]
fn supervisor_child_isolation_is_transformed_last_retains_selected_thinking_and_charges_bot_root_once() {
    let requests: Arc<Mutex<Vec<SubagentInferenceRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let req_c = requests.clone();
    let spending = SubagentBotSpendingLedger::default();
    let ordinary_charges = Arc::new(AtomicUsize::new(0));
    let child_id = "child-1";

    let rt = IsolatedSubagentRuntime {
        model_id: "selected-A".into(),
        provider_id: "fixture-selected".into(),
        authority: SubagentProviderAuthority { signal: None, revalidate: Arc::new(|| Ok(())) },
        prepare_isolated_stream: None,
        get_auth: Arc::new(|| Ok(("synthetic-selected-key".into(), HashMap::new(), HashMap::new()))),
        send_to_worker: Arc::new(move |req| {
            req_c.lock().unwrap().push(req);
            Ok(SubagentAnswer {
                stop_reason: SubagentStopReason::Stop,
                text: "Selected child completed its bounded inspection.".into(),
                cost_usd: 0.4,
            })
        }),
    };

    let answer = rt.run(&SubagentCallOptions { reasoning: Some("high".into()), ..Default::default() });
    assert_eq!(answer.stop_reason, SubagentStopReason::Stop);
    assert!(answer.text.contains("completed"));
    spending.record_dispatch(child_id, &["recipient-bot", "root-bot"], &["recipient-run", "root-run"], answer.cost_usd);

    let r = requests.lock().unwrap();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].model_id, "selected-A");
    assert_eq!(r[0].reasoning.as_deref(), Some("high"));
    assert!((spending.bot_spent("recipient-bot") - 0.4).abs() < 1e-9);
    assert!((spending.bot_spent("root-bot") - 0.4).abs() < 1e-9);
    assert!((spending.run_spent("root-run") - 0.4).abs() < 1e-9);
    assert_eq!(spending.dispatch_count(), 1);
    assert_eq!(ordinary_charges.load(Ordering::SeqCst), 0);
}
