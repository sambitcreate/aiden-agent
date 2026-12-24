//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_bot_runtime::bot_handoffs::{BotHandoffAnswerOutcome, BotHandoffRequest, create_bot_handoffs};
use aiden_bot_runtime::contracts::{
    BotHandoffKind, BotHandoffOutcome, BotHandoffSource, BotHandoffTarget, HandoffOpenUrl,
};
use aiden_bots::issues::store::{
    BotAccessAuthorization, BotAccessIdentity, BotIssue, BotIssueAccess, BotIssueAction, BotIssueKind,
    BotIssueResolution,
};
use aiden_remote_host::error::HostResult;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::issues::StoredBotIssue;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionState, BotTurnIntents,
    IssuesPort, Subscription, project_bot_session_entries,
};
use base64::Engine as _;
use serde_json::json as sjson;

use crate::aiden_remote_bot_session_support::*;

fn options_with(
    bots: &BotsHarness,
    runtime: Arc<TestRuntime>,
    patch: impl FnOnce(AidenRemoteBotSessionOptions) -> AidenRemoteBotSessionOptions,
) -> AidenRemoteBotSessionService {
    let base = AidenRemoteBotSessionOptions::new(bots.bots.clone(), runtime_fn(runtime))
        .with_presets(empty_presets())
        .with_notify_bots_changed(Arc::new(|_| {}))
        .with_projector_idle_ms(60_000);
    AidenRemoteBotSessionService::new(patch(base))
}

