//! port-of: tests/e2e/bot-peers.spec.ts
//!
//! Exercises the real desktop `AppHarness` (`DesktopBots`, `DesktopBotHandlers`,
//! `DesktopBotPeersService`, `BotCapabilityStore` persistence, and `RemoteBotPeersHost`) together
//! with the mounted `bot_peer_manager_dialog` in `App`'s `Peers` panel tab (pair review,
//! bidirectional approval, concurrent revision bump, exact-same-request idempotent replay, stale
//! revision conflict refusal, and persistence across relaunch), plus the shipped
//! `bot_peer_exchange_dialog` + `BotPeerJournal` over the canonical
//! `protocol/aiden-remote/v1/fixtures/bot-peers.json` fixture (Stop confirmation, saved Stop retry,
//! `mixed_inputs` blocked receipt settling the journal, and phone-width layout/focus).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::types::BotCreateInput;
use aiden_core::Platform;
use aiden_desktop::bots::pending_changes::{Attempt, ChangeOutcome, ChangeSlot};
use aiden_e2e::{AppHarness, Options};
use aiden_feature_bots_pages::panel_fields::PanelLook;
use aiden_feature_bots_pages::peers::{
    BotPeerAttempt, BotPeerAttemptKind, BotPeerDialogAction, BotPeerExchangeDetail, BotPeerExchangeProps,
    BotPeerJournal, BotPeerMutation, BotPeerRef, BotPeerStopMutation, BotPeerStopReceipt, bot_peer_exchange_dialogs,
};
use aiden_json::Value as AidenValue;
use aiden_remote_server::bots::RemoteBotPeersHost;
use aiden_rune_test::Harness;
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El};
use serde_json::Value;

const BOT_PLANNER: &str = "bot_planner";
const BOT_RESEARCHER: &str = "bot_researcher";
const LATER_MUTATION_ID: &str = "55555555-5555-4555-8555-555555555555";
const CONFLICT_MUTATION_ID: &str = "66666666-6666-4666-8666-666666666666";
const MISSING_STOP_MUTATION_ID: &str = "77777777-7777-4777-8777-777777777777";

struct ExchangeHost {
    exchange: BotPeerExchangeDetail,
    journal: BotPeerJournal,
    peer_stops: Vec<BotPeerStopMutation>,
    confirm_stop: bool,
    ex_error: Option<String>,
    ex_message: Option<String>,
    evidence_title: String,
    evidence_text: String,
    now_ms: i64,
    seq: u64,
    palette: Pal,
    typography: Type,
    motion: Motion,
    viewport: (f32, f32),
}

impl ExchangeHost {
    fn next_uuid(&mut self) -> String {
        self.seq += 1;
        format!("00000000-0000-4000-8000-{:012x}", self.seq)
    }

    fn saved_stops(&self) -> Vec<BotPeerAttempt> {
        self.journal
            .pending(BOT_PLANNER)
            .into_iter()
            .filter(
                |a| matches!(&a.kind, BotPeerAttemptKind::Stop { request } if request.exchange_id == self.exchange.id),
            )
            .collect()
    }

    fn perform_stop(&mut self, request: BotPeerStopMutation, retry: bool) {
        self.ex_error = None;
        self.ex_message = None;
        let fresh = if retry { Some(&self.exchange) } else { None };
        if let Err(error) =
            self.journal.record(BotPeerAttemptKind::Stop { request: request.clone() }, self.now_ms, retry, fresh)
        {
            self.ex_error = Some(error);
            return;
        }
        self.peer_stops.push(request.clone());
        let replayed = self.peer_stops.len() > 1;
        self.exchange.state = if replayed { "running" } else { "stopping" }.to_owned();
        self.exchange.last_stop = Some(BotPeerStopReceipt {
            mutation_id: request.mutation_id,
            state: if replayed { "blocked" } else { "requested" }.to_owned(),
            reason: replayed.then(|| "mixed_inputs".to_owned()),
            at: self.now_ms,
        });
        if replayed {
            assert!(self.journal.settle_stop(BOT_PLANNER, &self.exchange), "a blocked receipt settles the saved Stop");
        }
    }

