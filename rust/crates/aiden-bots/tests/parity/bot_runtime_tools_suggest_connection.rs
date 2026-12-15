//! port-of: main/services/bot-runtime-tools/suggest-connection.test.ts

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use aiden_approvals::coordinator::AbortSignal;
use aiden_bots::suggest_connection::{
    BotCallLogEntry, BotConnectionReadinessDeps, COMPOSIO_APPS, CONNECT_CARD_ENTRY_KIND, ConnectCardEntry,
    ConnectCardStatus, ConnectCardStatusDeps, ConnectCardType, ConnectionSetupEntry, SuggestConnectionDeps,
    connection_source_id_for, connection_suggestion_for, has_pending_connect_card, is_bot_connection_ready,
    resolve_connect_card_status, suggest_connection_tool,
};
use aiden_json::{Value, json};
use aiden_mcp::exposure::McpExposure;
use aiden_mcp::presets::{McpPresetHost, get_mcp_preset, server_from_preset};
use aiden_mcp::server::McpServer;
use aiden_tools::seam::{ReplayPolicy, ToolCall, ToolError, ToolResult, ToolSpec};

type Cards = Arc<Mutex<Vec<(String, ConnectCardEntry)>>>;

fn deps(cards: &Cards) -> SuggestConnectionDeps {
    let cards = Arc::clone(cards);
    SuggestConnectionDeps {
        is_connected: Arc::new(|_| false),
        bot_lacks_connection: None,
        chat_lacks_connection: None,
        is_dismissed: Arc::new(|_, _| false),
        append_connect_card: Arc::new(move |bot_id, card| {
            cards.lock().unwrap().push((bot_id.to_owned(), card));
            Ok(())
        }),
        has_pending_card: None,
    }
}

fn harness(change: impl FnOnce(&mut SuggestConnectionDeps)) -> (ToolSpec, Cards) {
    let cards = Cards::default();
    let mut deps = deps(&cards);
    change(&mut deps);
    (suggest_connection_tool("bot-a", deps), cards)
}

fn run(tool: &ToolSpec, arguments: Value) -> Result<ToolResult, ToolError> {
    tool.call(&ToolCall::new("call-1", arguments), None)
}

fn status(result: &ToolResult) -> &str {
    result.details.as_object().unwrap().get("status").unwrap().as_str().unwrap()
}

fn text(result: &ToolResult) -> &str {
    result.first_text().unwrap()
}

/// ts: the tool is named suggest_connection and declares pluginId and reason
#[test]
fn the_tool_is_named_suggest_connection_and_declares_pluginid_and_reason() {
    let (tool, _) = harness(|_| {});
    assert_eq!(tool.name, "suggest_connection");
    assert_eq!(tool.replay, Some(ReplayPolicy::Never));
    // The parameters Electron declares, byte for byte.
    assert_eq!(
        aiden_json::to_string(&tool.parameters),
        r#"{"type":"object","required":["pluginId","reason"],"properties":{"pluginId":{"type":"string","description":"Catalog id, for example gmail, google-calendar, notion, outlook-email, or composio."},"reason":{"type":"string","description":"One short sentence to the person explaining why connecting helps."}}}"#
    );
    assert!(tool.description.starts_with("Show the person a card offering to connect an app"));
}

/// ts: suggesting a plugin appends one pending connect card for this Bot
#[test]
fn suggesting_a_plugin_appends_one_pending_connect_card_for_this_bot() {
    let (tool, cards) = harness(|_| {});
    let result =
        run(&tool, json!({ "pluginId": "notion", "reason": "  So I can keep your meal plans in Notion.  " })).unwrap();
    let cards = cards.lock().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].0, "bot-a");
    assert_eq!(
        serde_json::to_string(&cards[0].1).unwrap(),
        r#"{"type":"connect_card","pluginId":"notion","reason":"So I can keep your meal plans in Notion.","status":"pending"}"#
    );
    assert_eq!(status(&result), "suggested");
    assert!(text(&result).contains("Notion"));
}