/// ts: staged Bot uploads reach the runtime once: images as images, text files after the words
#[tokio::test]
async fn staged_bot_uploads_reach_the_runtime_once_images_as_images_text_files_after_the_words() {
    let fixture = contract_fixture();
    let fixture = &fixture["botAttachments"];
    let fake = fake_runtime(BotSessionState::Idle);
    let sends: Arc<Mutex<Vec<aiden_remote_server::bots::session::RuntimeSendInput>>> = Arc::new(Mutex::new(Vec::new()));
    let sends_hook = Arc::clone(&sends);
    let runtime = runtime_variant(&fake, None, |hooks| {
        hooks.send = Some(Arc::new(move |_handle, _bot, input| {
            let sends = Arc::clone(&sends_hook);
            Box::pin(async move {
                sends.lock().unwrap().push(input);
                let len = sends.lock().unwrap().len();
                Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                    submission_id: len.to_string(),
                    deduped: false,
                })
            })
        }));
    });
    let harness = bots_harness(None, false);
    let attachments = real_attachments(None);
    let service = options_with(&harness, runtime, |o| o.with_attachments(attachments));
    assert!(service.supports_attachments());
    let image = service.upload_attachment(DEVICE_ID, BOT_ID, &aj(&fixture["imageUpload"]["request"])).await.unwrap();
    let text = service.upload_attachment(DEVICE_ID, BOT_ID, &aj(&fixture["textUpload"]["request"])).await.unwrap();
    assert_eq!(
        image.get("kind").and_then(aiden_json::Value::as_str),
        fixture["imageUpload"]["response"]["kind"].as_str()
    );
    assert_eq!(
        image.get("size").and_then(aiden_json::Value::as_f64),
        fixture["imageUpload"]["response"]["size"].as_f64()
    );
    assert_eq!(
        text.get("kind").and_then(aiden_json::Value::as_str),
        fixture["textUpload"]["response"]["kind"].as_str()
    );
    assert_eq!(
        text.get("size").and_then(aiden_json::Value::as_f64),
        fixture["textUpload"]["response"]["size"].as_f64()
    );
    let image_id = image.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    let text_id = text.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    expect_error(
        service
            .send(
                "device_2",
                BOT_ID,
                "send-request-attach-0000",
                &aiden_json::json!({ "text": "Mine now", "attachmentIds": [image_id] }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::HandleWrongDevice,
        403,
    );
    let body = aiden_json::json!({ "text": "What did I spend?", "attachmentIds": [image_id, text_id] });
    service.send(DEVICE_ID, BOT_ID, "send-request-attach-0001", &body, AudienceOptions::default()).await.unwrap();
    service.send(DEVICE_ID, BOT_ID, "send-request-attach-0001", &body, AudienceOptions::default()).await.unwrap();
    assert_eq!(sends.lock().unwrap().len(), 1);
    {
        let sends = sends.lock().unwrap();
        assert_eq!(sends[0].text, "What did I spend?\n\nnotes.md:\n# Groceries\n- oats");
        assert_eq!(sends[0].attachments.len(), 1);
        assert_eq!(sends[0].attachments[0].mime_type, "image/png");
        assert_eq!(sends[0].attachments[0].data, fixture["imageUpload"]["request"]["data"].as_str().unwrap());
    }
    expect_error(
        service
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-attach-0002",
                &aiden_json::json!({ "text": "Again", "attachmentIds": [image_id] }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::HandleInvalid,
        409,
    );
    let only = service.upload_attachment(DEVICE_ID, BOT_ID, &aj(&fixture["imageUpload"]["request"])).await.unwrap();
    let only_id = only.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    service
        .send(
            DEVICE_ID,
            BOT_ID,
            "send-request-attach-0003",
            &aiden_json::json!({ "text": "", "attachmentIds": [only_id] }),
            AudienceOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(sends.lock().unwrap()[1].text, "");
    let removed = service.upload_attachment(DEVICE_ID, BOT_ID, &aj(&fixture["textUpload"]["request"])).await.unwrap();
    let removed_id = removed.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    service.remove_attachment(DEVICE_ID, BOT_ID, &removed_id).await.unwrap();
    expect_error(
        service
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-attach-0004",
                &aiden_json::json!({ "text": "Hi", "attachmentIds": [removed_id] }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::HandleInvalid,
        409,
    );
    for (index, sample) in fixture["rejectedSends"].as_array().unwrap().iter().enumerate() {
        expect_error(
            service
                .send(
                    DEVICE_ID,
                    BOT_ID,
                    &format!("send-request-reject-000{index}"),
                    &aj(sample),
                    AudienceOptions::default(),
                )
                .await,
            ErrorCode::InvalidRequest,
            400,
        );
    }
    service.close().await;
}

/// ts: a send refused before the turn starts keeps its uploads for the same request
#[tokio::test]
async fn a_send_refused_before_the_turn_starts_keeps_its_uploads_for_the_same_request() {
    let fixture = contract_fixture();
    let fixture = &fixture["botAttachments"];
    let fake = fake_runtime(BotSessionState::Idle);
    let sends: Arc<Mutex<Vec<aiden_remote_server::bots::session::RuntimeSendInput>>> = Arc::new(Mutex::new(Vec::new()));
    let sends_hook = Arc::clone(&sends);
    let refusal: Arc<Mutex<Option<aiden_remote_server::bots::session::BotSessionError>>> =
        Arc::new(Mutex::new(Some(aiden_remote_server::bots::session::BotSessionError::new("needs_model"))));
    let refusal_hook = Arc::clone(&refusal);
    let service_holder: Arc<Mutex<Option<AidenRemoteBotSessionService>>> = Arc::new(Mutex::new(None));
    let service_holder_hook = Arc::clone(&service_holder);
    let upload_request_holder: Arc<Mutex<aiden_json::Value>> = Arc::new(Mutex::new(aiden_json::json!({})));
    let upload_request_hook = Arc::clone(&upload_request_holder);
    let later_ids: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let later_ids_hook = Arc::clone(&later_ids);
    let runtime = runtime_variant(&fake, None, |hooks| {
        hooks.send = Some(Arc::new(move |_handle, _bot, input| {
            let sends = Arc::clone(&sends_hook);
            let refusal = Arc::clone(&refusal_hook);
            let service_holder = Arc::clone(&service_holder_hook);
            let upload_request_hook = Arc::clone(&upload_request_hook);
            let later_ids_hook = Arc::clone(&later_ids_hook);
            Box::pin(async move {
                if !sends.lock().unwrap().is_empty() || refusal.lock().unwrap().is_none() {
                    let mut sends = sends.lock().unwrap();
                    sends.push(input);
                    return Ok(aiden_remote_server::bots::session::RuntimeSendResult {
                        submission_id: sends.len().to_string(),
                        deduped: false,
                    });
                }
                // Uploads that arrive while the send is in flight cannot take the photo's place.
                let service = service_holder.lock().unwrap().clone().unwrap();
                let upload_request = upload_request_hook.lock().unwrap().clone();
                let mut accepted: Vec<String> = Vec::new();
                for _ in 0..20 {
                    match service.upload_attachment(DEVICE_ID, BOT_ID, &upload_request).await {
                        Ok(item) => {
                            accepted.push(item.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned());
                        }
                        Err(error) => {
                            assert_eq!(error.as_service_error().code, ErrorCode::HandleCapacity);
                            assert_eq!(error.as_service_error().status, 429);
                        }
                    }
                }
                assert_eq!(accepted.len(), 19);
                *later_ids_hook.lock().unwrap() = accepted;
                Err(refusal.lock().unwrap().clone().unwrap())
            })
        }));
    });
    let upload_request = aj(&fixture["textUpload"]["request"]);
    let harness = bots_harness(None, false);
    let attachments = real_attachments(None);
    let service = options_with(&harness, runtime, |o| o.with_attachments(attachments));
    *service_holder.lock().unwrap() = Some(service.clone());
    *upload_request_holder.lock().unwrap() = upload_request.clone();
    let image = service.upload_attachment(DEVICE_ID, BOT_ID, &aj(&fixture["imageUpload"]["request"])).await.unwrap();
    let image_id = image.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    let body = aiden_json::json!({ "text": "Read this", "attachmentIds": [image_id] });
    assert!(
        service.send(DEVICE_ID, BOT_ID, "send-request-refused-0001", &body, AudienceOptions::default()).await.is_err()
    );
    let later = later_ids.lock().unwrap().clone();
    assert_eq!(later.len(), 19);
    for id in later {
        service.remove_attachment(DEVICE_ID, BOT_ID, &id).await.unwrap();
    }
    *refusal.lock().unwrap() = None;
    // Reset the send hook's "first call failed" path by clearing nothing: sends is still empty.
    service.send(DEVICE_ID, BOT_ID, "send-request-refused-0001", &body, AudienceOptions::default()).await.unwrap();
    assert_eq!(sends.lock().unwrap().len(), 1);
    assert_eq!(sends.lock().unwrap()[0].attachments.len(), 1);
    assert_eq!(
        sends.lock().unwrap()[0].attachments[0].data,
        fixture["imageUpload"]["request"]["data"].as_str().unwrap()
    );
    let other = service.upload_attachment(DEVICE_ID, BOT_ID, &aj(&fixture["imageUpload"]["request"])).await.unwrap();
    let other_id = other.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    // The second send hits the normal success path; simulate a failure that may have reached runtime.
    *refusal.lock().unwrap() =
        Some(aiden_remote_server::bots::session::BotSessionError::with_message("", "connection reset"));
    let mut sends_len = sends.lock().unwrap().len();
    let _ = sends_len;
    // Clear sends so the hook takes the failure branch for this new request.
    sends.lock().unwrap().clear();
    later_ids.lock().unwrap().clear();
    assert!(
        service
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-refused-0002",
                &aiden_json::json!({ "text": "", "attachmentIds": [other_id] }),
                AudienceOptions::default()
            )
            .await
            .is_err()
    );
    *refusal.lock().unwrap() = None;
    expect_error(
        service
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-refused-0003",
                &aiden_json::json!({ "text": "", "attachmentIds": [other_id] }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::HandleInvalid,
        409,
    );
    service.close().await;
}

/// ts: a host without Bot attachments refuses attachmentIds and the upload routes
#[tokio::test]
async fn a_host_without_bot_attachments_refuses_attachmentids_and_the_upload_routes() {
    let fake = fake_runtime(BotSessionState::Idle);
    let service = session_service(fake);
    assert!(!service.supports_attachments());
    expect_error(
        service
            .send(
                DEVICE_ID,
                BOT_ID,
                "send-request-attach-0009",
                &aiden_json::json!({ "text": "Hi", "attachmentIds": [format!("att_{}", "A".repeat(43))] }),
                AudienceOptions::default(),
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    expect_error(
        service
            .upload_attachment(
                DEVICE_ID,
                BOT_ID,
                &aiden_json::json!({ "name": "a.txt", "mimeType": "text/plain", "kind": "text", "text": "a" }),
            )
            .await,
        ErrorCode::NotFound,
        404,
    );
    service.close().await;
}

/// ts: peer navigation is negotiated in fetch, incremental frames and reconnect snapshots with gapless legacy streams
#[tokio::test]
async fn peer_navigation_is_negotiated_in_fetch_incremental_frames_and_reconnect_snapshots_with_gapless_legacy_streams()
{
    let peer = sjson!({ "id": 2, "kind": "aiden.peer-message", "data": { "exchangeId": "exchange_one", "direction": "sent", "peerBotId": "bot_researcher", "peerName": "Researcher", "messageKind": "request", "at": 1000 } });
    let driven = TestConversation::from_entries(vec![user(1, "Coordinate the review")]);
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let harness = bots_harness(None, false);
    let service = options_with(&harness, runtime, |o| o);
    let peers = AudienceOptions { peers: true, ..AudienceOptions::default() };
    let combined = AudienceOptions {
        peers: true,
        access_requests: true,
        plans: true,
        allowed: true,
        ..AudienceOptions::default()
    };
    let approvals_only =
        AudienceOptions { access_requests: true, plans: true, allowed: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&service, peers.clone(), BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    let mut combined_stream = open_audience_stream(&service, combined, BOT_ID).await;
    let mut approvals_stream = open_audience_stream(&service, approvals_only, BOT_ID).await;
    holder.until(|s| !s.frames.is_empty(), "peer holder snapshot").await;
    legacy.until(|s| !s.frames.is_empty(), "legacy snapshot").await;
    combined_stream.until(|s| !s.frames.is_empty(), "combined snapshot").await;
    approvals_stream.until(|s| !s.frames.is_empty(), "approvals snapshot").await;
    driven.emit(vec![user(1, "Coordinate the review"), peer, assistant(3, "The review is underway.")]).await;
    holder
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "entry"
                        && f.get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("type"))
                            .and_then(aiden_json::Value::as_str)
                            == Some("peer")
                })
            },
            "peer navigation frame",
        )
        .await;
    legacy
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "entry"
                        && f.get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("text"))
                            .and_then(aiden_json::Value::as_str)
                            == Some("The review is underway.")
                })
            },
            "legacy ordinary reply",
        )
        .await;
    combined_stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "entry"
                        && f.get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("type"))
                            .and_then(aiden_json::Value::as_str)
                            == Some("peer")
                })
            },
            "combined audience peer frame",
        )
        .await;
    approvals_stream
        .until(
            |s| {
                s.frames.iter().any(|f| {
                    frame_type(f) == "entry"
                        && f.get("payload")
                            .and_then(|p| p.get("entry"))
                            .and_then(|e| e.get("text"))
                            .and_then(aiden_json::Value::as_str)
                            == Some("The review is underway.")
                })
            },
            "approval-only audience reply",
        )
        .await;
    for raw in &approvals_stream.raw {
        assert!(!raw.contains("exchange_one") && !raw.contains("peerBotId"));
    }
    assert!(gapless(&combined_stream.frames));
    assert!(gapless(&approvals_stream.frames));
    let entry = holder
        .frames
        .iter()
        .find_map(|f| {
            (frame_type(f) == "entry").then(|| f.get("payload").and_then(|p| p.get("entry")).cloned()).flatten()
        })
        .filter(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("peer"))
        .unwrap();
    assert_eq!(entry.get("exchangeId").and_then(aiden_json::Value::as_str), Some("exchange_one"));
    assert_eq!(entry.get("createdAt").and_then(aiden_json::Value::as_str), Some("1970-01-01T00:00:01.000Z"));
    assert!(entry.get("at").is_none());
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session_entry(&entry).unwrap(), entry);
    assert!(
        !service
            .session(BOT_ID, AudienceOptions::default())
            .await
            .unwrap()
            .get("entries")
            .and_then(aiden_json::Value::as_array)
            .unwrap()
            .iter()
            .any(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("peer"))
    );
    assert!(
        service
            .session(BOT_ID, peers.clone())
            .await
            .unwrap()
            .get("entries")
            .and_then(aiden_json::Value::as_array)
            .unwrap()
            .iter()
            .any(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("peer"))
    );
    let mut reconnect = open_audience_stream(&service, peers, BOT_ID).await;
    reconnect.until(|s| !s.frames.is_empty(), "peer reconnect snapshot").await;
    assert!(
        snapshot_session(&reconnect.frames[0])
            .get("entries")
            .and_then(aiden_json::Value::as_array)
            .unwrap()
            .iter()
            .any(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("peer"))
    );
    reconnect.close().await;
    for raw in &legacy.raw {
        assert!(!raw.contains("peerBotId") && !raw.contains("exchange_one"));
    }
    assert!(gapless(&holder.frames));
    assert!(gapless(&legacy.frames));
    holder.close().await;
    legacy.close().await;
    combined_stream.close().await;
    approvals_stream.close().await;
    service.close().await;
}

