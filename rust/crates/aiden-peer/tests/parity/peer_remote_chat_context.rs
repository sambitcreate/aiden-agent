//! port-of: main/services/peer-remote-chat-context.test.ts

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_peer::hosts::host_chat_adapter::{HostChatAdapter as _, HostChatCapability, HostTurnModel};
use aiden_peer::hosts::remote_host_adapter::remote_host_capabilities;
use aiden_peer::types::{PeerConnectionState, PeerHostView};

use aiden_remote_server::chats::ContextPressureSource;

use super::remote_chat_support::{FEATURES, FakeHost, HostChatsConfig, HostMsg, peer_error_from_host, setup};

fn desktop_projection(context_window: i64) -> Value {
    let input_budget = context_window - 28_000;
    json!({
        "contextTokens": 9_000,
        "contextWindow": context_window,
        "inputBudgetTokens": input_budget,
        "reservedTokens": 28_000,
        "percentOfWindow": (9_000.0 / context_window as f64) * 100.0,
        "percentOfUsableInput": (9_000.0 / input_budget as f64) * 100.0,
        "shouldCompact": false,
        "messageTokens": 3_000,
        "staticTokens": 6_000,
        "providerUsageTokens": 8_500,
        "compressibleHistoryMessages": 2,
        "source": "estimated",
        "computedAt": 1_787_166_120_000i64,
        "breakdown": {
            "categories": [{ "id": "mcp-tools", "tokens": 6_000 }],
            "deferred": [{ "id": "mcp-tools", "tokens": 400, "count": 1, "servers": [{ "name": "Acme internal tracker", "count": 1, "tokens": 400 }] }],
        },
        "promptCache": { "ttlMs": 300_000, "lastRequestAt": 1_787_166_000_000i64 },
    })
}