/// ts: already connected plugins are refused without a card
#[test]
fn already_connected_plugins_are_refused_without_a_card() {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = Arc::clone(&asked);
    let (tool, cards) = harness(|deps| {
        deps.is_connected = Arc::new(move |id| {
            seen.lock().unwrap().push(id.to_owned());
            id == "gmail"
        });
    });
    let result = run(&tool, json!({ "pluginId": "gmail", "reason": "Read your inbox." })).unwrap();
    assert!(cards.lock().unwrap().is_empty());
    assert_eq!(status(&result), "already_connected");
    assert!(text(&result).to_lowercase().contains("already connected"));
    assert_eq!(*asked.lock().unwrap(), vec!["gmail"]);
}

/// ts: an app connected in Aiden but left out of this Bot's access gets a card to add it
#[test]
fn an_app_connected_in_aiden_but_left_out_of_this_bots_access_gets_a_card_to_add_it() {
    let (tool, cards) = harness(|deps| {
        deps.is_connected = Arc::new(|id| id == "notion");
        deps.bot_lacks_connection = Some(Arc::new(|bot, id| bot == "bot-a" && id == "notion"));
    });
    let result = run(&tool, json!({ "pluginId": "notion", "reason": "Keep your notes." })).unwrap();
    assert_eq!(status(&result), "suggested");
    let cards = cards.lock().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!((cards[0].1.plugin_id.as_str(), cards[0].1.status), ("notion", ConnectCardStatus::Pending));
    assert!(text(&result).contains("doesn't include it"));
    assert!(!text(&result).to_lowercase().contains("already connected"));
}

/// ts: an app the Bot has but this chat's narrower access leaves out gets no card and no claim it works
#[test]
fn an_app_the_bot_has_but_this_chats_narrower_access_leaves_out_gets_no_card_and_no_claim_it_works() {
    let (tool, cards) = harness(|deps| {
        deps.is_connected = Arc::new(|id| id == "notion");
        deps.bot_lacks_connection = Some(Arc::new(|_, _| false));
        deps.chat_lacks_connection = Some(Arc::new(|bot, id| bot == "bot-a" && id == "notion"));
    });
    let result = run(&tool, json!({ "pluginId": "notion", "reason": "Keep your notes." })).unwrap();
    assert_eq!(status(&result), "chat_restricted");
    assert!(cards.lock().unwrap().is_empty(), "Add to this Bot could not change this chat's access");
    assert!(text(&result).contains("can't use it here"));
    assert!(!text(&result).contains("Use it instead"));
}

/// ts: a pending card reads connected, add to this Bot, not now, or still waiting
#[test]
fn a_pending_card_reads_connected_add_to_this_bot_not_now_or_still_waiting() {
    type Set = Arc<Mutex<HashSet<String>>>;
    let card = ConnectCardEntry {
        kind: ConnectCardType::ConnectCard,
        plugin_id: "notion".into(),
        reason: "Inbox.".into(),
        status: ConnectCardStatus::Pending,
    };
    let (connected, lacking, dismissed) = (Set::default(), Set::default(), Set::default());
    let (c, l, d) = (Arc::clone(&connected), Arc::clone(&lacking), Arc::clone(&dismissed));
    let deps = ConnectCardStatusDeps {
        is_connected: Arc::new(move |id| c.lock().unwrap().contains(id)),
        bot_lacks_connection: Arc::new(move |bot, source| l.lock().unwrap().contains(&format!("{bot}:{source}"))),
        is_dismissed: Arc::new(move |bot, id| d.lock().unwrap().contains(&format!("{bot}:{id}"))),
    };
    let shown = |bot: &str| serde_json::to_value(resolve_connect_card_status(bot, &card, &deps)).unwrap();
    assert_eq!(shown("bot-a"), "pending");
    dismissed.lock().unwrap().insert("bot-a:notion".into());
    assert_eq!(shown("bot-a"), "dismissed");
    dismissed.lock().unwrap().clear();
    connected.lock().unwrap().insert("notion".into());
    let notion_server = connection_source_id_for("notion").unwrap();
    lacking.lock().unwrap().insert(format!("bot-a:{notion_server}"));
    assert_eq!(shown("bot-a"), "needs_access");
    assert_eq!(shown("bot-b"), "connected", "another Bot has it");
    // Not now on Add to this Bot settles the card; nothing was granted.
    dismissed.lock().unwrap().insert("bot-a:notion".into());
    assert_eq!(shown("bot-a"), "dismissed");
    assert!(lacking.lock().unwrap().contains(&format!("bot-a:{notion_server}")));
    // Once the Bot can use the app, the card reads Connected even after Not now.
    lacking.lock().unwrap().clear();
    assert_eq!(shown("bot-a"), "connected");
    assert_eq!(connection_source_id_for("gmail"), None, "apps reached through Composio have none of their own");
}