fn user_bubbles(entries: &[aiden_json::Value]) -> Vec<(String, Option<String>)> {
    entries
        .iter()
        .filter(|e| {
            e.get("type").and_then(aiden_json::Value::as_str) == Some("message")
                && e.get("role").and_then(aiden_json::Value::as_str) == Some("user")
        })
        .map(|e| {
            (
                e.get("text").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned(),
                e.get("submissionId").and_then(aiden_json::Value::as_str).map(str::to_owned),
            )
        })
        .collect()
}

/// ts: tags stay on every bubble in view, past the window, and no old bubble is ever sent again
#[tokio::test]
async fn tags_stay_on_every_bubble_in_view_past_the_window_and_no_old_bubble_is_ever_sent_again() {
    let driven = TestConversation::from_entries(Vec::new());
    let fake = fake_runtime(BotSessionState::Running { submission_id: "1".to_owned() });
    let asked = Arc::new(Mutex::new(0usize));
    let asked_hook = Arc::clone(&asked);
    let current: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
    let current_hook = Arc::clone(&current);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.placed = Some(Arc::new(move |_handle, _bot| {
            let asked = Arc::clone(&asked_hook);
            let current = Arc::clone(&current_hook);
            Box::pin(async move {
                *asked.lock().unwrap() += 1;
                let current = current.lock().unwrap();
                let mut map = HashMap::new();
                if let Some(newest) = current.last() {
                    let id = newest.get("id").and_then(serde_json::Value::as_u64).unwrap();
                    map.insert(id.to_string(), format!("sub_{id}"));
                }
                Ok(map)
            })
        }));
    });
    let harness = bots_harness(None, true);
    let service = options_with(&harness, runtime, |o| o.with_turn_intents(BotTurnIntents::new()));
    let activity = AudienceOptions { activity: true, ..AudienceOptions::default() };
    let mut holder = open_audience_stream(&service, activity, BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    let total = aiden_remote_server::bots::session::SESSION_MAX_ENTRIES + 10;
    for id in 1..=total as u64 {
        current.lock().unwrap().push(user(id, &format!("Message {id}")));
        let entries = current.lock().unwrap().clone();
        driven.emit(entries.clone()).await;
        if id % 50 == 0 {
            driven.emit_partial(entries, Some("Working")).await;
        }
    }
    holder.until(|s| s.frames.iter().filter(|f| frame_type(f) == "entry").count() >= total, "every message").await;
    legacy.until(|s| s.frames.len() == holder.frames.len(), "the same frames").await;
    for stream in [&holder, &legacy] {
        let ids: Vec<String> = stream
            .frames
            .iter()
            .filter(|f| frame_type(f) == "entry")
            .filter_map(|f| {
                f.get("payload")
                    .and_then(|p| p.get("entry"))
                    .and_then(|e| e.get("id"))
                    .and_then(aiden_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        let expected: Vec<String> = (1..=total).map(|id| format!("entry_{id}")).collect();
        assert_eq!(ids, expected);
        assert!(gapless(&stream.frames));
    }
    let legacy_seqs: Vec<u64> = legacy.frames.iter().map(frame_seq).collect();
    let holder_seqs: Vec<u64> = holder.frames.iter().map(frame_seq).collect();
    assert_eq!(legacy_seqs, holder_seqs);
    let tags: Vec<Option<String>> = holder
        .frames
        .iter()
        .filter(|f| frame_type(f) == "entry")
        .filter_map(|f| {
            f.get("payload")
                .and_then(|p| p.get("entry"))
                .and_then(|e| e.get("submissionId"))
                .map(|v| v.as_str().map(str::to_owned))
        })
        .collect();
    let expected_tags: Vec<Option<String>> = (1..=total).map(|id| Some(format!("sub_{id}"))).collect();
    assert_eq!(tags, expected_tags);
    assert_eq!(*asked.lock().unwrap(), total, "one lookup per new message");
    let bubbles = user_bubbles(
        service.session(BOT_ID, activity).await.unwrap().get("entries").and_then(aiden_json::Value::as_array).unwrap(),
    );
    assert_eq!(bubbles.len(), aiden_remote_server::bots::session::SESSION_MAX_ENTRIES);
    for (text, tag) in &bubbles {
        assert_eq!(tag.as_deref(), Some(format!("sub_{}", text.trim_start_matches("Message ")).as_str()));
    }
    for raw in &legacy.raw {
        assert!(!raw.contains("submissionId"));
    }
    assert_eq!(service.submission_tags_held(BOT_ID).await, aiden_remote_server::bots::session::SESSION_MAX_ENTRIES);
    holder.close().await;
    legacy.close().await;
    service.close().await;
}

/// ts: a failed placement lookup is reported, and that bubble falls back to its text
#[tokio::test]
async fn a_failed_placement_lookup_is_reported_and_that_bubble_falls_back_to_its_text() {
    let driven = TestConversation::from_entries(Vec::new());
    let fake = fake_runtime(BotSessionState::Running { submission_id: "1".to_owned() });
    let reports: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let reports_hook = Arc::clone(&reports);
    let failing = Arc::new(Mutex::new(true));
    let failing_hook = Arc::clone(&failing);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |hooks| {
        hooks.placed = Some(Arc::new(move |_handle, _bot| {
            let failing = Arc::clone(&failing_hook);
            Box::pin(async move {
                if *failing.lock().unwrap() {
                    return Err(aiden_remote_server::bots::session::BotSessionError::with_message(
                        "",
                        "The session could not be inspected.",
                    ));
                }
                Ok(HashMap::from([("3".to_owned(), "sub_3".to_owned())]))
            })
        }));
    });
    let harness = bots_harness(None, true);
    let activity = AudienceOptions { activity: true, ..AudienceOptions::default() };
    let service = options_with(&harness, runtime, |o| {
        o.with_turn_intents(BotTurnIntents::new())
            .with_on_report(Arc::new(move |_bot, error| reports_hook.lock().unwrap().push(error.to_string())))
    });
    service.session(BOT_ID, activity.clone()).await.unwrap();
    driven.emit(vec![user(1, "Plan dinners")]).await;
    driven.emit(vec![user(1, "Plan dinners"), user(2, "And snacks")]).await;
    assert_eq!(reports.lock().unwrap().len(), 1, "a failing streak is reported once");
    *failing.lock().unwrap() = false;
    driven.emit(vec![user(1, "Plan dinners"), user(2, "And snacks"), user(3, "And lunches")]).await;
    assert_eq!(
        user_bubbles(
            service
                .session(BOT_ID, activity.clone())
                .await
                .unwrap()
                .get("entries")
                .and_then(aiden_json::Value::as_array)
                .unwrap()
        ),
        vec![
            ("Plan dinners".to_owned(), None),
            ("And snacks".to_owned(), None),
            ("And lunches".to_owned(), Some("sub_3".to_owned())),
        ],
    );
    *failing.lock().unwrap() = true;
    driven
        .emit(vec![user(1, "Plan dinners"), user(2, "And snacks"), user(3, "And lunches"), user(4, "And breakfasts")])
        .await;
    assert_eq!(
        *reports.lock().unwrap(),
        vec!["The session could not be inspected.", "The session could not be inspected."],
        "a new streak after a success is reported again",
    );
    service.close().await;
}

/// ts: an image the Bot shares reaches bot:images phones as the shared fixture shows it, other devices as a line pointing to the Mac, and its bytes read back exactly
#[tokio::test]
async fn an_image_the_bot_shares_reaches_botimages_phones_as_the_shared_fixture_shows_it_other_devices_as_a_line_pointing_to_the_mac_and_its_bytes_read_back_exactly()
 {
    let fixture = contract_fixture();
    let fixture = &fixture["botImages"];
    let driven = TestConversation::from_entries(vec![
        user(1, "Chart this week's sales."),
        shared_image_entry(2, fixture["entry"]["name"].as_str().unwrap(), PNG_BASE64, "image/png"),
        assistant(3, "Here's the chart."),
    ]);
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let harness = bots_harness(None, false);
    let service = options_with(&harness, runtime, |o| o);
    let holder = service.session(BOT_ID, AudienceOptions { images: true, ..AudienceOptions::default() }).await.unwrap();
    let entries = holder.get("entries").and_then(aiden_json::Value::as_array).unwrap();
    let image = entries
        .iter()
        .find(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("shared_image"))
        .expect("shared image");
    let mut image_obj = sj(image).as_object().unwrap().clone();
    image_obj.remove("id");
    image_obj.remove("size");
    let mut expected = fixture["entry"].as_object().unwrap().clone();
    expected.remove("id");
    expected.remove("size");
    assert_eq!(image_obj, expected);
    assert_eq!(image.get("size").and_then(aiden_json::Value::as_f64), Some(70.0));
    assert!(!aiden_json::to_string(&holder).contains(PNG_BASE64), "bytes never ride the session");
    let legacy = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    let legacy_entries = legacy.get("entries").and_then(aiden_json::Value::as_array).unwrap();
    assert!(!legacy_entries.iter().any(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("shared_image")));
    let image_id = image.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    let line = legacy_entries
        .iter()
        .find(|e| e.get("id").and_then(aiden_json::Value::as_str) == Some(image_id.as_str()))
        .unwrap();
    let mut line_obj = sj(line).as_object().unwrap().clone();
    line_obj.remove("id");
    let mut legacy_expected = fixture["legacyEntry"].as_object().unwrap().clone();
    legacy_expected.remove("id");
    assert_eq!(line_obj, legacy_expected);
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&legacy).unwrap(), legacy);
    let read = service.shared_image(BOT_ID, &image_id).await.unwrap();
    assert_eq!(read.mime_type, "image/png");
    assert_eq!(read.bytes, base64::engine::general_purpose::STANDARD.decode(PNG_BASE64).unwrap());
    expect_error(
        service.shared_image(BOT_ID, "entry_999").await.map(|_| aiden_json::Value::Null),
        ErrorCode::NotFound,
        404,
    );
    service.close().await;
}

