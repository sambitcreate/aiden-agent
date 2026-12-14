//! port-of: main/services/subagents/agent-compatibility.test.ts
//! Rust-only (no TS e2e twin): a helper's provider requests wait and spend as its chat's
//! (`main/services/subagents/agent-compatibility.test.ts` "a helper rechecks its chat cap after a
//! provider wait", driven through the app). TS `SubagentRuntimeRegistry.childStreamOptions` wraps
//! every child request with `withUsageLimitWait` (owner: the parent chat) and the chat's
//! `beforeSendRefusal`, so a helper turned away at a provider rate limit waits on the chat's row,
//! Retry now sends it again, and a chat cap reached during the wait sends nothing more.

use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::{ScopeKind, SpendingOwner};
use aiden_subagents::wire::{SubagentRunSnapshot, SubagentRunStateV2};

const CHILD_TASK: &str = "E2E helper usage-limit child task";

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// Provider requests that carry the helper's task (the child's own conversation).
fn child_completions(app: &AppHarness) -> usize {
    app.provider
        .requests()
        .into_iter()
        .filter(|r| r.url == "/v1/chat/completions")
        .filter(|r| {
            let messages = r.body.get("messages").map(aiden_json::to_string).unwrap_or_default();
            messages.contains(CHILD_TASK) && !messages.contains("Usage-limit helper test")
        })
        .count()
}

fn has_waiting_label(app: &AppHarness) -> bool {
    app.all("text")
        .iter()
        .filter_map(|n| n.name())
        .any(|name| name.starts_with("Waiting for ") && name.contains("’s usage limit · next try"))
}

fn set_chat_cap(app: &mut AppHarness, usd: f64) {
    app.h.update(move |s, _| {
        let mut patch = Object::new();
        patch.insert("spendingLimits", json!({ "chatUsd": usd }));
        s.services.stores.patch_settings(patch).expect("update spendingLimits");
        s.reload_settings();
        s.sync();
    });
}

fn record_chat_spend(app: &mut AppHarness, chat_id: &str, usd: f64) {
    let chat_id = chat_id.to_owned();
    app.h.update(move |s, _| {
        s.services.limits.spending.record(&SpendingOwner::chat(chat_id.as_str()), usd).expect("record spending");
    });
}

fn helper_state(app: &AppHarness) -> Option<(bool, Option<SubagentRunStateV2>)> {
    app.state().open_chat_subagent_views().into_iter().find(|v| v.label == "Check the notes").map(|v| {
        let state = match &v.snapshot {
            Some(SubagentRunSnapshot::V2(s)) => Some(s.state),
            _ => None,
        };
        (v.terminal, state)
    })
}

/// ts: a helper rechecks its chat cap after a provider wait: ${change}
#[test]
fn a_helper_rechecks_its_chat_cap_after_a_provider_wait() {
    for change in ["shared spending", "lowered cap", "allowed more"] {
        let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        // The chat whose cap the helper spends against: `settings = { chatUsd: 1 }`.
        let seed = format!("Usage-limit chat for {change}");
        app.send(&seed);
        app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
        let chat_id = app.state().open_chat_id().expect("open chat").to_owned();
        set_chat_cap(&mut app, 1.0);
        if change == "lowered cap" {
            record_chat_spend(&mut app, &chat_id, 0.5);
        }

        app.provider.rate_limit_completions(CHILD_TASK, 1, &[("retry-after", "60")]).expect("script 429");
        let prompt = format!("Usage-limit helper test: ask one scout ({change}).");
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.clone(),
                calls: vec![ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(json!({
                        "execution": "foreground",
                        "tasks": [{ "role": "scout", "label": "Check the notes", "task": CHILD_TASK }]
                    })),
                }],
                final_text: "The scout is done.".to_owned(),
            })
            .expect("enqueue scenario");
        app.send(&prompt);
        app.wait_until("the helper's request enters the chat's provider wait", |a| {
            has_waiting_label(a) && a.button("Retry now").is_some()
        });
        assert_eq!(
            child_completions(&app),
            1,
            "the rejected request is the only provider call before Retry now ({change})"
        );

        if change == "lowered cap" {
            set_chat_cap(&mut app, 0.5);
        } else {
            record_chat_spend(&mut app, &chat_id, 1.0);
        }
        if change == "allowed more" {
            let id = chat_id.clone();
            app.h.update(move |s, _| {
                s.services.limits.spending.allow_more(ScopeKind::Chat, &id).expect("allow more");
            });
        }
        // `gate.retryNow(owner)`: the helper is actually held by the provider limit.
        app.click_button("Retry now");
        app.wait_until("the helper settles and the turn ends", |a| {
            helper_state(a).is_some_and(|(terminal, _)| terminal) && a.button("Stop generating").is_none()
        });
        let (_, state) = helper_state(&app).expect("helper view");
        if change == "allowed more" {
            assert_eq!(child_completions(&app), 2, "Retry now sends the helper's request again ({change})");
            assert_eq!(state, Some(SubagentRunStateV2::Completed), "the helper completes ({change})");
            assert!(app.has_text_containing("The scout is done."));
        } else {
            assert_eq!(
                child_completions(&app),
                1,
                "releasing the provider wait must not dispatch another request at the chat cap ({change})"
            );
            assert_ne!(
                state,
                Some(SubagentRunStateV2::Completed),
                "the helper refused at the cap does not complete ({change})"
            );
        }
    }
}