    fn handle_exchange(&mut self, action: BotPeerDialogAction) {
        match action {
            BotPeerDialogAction::RequestStop => self.confirm_stop = true,
            BotPeerDialogAction::CancelStop => self.confirm_stop = false,
            BotPeerDialogAction::ConfirmStop => {
                self.confirm_stop = false;
                let mutation_id = self.next_uuid();
                let expected_revision = self.exchange.revision.clone();
                let request = BotPeerStopMutation {
                    bot_id: BOT_PLANNER.to_owned(),
                    exchange_id: self.exchange.id.clone(),
                    mutation_id,
                    expected_revision,
                };
                self.perform_stop(request, false);
            }
            BotPeerDialogAction::RetrySavedStop(request) => self.perform_stop(request, true),
            BotPeerDialogAction::RefreshExchange => {}
            _ => {}
        }
    }
}

fn render_exchange(host: &ExchangeHost, _: &mut Cx<ExchangeHost>) -> El {
    let saved_stops = host.saved_stops();
    let props = BotPeerExchangeProps {
        exchange: Some(&host.exchange),
        saved_stops: &saved_stops,
        confirm_stop: host.confirm_stop,
        busy: false,
        error: host.ex_error.as_deref(),
        message: host.ex_message.as_deref(),
        evidence: None,
        viewport: host.viewport,
        on_action: Rc::new(ExchangeHost::handle_exchange),
    };
    let look = PanelLook { m: &host.motion, p: &host.palette, t: &host.typography };
    rune::el().children(bot_peer_exchange_dialogs(&props, look))
}

fn fixture() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/aiden-remote/v1/fixtures/bot-peers.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&raw).expect("bot-peers fixture JSON")
}

fn peer_ref(value: &Value) -> BotPeerRef {
    BotPeerRef {
        bot_id: value["botId"].as_str().unwrap_or_default().to_owned(),
        name: value["name"].as_str().unwrap_or_default().to_owned(),
        available: true,
    }
}

fn states<S>(h: &Harness<S>, role: &str, name: &str) -> Vec<String> {
    h.tree()
        .as_array()
        .and_then(|nodes| {
            nodes.iter().find(|n| {
                n.get("role").and_then(|r| r.as_str()) == Some(role)
                    && n.get("name").and_then(|r| r.as_str()) == Some(name)
            })
        })
        .and_then(|n| n.get("states"))
        .and_then(|s| s.as_array())
        .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn all_text<S>(h: &Harness<S>) -> String {
    let mut parts = Vec::new();
    for node in h.elements() {
        if let Some(t) = node.text {
            parts.push(t);
        }
        if let Some(l) = node.label {
            parts.push(l);
        }
    }
    parts.join(" ")
}

fn has_role_name<S>(h: &Harness<S>, role: &str, name: &str) -> bool {
    h.tree().as_array().is_some_and(|nodes| {
        nodes.iter().any(|n| {
            n.get("role").and_then(|r| r.as_str()) == Some(role) && n.get("name").and_then(|r| r.as_str()) == Some(name)
        })
    })
}

fn seed_bot(app: &AppHarness, bot_id: &str, name: &str) {
    super::bots_starter::create_app_bot(app, bot_id, BotCreateInput::new(name, format!("You are {name}.")));
}

fn invoke_peer(app: &AppHarness, rt: &tokio::runtime::Runtime, channel: &str, input: AidenValue) -> AidenValue {
    let handlers = app.state().services.bots.handlers.clone();
    rt.block_on(handlers.invoke(channel, RendererDocumentOwner::always_live(), input))
        .unwrap_or_else(|e| panic!("invoke {channel}: {e}"))
}

fn open_planner_peers_panel(app: &mut AppHarness) {
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation opens", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Planner");
    app.wait_until("Planner route opens", |a| {
        a.state().bots_ui.active_bot_id.as_deref() == Some(BOT_PLANNER) && a.state().bots_ui.chat_pane.bot_found
    });
    app.click_role("button", "Planner settings");
    app.wait_until("the row in Settings", |a| a.h.by_key("ba-peers").is_some());
    app.h.update(|_, tx| tx.scroll_into_view("ba-peers".to_owned()));
    app.click_key("ba-peers");
    app.wait_until("Peers settings and catalog load from DesktopBotPeersService", |a| {
        a.state().bots_ui.peers_manager.settings.is_some()
            && a.state().bots_ui.peers_manager.catalog.is_some()
            && a.h.by_key("bot-peer-manager-dialog").is_some()
    });
}