/// ts: a shared image whose bytes don't match its type is never offered to phones as readable
#[tokio::test]
async fn a_shared_image_whose_bytes_dont_match_its_type_is_never_offered_to_phones_as_readable() {
    use base64::Engine as _;
    let not_a_png = base64::engine::general_purpose::STANDARD.encode(b"this is not an image");
    let driven = TestConversation::from_entries(vec![
        shared_image_entry(1, "broken.png", &not_a_png, "image/png"),
        shared_image_entry(2, "notes.gif", PNG_BASE64, "image/gif"),
    ]);
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven), |_| {});
    let harness = bots_harness(None, false);
    let service = options_with(&harness, runtime, |o| o);
    let holder = service.session(BOT_ID, AudienceOptions { images: true, ..AudienceOptions::default() }).await.unwrap();
    let entries = holder.get("entries").and_then(aiden_json::Value::as_array).unwrap();
    let kinds: Vec<String> = entries
        .iter()
        .map(|e| {
            if e.get("type").and_then(aiden_json::Value::as_str) == Some("shared_image") {
                e.get("name").and_then(aiden_json::Value::as_str).unwrap().to_owned()
            } else {
                e.get("type").and_then(aiden_json::Value::as_str).unwrap_or("").to_owned()
            }
        })
        .collect();
    assert_eq!(kinds, vec!["broken.png"]);
    let entry_id = entries[0].get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    expect_error(
        service.shared_image(BOT_ID, &entry_id).await.map(|_| aiden_json::Value::Null),
        ErrorCode::NotFound,
        404,
    );
    service.close().await;
}