/// ts: plugins dismissed for this Bot are refused, but other Bots are unaffected
#[test]
fn plugins_dismissed_for_this_bot_are_refused_but_other_bots_are_unaffected() {
    let cards = Cards::default();
    let mut deps = deps(&cards);
    deps.is_dismissed = Arc::new(|bot, id| bot == "bot-a" && id == "gmail");
    let ask = json!({ "pluginId": "gmail", "reason": "Inbox help." });
    let refused = run(&suggest_connection_tool("bot-a", deps.clone()), ask.clone()).unwrap();
    assert_eq!(status(&refused), "dismissed");
    assert!(text(&refused).contains("Not now"));
    run(&suggest_connection_tool("bot-b", deps), ask).unwrap();
    assert_eq!(cards.lock().unwrap().iter().map(|(bot, _)| bot.as_str()).collect::<Vec<_>>(), vec!["bot-b"]);
}

/// ts: at most one pending card per plugin when the caller can report pending cards
#[test]
fn at_most_one_pending_card_per_plugin_when_the_caller_can_report_pending_cards() {
    let (tool, cards) = harness(|deps| {
        let pending: Arc<Mutex<HashSet<String>>> = Arc::default();
        let shown = Arc::clone(&pending);
        let append = Arc::clone(&deps.append_connect_card);
        deps.has_pending_card = Some(Arc::new(move |_, id| Ok(shown.lock().unwrap().contains(id))));
        deps.append_connect_card = Arc::new(move |bot, card| {
            pending.lock().unwrap().insert(card.plugin_id.clone());
            append(bot, card)
        });
    });
    run(&tool, json!({ "pluginId": "notion", "reason": "Notes." })).unwrap();
    let second = run(&tool, json!({ "pluginId": "notion", "reason": "Notes again." })).unwrap();
    assert_eq!(cards.lock().unwrap().len(), 1);
    assert_eq!(status(&second), "pending");
}

/// ts: unknown plugins and blank reasons are refused
#[test]
fn unknown_plugins_and_blank_reasons_are_refused() {
    let (tool, cards) = harness(|_| {});
    let unknown = run(&tool, json!({ "pluginId": "made-up", "reason": "Because." })).unwrap();
    assert_eq!(status(&unknown), "unknown_plugin");
    let blank = run(&tool, json!({ "pluginId": "notion", "reason": "   " })).unwrap_err();
    assert!(blank.message.to_lowercase().contains("reason"));
    let wrong = run(&tool, json!({ "pluginId": 7, "reason": "x" })).unwrap_err();
    assert!(wrong.message.contains("pluginId"));
    assert!(cards.lock().unwrap().is_empty());
}

/// ts: long reasons are shortened to one card-sized sentence
#[test]
fn long_reasons_are_shortened_to_one_card_sized_sentence() {
    let (tool, cards) = harness(|_| {});
    run(&tool, json!({ "pluginId": "notion", "reason": "x".repeat(2_000) })).unwrap();
    let reason = cards.lock().unwrap()[0].1.reason.clone();
    assert_eq!(reason, format!("{}…", "x".repeat(279)));
}