/// ts: Bot pairs review both names, preserve lost requests and inspect Stop outcomes at phone widths
#[test]
fn bot_pairs_review_both_names_preserve_lost_requests_and_inspect_stop_outcomes_at_phone_widths() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    app.wait_until("Bot storage ready", |a| a.state().services.bots.access_notice().is_ok());
    seed_bot(&app, BOT_PLANNER, "Planner");
    seed_bot(&app, BOT_RESEARCHER, "Researcher");
    let bots = app.state().services.bots.list_bots().expect("real Bot store");
    assert!(bots.iter().any(|b| b.id == BOT_PLANNER && b.name == "Planner"));
    assert!(bots.iter().any(|b| b.id == BOT_RESEARCHER && b.name == "Researcher"));

    // All 7 `bots:peers:*` channels are mounted on the real DesktopBotHandlers.
    for action in ["settings", "catalog", "mutate", "exchanges", "exchange", "stop", "evidence"] {
        let channel = format!("bots:peers:{action}");
        assert!(app.state().services.bots.handlers.handlers.registry().contains(&channel), "{channel} must be mounted");
    }

    // Open Planner -> Planner settings -> Peers tab through the real desktop UI.
    open_planner_peers_panel(&mut app);

    let manager = app.h.by_key("bot-peer-manager-dialog").expect("mounted manager dialog");
    assert_eq!(manager.info.role, "dialog");
    assert_eq!(manager.info.label.as_deref(), Some("Bot messaging · Planner"));
    assert!(app.has_text("No Bot pairs approved."));
    let catalog = app.state().bots_ui.peers_manager.catalog.clone().expect("real peer catalog");
    assert!(catalog.bots.iter().any(|b| b.bot_id == BOT_RESEARCHER && b.name == "Researcher"));
    assert!(catalog.bots.iter().all(|b| b.bot_id != BOT_PLANNER), "a Bot is never in its own peer catalog");

    // Selecting Researcher opens Review pair; both names and recipient rules show before any mutation.
    app.h.update(|s, _| {
        s.bots_ui.peers_manager.candidate = BOT_RESEARCHER.to_owned();
        s.sync();
    });
    app.pump();
    app.click_key("bot-peer-review-pair");
    app.wait_until("Approve Bot pair dialog opens", |a| a.h.by_key("bot-peer-confirm-dialog").is_some());
    let review = app.h.by_key("bot-peer-confirm-dialog").expect("Approve Bot pair dialog");
    assert_eq!(review.info.role, "dialog");
    assert_eq!(review.info.label.as_deref(), Some("Approve Bot pair"));
    let review_text = all_text(&app.h);
    assert!(review_text.contains("Planner ↔ Researcher"), "both names are shown: {review_text}");
    assert!(review_text.contains("Both Bots may send requests to each other"), "recipient rules are shown");

    // Review sends zero mutations to the real DesktopBotPeersService.
    let before_settings = invoke_peer(&app, &rt, "bots:peers:settings", aiden_json::json!({ "botId": BOT_PLANNER }));
    assert!(before_settings.get("pairs").and_then(AidenValue::as_array).is_some_and(Vec::is_empty));
    let approve_request =
        app.state().bots_ui.peers_manager.confirmation.as_ref().expect("pending confirmation request").request.clone();
    let approve_mutation_id = approve_request.mutation_id().to_owned();

    // Confirm through the real App UI: DesktopBotHandlers -> DesktopBotPeersService -> BotCapabilityStore.
    app.click_key("bot-peer-confirm-ok");
    app.wait_until("approved pair persists and reloads into App UI", |a| {
        a.has_text("Planner and Researcher can message each other.")
    });

    // Both Bots and the Remote host observe the same persisted bidirectional pair.
    let planner_settings = invoke_peer(&app, &rt, "bots:peers:settings", aiden_json::json!({ "botId": BOT_PLANNER }));
    let planner_pairs = planner_settings.get("pairs").and_then(AidenValue::as_array).expect("planner pairs");
    assert_eq!(planner_pairs.len(), 1);
    assert_eq!(
        planner_pairs[0].get("peer").and_then(|p| p.get("botId")).and_then(AidenValue::as_str),
        Some(BOT_RESEARCHER)
    );
    let after_approve_revision =
        planner_settings.get("revision").and_then(AidenValue::as_str).expect("revision after approve").to_owned();

    let researcher_settings =
        invoke_peer(&app, &rt, "bots:peers:settings", aiden_json::json!({ "botId": BOT_RESEARCHER }));
    let researcher_pairs = researcher_settings.get("pairs").and_then(AidenValue::as_array).expect("researcher pairs");
    assert_eq!(researcher_pairs.len(), 1);
    assert_eq!(
        researcher_pairs[0].get("peer").and_then(|p| p.get("botId")).and_then(AidenValue::as_str),
        Some(BOT_PLANNER)
    );

    let remote_settings = rt
        .block_on(RemoteBotPeersHost::settings(app.state().services.bots.handlers.peers.as_ref(), BOT_PLANNER))
        .expect("RemoteBotPeersHost::settings");
    assert_eq!(remote_settings.get("pairs").and_then(AidenValue::as_array).map(Vec::len), Some(1));

    let persisted_raw = app
        .state()
        .services
        .bots
        .runtime
        .capability_store
        .get_peer_messaging_state()
        .expect("read persisted peer state")
        .expect("peer messaging state written to BotCapabilityStore");
    assert!(persisted_raw.contains(BOT_RESEARCHER));

    // Lost-reply recovery + concurrent other-device edit:
    // 1) A later edit ("later phone edit") advances Planner's revision on the real DesktopBotPeersService.
    let phone_edit = invoke_peer(
        &app,
        &rt,
        "bots:peers:mutate",
        aiden_json::json!({
            "action": "describe",
            "botId": BOT_PLANNER,
            "mutationId": LATER_MUTATION_ID,
            "expectedRevision": after_approve_revision,
            "routingDescription": "Plans multi-step trips.",
        }),
    );
    assert_eq!(phone_edit.get("ok").and_then(AidenValue::as_bool), Some(true));
    assert_eq!(phone_edit.get("replayed").and_then(AidenValue::as_bool), Some(false));
    let later_revision = phone_edit
        .get("snapshot")
        .and_then(|s| s.get("revision"))
        .and_then(AidenValue::as_str)
        .expect("later revision")
        .to_owned();
    assert_ne!(later_revision, after_approve_revision);

    // 2) The app saved the original Approve request before sending it, and its reply was lost.
    //    The change stays saved, so closing and reopening the Peers tab offers it again.
    //    (The page first catches up with the later edit, so no older read is still on its way.)
    // main shows Bot messaging in a dialog of its own (`bot-peers.tsx:247`).
    app.click_key("bot-peer-close");
    app.wait_until("Peers dialog closes", |a| a.h.by_key("bot-peer-manager-dialog").is_none());
    app.h.update(|_, tx| tx.scroll_into_view("ba-peers".to_owned()));
    app.click_key("ba-peers");
    app.wait_until("the page shows the later edit", |a| {
        a.state().bots_ui.peers_manager.settings.as_ref().is_some_and(|s| s.revision == later_revision)
    });
    let approve_wire: AidenValue = serde_json::to_value(&approve_request).expect("serialize approve_request").into();
    let saved = Arc::clone(&app.state().services.bots.runtime.pending_changes);
    let request = serde_json::to_value(&approve_request).expect("serialize approve_request");
    let sent = saved
        .record(
            BOT_PLANNER,
            &ChangeSlot::PeerSettings,
            &approve_mutation_id,
            &request,
            app.state().env.clock.now_ms(),
            Attempt::First,
        )
        .expect("the change is saved before it is sent");
    saved.settle(&sent, ChangeOutcome::Unknown).expect("a lost reply keeps it");

    // main shows Bot messaging in a dialog of its own (`bot-peers.tsx:247`).
    app.click_key("bot-peer-close");
    app.wait_until("Peers dialog closes", |a| a.h.by_key("bot-peer-manager-dialog").is_none());
    app.h.update(|_, tx| tx.scroll_into_view("ba-peers".to_owned()));
    app.click_key("ba-peers");
    app.wait_until("Peers dialog reopens with Retry saved change", |a| {
        a.h.by_key("bot-peer-manager-dialog").is_some() && has_role_name(&a.h, "button", "Retry saved change")
    });

    // Click Retry saved change in the real App UI: dispatches the exact original approve_request.
    app.click_key(&format!("bot-peer-retry-btn-{approve_mutation_id}"));
    app.wait_until("replayed retry reloads latest settings from DesktopBotPeersService", |a| {
        a.state().bots_ui.peers_manager.error.is_none()
            && a.state()
                .bots_ui
                .peers_manager
                .settings
                .as_ref()
                .is_some_and(|s| s.revision == later_revision && s.routing_description == "Plans multi-step trips.")
    });

    // Direct IPC replay of the exact same original request returns ok=true, replayed=true even
    // though a later edit bumped the revision; a fresh mutationId with the same stale revision conflicts.
    let replayed = invoke_peer(&app, &rt, "bots:peers:mutate", approve_wire);
    assert_eq!(replayed.get("ok").and_then(AidenValue::as_bool), Some(true));
    assert_eq!(replayed.get("replayed").and_then(AidenValue::as_bool), Some(true));
    assert_eq!(
        replayed.get("snapshot").and_then(|s| s.get("revision")).and_then(AidenValue::as_str),
        Some(later_revision.as_str())
    );
    assert_eq!(
        replayed.get("snapshot").and_then(|s| s.get("pairs")).and_then(AidenValue::as_array).map(Vec::len),
        Some(1)
    );

    let mut stale_new_request = approve_request.clone();
    if let BotPeerMutation::Approve { mutation_id, .. } = &mut stale_new_request {
        *mutation_id = CONFLICT_MUTATION_ID.to_owned();
    }
    let stale_wire: AidenValue = serde_json::to_value(&stale_new_request).expect("serialize stale").into();
    let conflict = invoke_peer(&app, &rt, "bots:peers:mutate", stale_wire);
    assert_eq!(conflict.get("ok").and_then(AidenValue::as_bool), Some(false));
    assert_eq!(conflict.get("code").and_then(AidenValue::as_str), Some("conflict"));

    app.wait_until("the confirmed change is no longer kept", |a| {
        saved.waiting(BOT_PLANNER, &ChangeSlot::PeerSettings) == Ok(Vec::new())
            && !has_role_name(&a.h, "button", "Retry saved change")
    });

    // Real exchanges / exchange / evidence / stop handlers on DesktopBotPeersService.
    let exchanges = invoke_peer(&app, &rt, "bots:peers:exchanges", aiden_json::json!({ "botId": BOT_PLANNER }));
    assert_eq!(exchanges.get("botId").and_then(AidenValue::as_str), Some(BOT_PLANNER));
    assert!(exchanges.get("exchanges").and_then(AidenValue::as_array).is_some_and(Vec::is_empty));
    let missing_exchange = invoke_peer(
        &app,
        &rt,
        "bots:peers:exchange",
        aiden_json::json!({ "botId": BOT_PLANNER, "exchangeId": "missing_exchange" }),
    );
    assert!(missing_exchange.is_null());
    let missing_evidence = invoke_peer(
        &app,
        &rt,
        "bots:peers:evidence",
        aiden_json::json!({ "botId": BOT_PLANNER, "exchangeId": "missing_exchange", "kind": "source" }),
    );
    assert!(missing_evidence.is_null());
    let missing_stop = invoke_peer(
        &app,
        &rt,
        "bots:peers:stop",
        aiden_json::json!({
            "botId": BOT_PLANNER,
            "exchangeId": "missing_exchange",
            "mutationId": MISSING_STOP_MUTATION_ID,
            "expectedRevision": "rev_1",
        }),
    );
    assert_eq!(missing_stop.get("ok").and_then(AidenValue::as_bool), Some(false));
    assert_eq!(missing_stop.get("code").and_then(AidenValue::as_str), Some("not_found"));

    // An e2e profile must never write a real macOS Keychain rollback checkpoint.
    let head = app.state().services.bots.runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never touch the real Keychain");

    // Persistence survives app relaunch: reopening Planner -> Peers loads the saved pair from disk.
    let applied = app.state().applied.clone();
    let mut app = app.relaunch();
    app.resize((1280.0, 900.0));
    app.wait_until("Bot storage ready after relaunch", |a| a.state().services.bots.access_notice().is_ok());
    open_planner_peers_panel(&mut app);
    assert!(app.has_text("Planner and Researcher can message each other."));
    assert!(app.has_text("Plans multi-step trips."));

    // Shipped `bot_peer_exchange_dialogs` + `BotPeerJournal` stop/retry & phone-width checks over
    // the canonical `protocol/aiden-remote/v1/fixtures/bot-peers.json` fixture.
    let raw = fixture();
    let waiting = &raw["waiting"];
    let exchange = BotPeerExchangeDetail {
        id: waiting["id"].as_str().unwrap_or_default().to_owned(),
        revision: waiting["revision"].as_str().unwrap_or_default().to_owned(),
        title: waiting["title"].as_str().unwrap_or_default().to_owned(),
        direction: waiting["direction"].as_str().unwrap_or_default().to_owned(),
        kind: waiting["kind"].as_str().unwrap_or_default().to_owned(),
        state: "running".to_owned(),
        return_state: waiting["returnState"].as_str().unwrap_or_default().to_owned(),
        sender: peer_ref(&waiting["sender"]),
        recipient: peer_ref(&waiting["recipient"]),
        request_text: raw["detail"]["request"]["text"].as_str().unwrap_or_default().to_owned(),
        result: None,
        blocked_reason: None,
        can_stop: true,
        last_stop: None,
    };

    let host = ExchangeHost {
        exchange,
        journal: BotPeerJournal::default(),
        peer_stops: Vec::new(),
        confirm_stop: false,
        ex_error: None,
        ex_message: None,
        evidence_title: raw["evidence"]["title"].as_str().unwrap_or_default().to_owned(),
        evidence_text: raw["evidence"]["text"].as_str().unwrap_or_default().to_owned(),
        now_ms: 1_000_000,
        seq: 0,
        palette: Pal::new(&applied),
        typography: Type::of(&applied),
        motion: Motion::new(false),
        viewport: (1280.0, 900.0),
    };
    let mut h = Harness::mount(host, render_exchange, (1280.0, 900.0), false);
    h.settle();

    let exchange_dialog = h.by_key("bot-peer-exchange-dialog").expect("Bot exchange dialog");
    assert_eq!(exchange_dialog.info.role, "dialog");
    assert_eq!(exchange_dialog.info.label.as_deref(), Some("Bot exchange"));
    assert!(h.state().evidence_title == "Original request" && !h.state().evidence_text.is_empty());

    // Stop exchange: confirm, then the unconfirmed Stop stays saved in BotPeerJournal for retry.
    h.click("bot-ex-stop");
    h.settle();
    let confirm = h.by_key("bot-ex-confirm-stop-dialog").expect("Stop this exchange? dialog");
    assert_eq!(confirm.info.role, "alertdialog");
    assert_eq!(confirm.info.label.as_deref(), Some("Stop this exchange?"));
    h.click("bot-ex-stop-confirm");
    h.settle();
    assert!(has_role_name(&h, "button", "Retry saved Stop"));
    assert_eq!(h.state().journal.pending(BOT_PLANNER).len(), 1);
    assert_eq!(h.state().peer_stops.len(), 1);
    assert_eq!(h.state().exchange.state, "stopping");
    assert_eq!(h.state().exchange.last_stop.as_ref().map(|s| s.state.as_str()), Some("requested"));

    // Retry the saved Stop: exact same request is replayed; blocked mixed-inputs settles the journal.
    h.click("bot-ex-retry-stop-btn");
    h.settle();
    assert_eq!(h.state().peer_stops.len(), 2);
    assert_eq!(h.state().peer_stops[1], h.state().peer_stops[0]);
    assert!(h.state().journal.pending(BOT_PLANNER).is_empty());
    assert_eq!(h.state().exchange.state, "running");
    let receipt = h.state().exchange.last_stop.as_ref().expect("blocked stop receipt");
    assert_eq!(receipt.state, "blocked");
    assert_eq!(receipt.reason.as_deref(), Some("mixed_inputs"));
    assert!(!has_role_name(&h, "button", "Retry saved Stop"), "a terminal blocked receipt settles the retry");

    // Phone widths: the live exchange dialog stays inside the viewport without overflow and keeps
    // its visible action reachable and focusable.
    for width in [1280.0_f32, 600.0_f32, 390.0_f32] {
        h.set_viewport((width, 900.0), 1.0);
        h.update(|host, _| host.viewport = (width, 900.0));
        h.settle();
        let dialog = h.by_key("bot-peer-exchange-dialog").expect("exchange dialog root");
        assert!(dialog.info.rect[2] <= width + 1.0, "exchange dialog overflows width {width}: {:?}", dialog.info.rect);
        let stop = h.by_role("button", "Stop exchange").expect("Stop exchange action");
        let [x, y, w, height] = stop.info.rect;
        assert!(
            x >= -1.0 && y >= -1.0 && x + w <= width + 1.0 && y + height <= 900.0,
            "Stop exchange outside {width}x900"
        );
        if stop.info.focusable {
            h.focus("bot-ex-stop");
            assert_eq!(h.focused().as_deref(), Some("bot-ex-stop"));
        } else {
            assert!(!states(&h, "button", "Stop exchange").iter().any(|s| s == "disabled"));
        }
    }

    drop(h);
    drop(app);
    drop(rt);
}