/// ts: a newly shared image reaches bot:images streams as an image and other streams as its line, at the same seq
#[tokio::test]
async fn a_newly_shared_image_reaches_botimages_streams_as_an_image_and_other_streams_as_its_line_at_the_same_seq() {
    let driven = TestConversation::from_entries(vec![user(1, "Draw it.")]);
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let harness = bots_harness(None, false);
    let service = options_with(&harness, runtime, |o| o);
    let mut holder =
        open_audience_stream(&service, AudienceOptions { images: true, ..AudienceOptions::default() }, BOT_ID).await;
    let mut legacy = open_audience_stream(&service, AudienceOptions::default(), BOT_ID).await;
    holder.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    legacy.until(|s| !s.frames.is_empty(), "the legacy snapshot").await;
    driven.emit(vec![user(1, "Draw it."), shared_image_entry(2, "sketch.png", PNG_BASE64, "image/png")]).await;
    holder.until(|s| s.frames.len() >= 2, "the image entry").await;
    legacy.until(|s| s.frames.len() >= 2, "the line entry").await;
    let shown = holder.frames[1].get("payload").and_then(|p| p.get("entry")).unwrap();
    let line = legacy.frames[1].get("payload").and_then(|p| p.get("entry")).unwrap();
    assert_eq!(shown.get("type").and_then(aiden_json::Value::as_str), Some("shared_image"));
    assert_eq!(shown.get("name").and_then(aiden_json::Value::as_str), Some("sketch.png"));
    assert_eq!(
        line,
        &aiden_json::json!({
            "type": "message",
            "id": shown.get("id").cloned().unwrap(),
            "role": "assistant",
            "text": "I shared an image: sketch.png. Open this chat on your computer to see it.",
        }),
    );
    assert_eq!(frame_seq(&holder.frames[1]), frame_seq(&legacy.frames[1]));
    holder.close().await;
    legacy.close().await;
    service.close().await;
}

pub(crate) fn issue_card() -> BotIssue {
    BotIssue {
        id: "issue_card_1".to_owned(),
        bot_id: BOT_ID.to_owned(),
        kind: BotIssueKind::RunStalled,
        dedupe_key: "run:stalled:1".to_owned(),
        title: "A reply has been quiet for 10 minutes".to_owned(),
        body: "The Bot is still working on the invoices.".to_owned(),
        routine_id: None,
        access: None,
        actions: vec![BotIssueAction::StopRun, BotIssueAction::KeepWaiting],
        created_at: aiden_remote_proto::time::parse_rfc3339("2026-10-27T09:06:00.000Z", "ts").unwrap(),
        resolved_at: None,
        resolution: None,
    }
}

pub(crate) struct IssueHost {
    cards: Arc<Mutex<Vec<BotIssue>>>,
    results: Arc<Mutex<std::collections::VecDeque<String>>>,
    calls: Arc<Mutex<Vec<(String, String, BotIssueAction)>>>,
    listeners: Arc<Mutex<Vec<Arc<dyn Fn(&str) + Send + Sync>>>>,
}
impl IssuesPort for IssueHost {
    fn list(&self, bot_id: String) -> BoxFut<'static, HostResult<Vec<StoredBotIssue>>> {
        let cards = self.cards.lock().unwrap().clone();
        Box::pin(async move {
            Ok(cards
                .into_iter()
                .filter(|c| c.bot_id == bot_id)
                .map(|issue| StoredBotIssue {
                    id: issue.id,
                    kind: serde_json::to_value(issue.kind).unwrap().as_str().unwrap().to_owned(),
                    title: issue.title,
                    body: issue.body,
                    routine_id: issue.routine_id,
                    actions: issue.actions.iter().map(|a| aj(&serde_json::to_value(a).unwrap())).collect(),
                    created_at_ms: issue.created_at,
                    resolved_at_ms: issue.resolved_at,
                })
                .collect())
        })
    }
    fn act(&self, bot_id: String, issue_id: String, action: aiden_json::Value) -> BoxFut<'static, HostResult<String>> {
        let action: BotIssueAction = serde_json::from_value(sj(&action)).expect("action");
        self.calls.lock().unwrap().push((bot_id, issue_id, action));
        let result = {
            let mut results = self.results.lock().unwrap();
            if results.len() > 1 {
                results.pop_front().unwrap()
            } else {
                results.front().cloned().unwrap_or_else(|| "done".to_owned())
            }
        };
        Box::pin(async move { Ok(result) })
    }
    fn on_change(&self, listener: Arc<dyn Fn(&str) + Send + Sync>) -> Subscription {
        self.listeners.lock().unwrap().push(listener);
        Subscription::new(|| {})
    }
}
impl IssueHost {
    pub(crate) fn new(cards: Vec<BotIssue>, results: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            cards: Arc::new(Mutex::new(cards)),
            results: Arc::new(Mutex::new(results.iter().map(|s| (*s).to_owned()).collect())),
            calls: Arc::new(Mutex::new(Vec::new())),
            listeners: Arc::new(Mutex::new(Vec::new())),
        })
    }
    /// Replace every card and tell the listeners.
    pub(crate) fn publish(&self, cards: Vec<BotIssue>) {
        *self.cards.lock().unwrap() = cards;
        for listener in self.listeners.lock().unwrap().clone() {
            listener(BOT_ID);
        }
    }
    fn settle(&self, issue_id: &str) {
        for card in self.cards.lock().unwrap().iter_mut() {
            if card.id == issue_id {
                card.actions.clear();
                card.resolved_at = Some(1_792_564_800_000);
                card.resolution = Some(BotIssueResolution::Fixed);
            }
        }
        for listener in self.listeners.lock().unwrap().clone() {
            listener(BOT_ID);
        }
    }
}

fn issue_service(host: Option<Arc<IssueHost>>) -> AidenRemoteBotSessionService {
    let fake = fake_runtime(BotSessionState::Idle);
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(Some("Scout"), false);
    options_with(&harness, runtime, move |o| match host {
        Some(host) => o.with_issues(host),
        None => o,
    })
}

fn issues_holder() -> AudienceOptions {
    AudienceOptions { issues: true, ..AudienceOptions::default() }
}