fn context_host(features: Vec<String>, can_project: bool) -> (Arc<FakeHost>, Arc<Mutex<Vec<String>>>) {
    let priced = Arc::new(Mutex::new(Vec::<String>::new()));
    let configured = BTreeMap::from([
        ("provider-1/small-model".to_owned(), 32_000i64),
        ("custom:local/org/large-model".to_owned(), 200_000i64),
    ]);
    let priced_c = priced.clone();
    let config = HostChatsConfig {
        // The host's own model catalog: what `models.resolve` accepts.
        models: Some(json!({
            "providers": [
                { "id": "provider-1", "models": [{ "id": "small-model" }] },
                { "id": "custom:local", "models": [{ "id": "org/large-model" }] },
            ],
            "defaults": {},
        })),
        configure: Some(Box::new(move |chats, state| {
            let state = Arc::clone(state);
            chats.with_context_pressure(ContextPressureSource {
                project: Arc::new(move |_chat_id, selection| {
                    let pair = match selection {
                        Some((provider, model)) => format!("{provider}/{model}"),
                        None => {
                            let (provider, model) = state.lock().unwrap().selection.clone().unwrap();
                            format!("{provider}/{model}")
                        }
                    };
                    priced_c.lock().unwrap().push(pair.clone());
                    let window = configured[&pair];
                    Box::pin(
                        async move { if can_project { desktop_projection(window).as_object().cloned() } else { None } },
                    )
                }),
            })
        })),
    };
    let host = FakeHost::new_with(
        "host_b",
        vec![HostMsg {
            id: "u1".into(),
            role: "user".into(),
            content: "Hello".into(),
            created_at: 1_100,
            attachments: None,
        }],
        None,
        config,
    );
    {
        let mut st = host.state.lock().unwrap();
        st.features = features;
        st.selection = Some(("provider-1".into(), "small-model".into()));
        let chats = Arc::downgrade(&host.chats);
        st.custom_route = Some(Arc::new(move |input, _| {
            let chats = chats.clone();
            Box::pin(async move {
                let url = url::Url::parse(&format!("https://host.invalid{}", input.path)).ok()?;
                let chat_id = url.path().strip_prefix("/chats/")?.strip_suffix("/context")?.to_owned();
                if chat_id.contains('/') || input.method.as_deref().unwrap_or("GET") != "GET" {
                    return None;
                }
                let provider = url.query_pairs().find(|(k, _)| k == "providerId").map(|(_, v)| v.into_owned());
                let model = url.query_pairs().find(|(k, _)| k == "modelId").map(|(_, v)| v.into_owned());
                let selection = match (&provider, &model) {
                    (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => Some((p.as_str(), m.as_str())),
                    _ => None,
                };
                let chats = chats.upgrade()?;
                Some(chats.context_pressure(&chat_id, selection).await.map_err(peer_error_from_host))
            })
        }));
    }
    (host, priced)
}

/// ts: a paired Mac's meter reads the host's projection for the chat's model or a picked one
#[tokio::test]
async fn a_paired_macs_meter_reads_the_hosts_projection_for_the_chats_model_or_a_picked_one() {
    let mut feats: Vec<String> = FEATURES.iter().map(|s| (*s).to_owned()).collect();
    feats.push("chat-context-pressure-v1".into());
    let (host, priced) = context_host(feats, true);
    let harness = setup(host.clone(), "desktop", None).await;

    assert!(harness.adapter.capabilities().contains(&HostChatCapability::ContextPressure));
    let own = harness.adapter.context_pressure("chat-1", None).await.unwrap().unwrap().unwrap();
    assert_eq!(own.context_window, 32_000.0);
    assert_eq!(own.context_tokens, 9_000.0);
    assert_eq!(own.source, "estimated");
    let serialized = serde_json::to_string(&own).unwrap();
    for secret in ["Acme", "breakdown", "promptCache", "compressible", "providerUsage"] {
        assert!(!serialized.contains(secret), "wire leaked {secret}: {serialized}");
    }

    let picked = harness
        .adapter
        .context_pressure(
            "chat-1",
            Some(HostTurnModel { provider_id: "custom:local".into(), model_id: "org/large-model".into() }),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(picked.context_window, 200_000.0);
    assert_eq!(*priced.lock().unwrap(), vec!["provider-1/small-model", "custom:local/org/large-model"]);

    let retired = harness
        .adapter
        .context_pressure(
            "chat-1",
            Some(HostTurnModel { provider_id: "provider-1".into(), model_id: "retired-model".into() }),
        )
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(retired.remote_code.as_deref(), Some("invalid_request"));

    let unsendable = harness
        .adapter
        .context_pressure(
            "chat-1",
            Some(HostTurnModel { provider_id: "provider-1".into(), model_id: "model with spaces".into() }),
        )
        .await
        .unwrap();
    assert!(unsendable.is_err());
    assert_eq!(priced.lock().unwrap().len(), 2);
    assert_eq!(host.state.lock().unwrap().calls.iter().filter(|c| c.contains("/context")).count(), 3);

    harness.close();
}

/// ts: a host that cannot project answers null, and one without the feature is never asked
#[tokio::test]
async fn a_host_that_cannot_project_answers_null_and_one_without_the_feature_is_never_asked() {
    let mut feats: Vec<String> = FEATURES.iter().map(|s| (*s).to_owned()).collect();
    feats.push("chat-context-pressure-v1".into());
    let (quiet, _) = context_host(feats, false);
    let harness = setup(quiet, "desktop", None).await;
    let res = harness.adapter.context_pressure("chat-1", None).await.unwrap().unwrap();
    assert!(res.is_none());
    harness.close();

    let (older, _) = context_host(FEATURES.iter().map(|s| (*s).to_owned()).collect(), true);
    let older_h = setup(older.clone(), "desktop", None).await;
    assert!(!older_h.adapter.capabilities().contains(&HostChatCapability::ContextPressure));
    let refused = older_h.adapter.context_pressure("chat-1", None).await.unwrap().unwrap_err();
    assert_eq!(refused.code, "unsupported");
    assert!(!older.state.lock().unwrap().calls.iter().any(|c| c.contains("/context")));
    older_h.close();
}

/// ts: the meter needs both the host's feature and its chat:read grant
#[test]
fn the_meter_needs_both_the_hosts_feature_and_its_chat_read_grant() {
    let view = |features: Vec<&str>, capabilities: Vec<&str>| PeerHostView {
        id: "host_b".into(),
        name: "Studio".into(),
        enabled: true,
        state: PeerConnectionState::Connected,
        features: features.into_iter().map(str::to_owned).collect(),
        capabilities: capabilities.into_iter().map(str::to_owned).collect(),
        active_route_kind: None,
        routes: None,
        has_suppressed_routes: None,
    };
    assert!(
        remote_host_capabilities(&view(vec!["chat-context-pressure-v1"], vec!["chat:read"]))
            .contains(&HostChatCapability::ContextPressure)
    );
    assert!(
        !remote_host_capabilities(&view(vec!["chat-context-pressure-v1"], vec!["chat:write"]))
            .contains(&HostChatCapability::ContextPressure)
    );
    assert!(!remote_host_capabilities(&view(vec![], vec!["chat:read"])).contains(&HostChatCapability::ContextPressure));
}