/// ts: an aborted call appends nothing
#[test]
fn an_aborted_call_appends_nothing() {
    let (tool, cards) = harness(|_| {});
    let signal = AbortSignal::new();
    signal.abort();
    let call = ToolCall::new("c1", json!({ "pluginId": "notion", "reason": "Notes." }));
    assert!(tool.call(&call, Some(&signal)).unwrap_err().aborted);
    assert!(cards.lock().unwrap().is_empty());
}

/// ts: a plugin counts as connected only when its preset is enabled and signed in
#[test]
fn a_plugin_counts_as_connected_only_when_its_preset_is_enabled_and_signed_in() {
    let host = McpPresetHost { platform: "darwin".into(), homedir: "/Users/person".into() };
    let saved = |id: &str| server_from_preset(&get_mcp_preset(id).unwrap(), None, &host).unwrap();
    let (notion, composio) = (saved("notion"), saved("composio"));
    let servers = Arc::new(Mutex::new(vec![notion.clone(), composio.clone()]));
    let signed_in: Arc<Mutex<HashSet<String>>> = Arc::default();
    let keys: Arc<Mutex<HashSet<String>>> = Arc::default();
    let (list, key, oauth) = (Arc::clone(&servers), Arc::clone(&keys), Arc::clone(&signed_in));
    let deps = BotConnectionReadinessDeps {
        list_servers: Box::new(move || list.lock().unwrap().clone()),
        has_preset_key: Box::new(move |server| key.lock().unwrap().contains(&server.id)),
        has_oauth_tokens: Box::new(move |server, _| oauth.lock().unwrap().contains(&server.id)),
        host: host.clone(),
    };
    let with_notion = |change: &dyn Fn(&mut McpServer)| {
        let mut changed = notion.clone();
        change(&mut changed);
        *servers.lock().unwrap() = vec![changed, composio.clone()];
    };
    // Saved but never signed in: the Bot must still be able to suggest it.
    assert!(!is_bot_connection_ready("notion", &deps));
    signed_in.lock().unwrap().insert(notion.id.clone());
    assert!(is_bot_connection_ready("notion", &deps));
    with_notion(&|server| server.enabled = false);
    assert!(!is_bot_connection_ready("notion", &deps));
    // Switched off for the model: the Bot can't use it, so it is not "connected".
    with_notion(&|server| server.exposure = McpExposure::Hidden);
    assert!(!is_bot_connection_ready("notion", &deps));
    with_notion(&|server| {
        server.exposure = McpExposure::Direct;
        server.hidden_tools = vec!["search".into()];
    });
    assert!(is_bot_connection_ready("notion", &deps));
    with_notion(&|_| {});

    // An API-key preset is connected only once its key is saved.
    assert!(!is_bot_connection_ready("composio", &deps));
    keys.lock().unwrap().insert(composio.id.clone());
    assert!(is_bot_connection_ready("composio", &deps));
    // Apps reached through Composio are never reported: Aiden can't see inside it.
    assert!(!is_bot_connection_ready("gmail", &deps));

    // A record that is not a valid preset server is not usable.
    with_notion(&|server| server.url = Some("https://attacker.invalid/mcp".into()));
    assert!(!is_bot_connection_ready("notion", &deps));
    assert!(!is_bot_connection_ready("not-a-plugin", &deps));
}