/// ts: access_needed issues and their private authorization never reach bot:issues-only devices
#[tokio::test]
async fn access_needed_issues_and_their_private_authorization_never_reach_botissuesonly_devices() {
    let mut access = issue_card();
    access.id = "issue_access".to_owned();
    access.kind = BotIssueKind::AccessNeeded;
    access.actions = vec![BotIssueAction::AllowFolder];
    access.access = Some(BotIssueAccess {
        label: "Taxes".to_owned(),
        folder_path: Some("/private/Taxes".to_owned()),
        root_id: None,
        authorization: BotAccessAuthorization {
            policy_revision: "private-revision".to_owned(),
            request_ids: vec!["routine:private:1".to_owned()],
            target: "folder".to_owned(),
            root: "/private/Taxes".to_owned(),
            identity: Some(BotAccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
            root_id: None,
            choices: vec!["not_now".to_owned(), "always".to_owned(), "once".to_owned()],
            inventory_revision: None,
        },
    });
    let host = IssueHost::new(vec![access, issue_card()], &["done"]);
    let service = issue_service(Some(host));
    let session = service.session(BOT_ID, issues_holder()).await.unwrap();
    let issues = session.get("issues").and_then(aiden_json::Value::as_array).unwrap();
    assert_eq!(
        issues.iter().map(|i| i.get("id").and_then(aiden_json::Value::as_str)).collect::<Vec<_>>(),
        vec![Some("issue_card_1")]
    );
    let serialized = aiden_json::to_string(&session);
    for secret in ["private-revision", "/private/Taxes", "issue_access"] {
        assert!(!serialized.contains(secret), "{secret} leaked");
    }
    service.close().await;
}

/// ts: issues are omitted unless bot:issues is negotiated, and a settled card reaches holders at its own seq
#[tokio::test]
async fn issues_are_omitted_unless_botissues_is_negotiated_and_a_settled_card_reaches_holders_at_its_own_seq() {
    let host = IssueHost::new(vec![issue_card()], &["done"]);
    let service = issue_service(Some(Arc::clone(&host)));
    let mut holder = open_audience_stream(&service, issues_holder(), BOT_ID).await;
    let mut legacy = open_audience_stream(
        &service,
        AudienceOptions { cards: true, handoffs: true, handoff_notes: true, ..AudienceOptions::default() },
        BOT_ID,
    )
    .await;
    holder.until(|s| s.frames.len() == 1, "the holder snapshot").await;
    legacy.until(|s| s.frames.len() == 1, "the legacy snapshot").await;
    let fetched = service.session(BOT_ID, issues_holder()).await.unwrap();
    let issues = fetched.get("issues").and_then(aiden_json::Value::as_array).unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].get("id").and_then(aiden_json::Value::as_str), Some("issue_card_1"));
    assert_eq!(issues[0].get("kind").and_then(aiden_json::Value::as_str), Some("run_stalled"));
    assert_eq!(issues[0].get("resolved").and_then(aiden_json::Value::as_bool), Some(false));
    assert_eq!(
        issues[0].get("actions"),
        Some(&aiden_json::json!([{ "kind": "stop_run" }, { "kind": "keep_waiting" }]))
    );
    let other = service
        .session(
            BOT_ID,
            AudienceOptions {
                cards: true,
                activity: true,
                handoffs: true,
                handoff_notes: true,
                ..AudienceOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(other.get("issues").is_none());
    assert_eq!(snapshot_session(&holder.frames[0]).get("issues"), fetched.get("issues"));
    assert!(snapshot_session(&legacy.frames[0]).get("issues").is_none());
    host.settle("issue_card_1");
    holder.until(|s| s.frames.iter().any(|f| frame_type(f) == "issues"), "the issues frame").await;
    legacy.until(|s| s.frames.len() >= 2, "the legacy state frame").await;
    let frame = holder.frames.iter().find(|f| frame_type(f) == "issues").unwrap();
    let shown = frame.get("payload").and_then(|p| p.get("issues")).and_then(aiden_json::Value::as_array).unwrap();
    assert_eq!(shown[0].get("resolved").and_then(aiden_json::Value::as_bool), Some(true));
    assert_eq!(frame_type(&legacy.frames[1]), "state");
    assert_eq!(frame_seq(&legacy.frames[1]), frame_seq(frame));
    holder.close().await;
    legacy.close().await;
    service.close().await;
}

/// ts: an unwired host sends no issues even when the device asks for them
#[tokio::test]
async fn an_unwired_host_sends_no_issues_even_when_the_device_asks_for_them() {
    let host = IssueHost::new(vec![issue_card()], &["done"]);
    let service = issue_service(None);
    assert!(!service.supports_issues());
    assert!(service.session(BOT_ID, issues_holder()).await.unwrap().get("issues").is_none());
    expect_error(
        service
            .act_issue(
                DEVICE_ID,
                BOT_ID,
                "issue_card_1",
                "issue-act-request-0009",
                &aiden_json::json!({ "action": { "kind": "stop_run" } }),
                aiden_remote_server::bots::session::ActIssueOptions { access_requests: false },
            )
            .await,
        ErrorCode::NotFound,
        404,
    );
    assert!(host.calls.lock().unwrap().is_empty());
    service.close().await;
}

/// ts: act stop_run reaches the issue service once, and an action the card never offered records nothing
#[tokio::test]
async fn act_stop_run_reaches_the_issue_service_once_and_an_action_the_card_never_offered_records_nothing() {
    let host = IssueHost::new(vec![issue_card()], &["done", "invalid", "done", "not_open"]);
    let service = issue_service(Some(Arc::clone(&host)));
    let options = aiden_remote_server::bots::session::ActIssueOptions { access_requests: false };
    let request = aiden_json::json!({ "action": { "kind": "stop_run" } });
    assert_eq!(
        service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "issue-act-request-0001", &request, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" })
    );
    assert_eq!(
        service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "issue-act-request-0001", &request, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" })
    );
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    let keep_waiting = aiden_json::json!({ "action": { "kind": "keep_waiting" } });
    expect_error(
        service.act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "issue-act-request-0002", &keep_waiting, options).await,
        ErrorCode::OperationStale,
        409,
    );
    assert_eq!(
        service
            .act_issue(DEVICE_ID, BOT_ID, "issue_card_1", "issue-act-request-0002", &keep_waiting, options)
            .await
            .unwrap(),
        aiden_json::json!({ "result": "done" })
    );
    assert_eq!(host.calls.lock().unwrap().len(), 3);
    assert_eq!(
        service
            .act_issue(
                DEVICE_ID,
                BOT_ID,
                "issue_card_1",
                "issue-act-request-0003",
                &aiden_json::json!({ "action": { "kind": "open_chat" } }),
                options
            )
            .await
            .unwrap(),
        aiden_json::json!({ "result": "not_open" }),
    );
    service.close().await;
}

/// ts: unknown and desktop-only issue actions are 400 and run nothing
#[tokio::test]
async fn unknown_and_desktoponly_issue_actions_are_400_and_run_nothing() {
    let host = IssueHost::new(vec![issue_card()], &["done"]);
    let service = issue_service(Some(Arc::clone(&host)));
    let options = aiden_remote_server::bots::session::ActIssueOptions { access_requests: false };
    for action in [
        sjson!({ "kind": "open_settings", "section": "model" }),
        sjson!({ "kind": "open_settings", "section": "access" }),
        sjson!({ "kind": "stop_run", "routineId": "routine_1" }),
        sjson!({ "kind": "resume_routine" }),
        sjson!({ "kind": "surprise" }),
    ] {
        expect_error(
            service
                .act_issue(
                    DEVICE_ID,
                    BOT_ID,
                    "issue_card_1",
                    "issue-act-request-0010",
                    &aiden_json::json!({ "action": action }),
                    options,
                )
                .await,
            ErrorCode::InvalidRequest,
            400,
        );
    }
    expect_error(
        service
            .act_issue(
                DEVICE_ID,
                BOT_ID,
                "issue_card_1",
                "issue-act-request-0011",
                &aiden_json::json!({ "action": { "kind": "stop_run" }, "extra": true }),
                options,
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    expect_error(
        service
            .act_issue(
                DEVICE_ID,
                BOT_ID,
                "not an issue id",
                "issue-act-request-0012",
                &aiden_json::json!({ "action": { "kind": "stop_run" } }),
                options,
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    assert!(host.calls.lock().unwrap().is_empty());
    service.close().await;
}

/// ts: a card's desktop-only settings action never crosses the wire, and a settled card offers nothing
#[tokio::test]
async fn a_cards_desktoponly_settings_action_never_crosses_the_wire_and_a_settled_card_offers_nothing() {
    let mut settings = issue_card();
    settings.id = "issue_settings_1".to_owned();
    settings.dedupe_key = "preflight:gmail".to_owned();
    settings.kind = BotIssueKind::PreflightFailed;
    settings.actions = vec![BotIssueAction::OpenSettings { section: "connections".to_owned() }];
    let mut settled = issue_card();
    settled.id = "issue_settled_1".to_owned();
    settled.resolved_at = Some(1_234);
    settled.resolution = Some(BotIssueResolution::Fixed);
    let host = IssueHost::new(vec![settings, settled], &["done"]);
    let service = issue_service(Some(host));
    let session = service.session(BOT_ID, issues_holder()).await.unwrap();
    let issues = session.get("issues").and_then(aiden_json::Value::as_array).unwrap();
    // The store holds them newest first; the wire carries them oldest first.
    assert_eq!(
        issues.iter().map(|i| i.get("id").and_then(aiden_json::Value::as_str)).collect::<Vec<_>>(),
        vec![Some("issue_settled_1"), Some("issue_settings_1")],
    );
    let settings =
        issues.iter().find(|i| i.get("id").and_then(aiden_json::Value::as_str) == Some("issue_settings_1")).unwrap();
    let settled =
        issues.iter().find(|i| i.get("id").and_then(aiden_json::Value::as_str) == Some("issue_settled_1")).unwrap();
    assert_eq!(settings.get("actions"), Some(&aiden_json::json!([])));
    assert_eq!(settings.get("resolved").and_then(aiden_json::Value::as_bool), Some(false));
    assert_eq!(settled.get("resolved").and_then(aiden_json::Value::as_bool), Some(true));
    assert_eq!(settled.get("actions"), Some(&aiden_json::json!([])));
    service.close().await;
}

fn handoff_result(id: u64, details: serde_json::Value, tool_call_id: &str) -> serde_json::Value {
    let timestamp = aiden_remote_proto::time::parse_rfc3339("2026-10-20T09:02:00.000Z", "ts").unwrap() as u64;
    sjson!({
        "id": id, "kind": "pi.tool-result",
        "model": [{ "role": "toolResult", "toolCallId": tool_call_id, "toolName": "hand_off", "isError": false,
            "content": [{ "type": "text", "text": "The person answered the card." }], "details": details, "timestamp": timestamp }],
    })
}

/// ts: a hand-off answer reads as the person's message, and a call id the wire refuses gets a stable id
#[tokio::test]
async fn a_handoff_answer_reads_as_the_persons_message_and_a_call_id_the_wire_refuses_gets_a_stable_id() {
    let fixture = contract_fixture();
    let done = sjson!({ "kind": "action", "outcome": "done", "action": "Enter the 2FA code your bank sent you", "note": "The code was from 9:01." });
    let answer_entry = fixture["botHandoffs"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "entry")
        .map(|e| aj(&e["payload"]["entry"]))
        .unwrap();
    assert_eq!(
        project_bot_session_entries(&[handoff_result(42, done.clone(), "call_fixture_36")], &HashMap::new()),
        vec![answer_entry]
    );
    let skipped = &project_bot_session_entries(
        &[handoff_result(
            43,
            sjson!({ "kind": "action", "outcome": "skipped", "action": "Enter the 2FA code your bank sent you" }),
            "call_fixture_36",
        )],
        &HashMap::new(),
    )[0];
    assert_eq!(
        skipped.get("text").and_then(aiden_json::Value::as_str),
        Some("You skipped this: Enter the 2FA code your bank sent you")
    );
    let signed_in = &project_bot_session_entries(
        &[handoff_result(
            44,
            sjson!({ "kind": "sign_in", "outcome": "done", "action": "Sign in to bank.example.com", "origin": "https://bank.example.com" }),
            "call_fixture_36",
        )],
        &HashMap::new(),
    )[0];
    assert_eq!(signed_in.get("text").and_then(aiden_json::Value::as_str), Some("You signed in to bank.example.com"));
    let stopped = project_bot_session_entries(
        &[sjson!({
            "id": 45, "kind": "pi.tool-result",
            "model": [{ "role": "toolResult", "toolCallId": "call_fixture_36", "toolName": "hand_off", "isError": true,
                "content": [{ "type": "text", "text": "The person answered the card." }], "details": done, "timestamp": 1_792_486_920_000u64 }],
        })],
        &HashMap::new(),
    );
    assert!(!stopped.iter().any(|e| e.get("type").and_then(aiden_json::Value::as_str) == Some("message")));
    let odd = |call_id: &str| {
        project_bot_session_entries(&[handoff_result(46, done.clone(), call_id)], &HashMap::new())[0].clone()
    };
    let first = odd("call/with spaces and ünïcode");
    let first_id = first.get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    assert!(first_id.starts_with("entry_handoff_") && first_id.len() == "entry_handoff_".len() + 32, "{first_id}");
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session_entry(&first).unwrap(), first);
    assert_eq!(odd("call/with spaces and ünïcode").get("id"), first.get("id"));
    assert_ne!(odd("call/other").get("id"), first.get("id"));
    let long_id =
        odd(&format!("call_{}", "x".repeat(200))).get("id").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    assert_eq!(long_id.len(), "entry_handoff_".len() + 32);
}

/// ts: a legacy phone's hand-off line leaves its next snapshot once the card settles
#[tokio::test]
async fn a_legacy_phones_handoff_line_leaves_its_next_snapshot_once_the_card_settles() {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let handoffs = create_bot_handoffs();
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(Some("Scout"), false);
    let service = options_with(&harness, runtime, |o| {
        o.with_handoffs(handoffs_port(&handoffs), Arc::new(|_, _| Box::pin(async { Ok("focused".to_owned()) })))
    });
    let future = handoffs.request(BotHandoffRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: HANDOFF_WAIT_ID.to_owned(),
        tool_call_id: "call_fixture_36".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code your bank sent you".to_owned(),
        why: Some("The bank asks for a code only you can see.".to_owned()),
        open: Some(HandoffOpenUrl { url: "https://bank.example.com/verify".to_owned() }),
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    let asked = tokio::spawn(async move { future.await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while handoffs.pending(None).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    let notices = |entries: &[aiden_json::Value]| {
        entries
            .iter()
            .filter(|e| {
                e.get("id").and_then(aiden_json::Value::as_str).is_some_and(|id| id.starts_with("handoff-notice:"))
            })
            .count()
    };
    let session = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(notices(session.get("entries").and_then(aiden_json::Value::as_array).unwrap()), 1);
    let holder = AudienceOptions { handoffs: true, ..AudienceOptions::default() };
    service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            HANDOFF_WAIT_ID,
            "handoff-request-0015",
            &aiden_json::json!({ "outcome": "done" }),
            holder,
        )
        .await
        .unwrap();
    assert_eq!(asked.await.unwrap().unwrap().outcome, BotHandoffOutcome::Done);
    let session = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    assert_eq!(notices(session.get("entries").and_then(aiden_json::Value::as_array).unwrap()), 0);
    service.close().await;
}

/// ts: a hand-off holds a running turn at Waiting for you on bot:activity phones, after the hand-off frame
#[tokio::test]
async fn a_handoff_holds_a_running_turn_at_waiting_for_you_on_botactivity_phones_after_the_handoff_frame() {
    let driven = TestConversation::from_entries(vec![user(1, "Pay the bill")]);
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let handoffs = create_bot_handoffs();
    let runtime = runtime_variant(&fake, Some(driven.clone()), |_| {});
    let harness = bots_harness(None, true);
    let service = options_with(&harness, runtime, |o| {
        o.with_turn_intents(BotTurnIntents::new())
            .with_handoffs(handoffs_port(&handoffs), Arc::new(|_, _| Box::pin(async { Ok("focused".to_owned()) })))
    });
    let options = AudienceOptions { activity: true, handoffs: true, ..AudienceOptions::default() };
    let mut stream = open_audience_stream(&service, options.clone(), BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the snapshot").await;
    let searching = sjson!({ "run": { "inputs": [1] }, "tools": [{ "callId": "call_1", "name": "web_search", "status": "running" }] });
    driven.emit_view(vec![user(1, "Pay the bill")], docs(&[("pi.live", searching)])).await;
    let phases_of = |frames: &[aiden_json::Value]| -> Vec<Option<String>> {
        let mut phases = Vec::new();
        for frame in frames {
            let activity = match frame_type(frame) {
                "activity" => frame.get("payload").and_then(|p| p.get("activity")).cloned(),
                "snapshot" => snapshot_session(frame).get("activity").cloned(),
                _ => None,
            };
            if let Some(activity) = activity {
                let phase = if activity.is_null() {
                    None
                } else {
                    activity.get("phase").and_then(aiden_json::Value::as_str).map(str::to_owned)
                };
                if phases.last() != Some(&phase) {
                    phases.push(phase);
                }
            }
        }
        phases
    };
    stream.until(|s| phases_of(&s.frames).contains(&Some("searching".to_owned())), "the tool phase").await;
    let future = handoffs.request(BotHandoffRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: HANDOFF_WAIT_ID.to_owned(),
        tool_call_id: "call_fixture_36".to_owned(),
        kind: BotHandoffKind::Action,
        action: "Enter the 2FA code your bank sent you".to_owned(),
        why: Some("The bank asks for a code only you can see.".to_owned()),
        open: Some(HandoffOpenUrl { url: "https://bank.example.com/verify".to_owned() }),
        origin: None,
        target: None,
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    let asked = tokio::spawn(async move { future.await });
    stream.until(|s| phases_of(&s.frames).last() == Some(&Some("waiting".to_owned())), "the waiting phase").await;
    let opened = stream.frames.iter().position(|f| frame_type(f) == "handoff").expect("handoff frame");
    let waiting = stream
        .frames
        .iter()
        .position(|f| {
            frame_type(f) == "activity"
                && f.get("payload")
                    .and_then(|p| p.get("activity"))
                    .and_then(|a| a.get("phase"))
                    .and_then(aiden_json::Value::as_str)
                    == Some("waiting")
        })
        .expect("waiting activity");
    assert!(opened < waiting, "a phone has the card before the line says it waits on the person");
    let snapshot = service.session(BOT_ID, options).await.unwrap();
    assert_eq!(
        snapshot.get("handoff").and_then(|h| h.get("waitId")).and_then(aiden_json::Value::as_str),
        Some(HANDOFF_WAIT_ID)
    );
    assert_eq!(
        snapshot.get("activity").and_then(|a| a.get("phase")).and_then(aiden_json::Value::as_str),
        Some("waiting")
    );
    assert_eq!(
        handoffs.answer(BOT_ID, HANDOFF_WAIT_ID, &sj(&aiden_json::json!({ "outcome": "done" }))),
        BotHandoffAnswerOutcome::Answered
    );
    let _ = asked.await;
    stream.until(|s| phases_of(&s.frames).last() == Some(&Some("searching".to_owned())), "the turn back at work").await;
    let last_handoff = stream.frames.iter().rev().find(|f| frame_type(f) == "handoff").unwrap();
    assert_eq!(last_handoff.get("payload").and_then(|p| p.get("handoff")), Some(&aiden_json::Value::Null));
    assert!(gapless(&stream.frames));
    stream.close().await;
    service.close().await;
}

/// ts: a sign-in the Bot asks for reaches a holder as a sign_in card and other devices as a needs-you line, Finish on your Mac opens it there, and Skip from the phone answers the Bot
#[tokio::test]
async fn a_signin_the_bot_asks_for_reaches_a_holder_as_a_signin_card_and_other_devices_as_a_needsyou_line_finish_on_your_mac_opens_it_there_and_skip_from_the_phone_answers_the_bot()
 {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let handoffs = create_bot_handoffs();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let opened_hook = Arc::clone(&opened);
    let runtime = runtime_variant(&fake, None, |_| {});
    let harness = bots_harness(Some("Scout"), false);
    let service = options_with(&harness, runtime, |o| {
        o.with_handoffs(
            handoffs_port(&handoffs),
            Arc::new(move |bot_id, wait_id| {
                opened_hook.lock().unwrap().push((bot_id, wait_id));
                Box::pin(async { Ok("browser".to_owned()) })
            }),
        )
    });
    let mut stream =
        open_audience_stream(&service, AudienceOptions { handoffs: true, ..AudienceOptions::default() }, BOT_ID).await;
    stream.until(|s| !s.frames.is_empty(), "the holder snapshot").await;
    let future = handoffs.request(BotHandoffRequest {
        bot_id: BOT_ID.to_owned(),
        wait_id: HANDOFF_WAIT_ID.to_owned(),
        tool_call_id: "call_sign_in_1".to_owned(),
        kind: BotHandoffKind::SignIn,
        action: "Sign in to github.com".to_owned(),
        why: Some("To read your issues.".to_owned()),
        open: Some(HandoffOpenUrl { url: "https://github.com".to_owned() }),
        origin: Some("https://github.com".to_owned()),
        target: Some(BotHandoffTarget::Browser),
        source: BotHandoffSource::Tool,
        rule: None,
        browser_target: None,
        signal: None,
    });
    let asked = tokio::spawn(async move { future.await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while handoffs.pending(None).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        tokio::task::yield_now().await;
    }
    stream.until(|s| s.frames.iter().any(|f| frame_type(f) == "handoff"), "the sign-in frame").await;
    let card = stream
        .frames
        .iter()
        .find(|f| frame_type(f) == "handoff")
        .unwrap()
        .get("payload")
        .and_then(|p| p.get("handoff"))
        .unwrap()
        .clone();
    let wait_id = card.get("waitId").and_then(aiden_json::Value::as_str).unwrap().to_owned();
    let mut card_obj = sj(&card).as_object().unwrap().clone();
    card_obj.remove("waitId");
    assert_eq!(
        card_obj,
        sjson!({
            "kind": "sign_in",
            "action": "Sign in to github.com",
            "why": "To read your issues.",
            "open": { "url": "https://github.com" },
        })
        .as_object()
        .unwrap()
        .clone()
    );
    let legacy = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
    let last_entry = legacy.get("entries").and_then(aiden_json::Value::as_array).unwrap().last().unwrap();
    assert_eq!(
        last_entry.get("text").and_then(aiden_json::Value::as_str),
        Some("Scout needs you on your computer: Sign in to github.com")
    );
    let opened_resp = service
        .open_handoff_on_mac(DEVICE_ID, BOT_ID, &wait_id, "open-request-000101", &aiden_json::json!({}))
        .await
        .unwrap();
    assert_eq!(opened_resp, aiden_json::json!({ "waitId": wait_id, "opened": true }));
    assert_eq!(*opened.lock().unwrap(), vec![(BOT_ID.to_owned(), wait_id.clone())]);
    expect_error(
        service
            .answer_handoff(
                DEVICE_ID,
                BOT_ID,
                &wait_id,
                "handoff-request-0100",
                &aiden_json::json!({ "outcome": "done" }),
                AudienceOptions { handoffs: true, ..AudienceOptions::default() },
            )
            .await,
        ErrorCode::InvalidRequest,
        400,
    );
    service
        .answer_handoff(
            DEVICE_ID,
            BOT_ID,
            &wait_id,
            "handoff-request-0101",
            &aiden_json::json!({ "outcome": "skipped" }),
            AudienceOptions { handoffs: true, ..AudienceOptions::default() },
        )
        .await
        .unwrap();
    let result = asked.await.unwrap().unwrap();
    assert_eq!(result.outcome, BotHandoffOutcome::Skipped);
    stream
        .until(
            |s| {
                s.frames
                    .iter()
                    .rev()
                    .find(|f| frame_type(f) == "handoff")
                    .and_then(|f| f.get("payload"))
                    .and_then(|p| p.get("handoff"))
                    .map(|h| h.is_null())
                    .unwrap_or(false)
            },
            "the settled frame",
        )
        .await;
    stream.close().await;
    service.close().await;
}