/// ts: bound to a Bot call, the card is written into that call's conversation, and a card the chat still shows is pending
#[test]
fn bound_to_a_bot_call_the_card_is_written_into_that_calls_conversation_and_a_card_the_chat_still_shows_is_pending() {
    // The calling conversation; a call reads it newest first.
    let log: Arc<Mutex<Vec<BotCallLogEntry>>> = Arc::default();
    let push = |kind: &str, head: Option<u64>, data: Value| {
        let mut log = log.lock().unwrap();
        let id = log.len() as u64 + 1;
        log.push(BotCallLogEntry { id, kind: kind.into(), head, data });
    };
    let (tool, _) = harness(|deps| {
        let (written, read) = (Arc::clone(&log), Arc::clone(&log));
        deps.append_connect_card = Arc::new(move |_, card| {
            let mut log = written.lock().unwrap();
            let id = log.len() as u64 + 1;
            let data = serde_json::to_value(card).unwrap().into();
            log.push(BotCallLogEntry { id, kind: CONNECT_CARD_ENTRY_KIND.into(), head: None, data });
            Ok(())
        });
        deps.has_pending_card = Some(Arc::new(move |_, plugin_id| {
            let newest_first: Vec<_> = read.lock().unwrap().iter().rev().cloned().collect();
            Ok(has_pending_connect_card(&newest_first, plugin_id))
        }));
    });
    let suggest = || {
        let result = run(&tool, json!({ "pluginId": "notion", "reason": "Keep plans in Notion." })).unwrap();
        status(&result).to_owned()
    };
    let cards = || log.lock().unwrap().iter().filter(|entry| entry.kind == CONNECT_CARD_ENTRY_KIND).count();

    assert_eq!(suggest(), "suggested");
    assert_eq!(log.lock().unwrap()[0].kind, "aiden.connect-card");
    assert_eq!(suggest(), "pending", "the card already waits in the chat");
    assert_eq!(log.lock().unwrap().len(), 1);

    // A compaction whose kept context starts after the card: the chat no longer shows it, so it may be
    // offered again.
    push("pi.compaction", Some(2), json!({}));
    assert_eq!(suggest(), "suggested");
    assert_eq!(cards(), 2);

    // Rust-only: the newest card decides, so one that was settled is not waiting any more.
    push(CONNECT_CARD_ENTRY_KIND, None, json!({ "pluginId": "notion", "status": "dismissed" }));
    assert_eq!(suggest(), "suggested");

    let (unbound, _) = harness(|deps| {
        let needs_chat = || "Suggesting a connection needs a Bot conversation.".to_owned();
        deps.append_connect_card = Arc::new(move |_, _| Err(needs_chat()));
        deps.has_pending_card = Some(Arc::new(move |_, _| Err(needs_chat())));
    });
    let error = run(&unbound, json!({ "pluginId": "gmail", "reason": "Read your mail." })).unwrap_err();
    assert!(error.message.contains("needs a Bot conversation"), "unbound, it writes nowhere");
}

/// Rust-only: suggestions come from the connector catalog and Composio's app list
/// (the assertions of `renderer/shared/bot-connections.test.ts`)
#[test]
fn suggestions_come_from_the_connector_catalog_and_composios_apps() {
    let setup = |id: &str| connection_suggestion_for(id).map(|suggestion| suggestion.setup_entry);
    let preset = |id: &str| Some(ConnectionSetupEntry::McpPreset { preset_id: id.to_owned() });
    assert_eq!(
        serde_json::to_string(&connection_suggestion_for("notion").unwrap()).unwrap(),
        r#"{"pluginId":"notion","name":"Notion","iconId":"notion","setupEntry":{"kind":"mcp-preset","presetId":"notion"}}"#
    );
    assert_eq!(setup("composio"), preset("composio"));
    assert_eq!(setup("figma-desktop"), preset("figma-desktop"));
    for (id, name) in COMPOSIO_APPS {
        let wanted = ConnectionSetupEntry::Composio { preset_id: "composio", app_name: name.to_owned() };
        assert_eq!(setup(id), Some(wanted), "{id}");
    }
    // Unknown, not available yet, and Mac app connectors are never suggested.
    for id in ["not-a-plugin", "", "figma", "__proto__", "imcp"] {
        assert_eq!(connection_suggestion_for(id), None, "{id}");
    }
}
