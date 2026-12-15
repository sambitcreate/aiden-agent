//! port-of: main/services/bot-inbox-projection.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use aiden_bots::inbox_projection::{
    BOT_INBOX_LIMIT_FAVORITE_COUNT, BOT_INBOX_LIMIT_INDEX_ENTRIES, BOT_INBOX_LIMIT_RESPONSE_BYTES,
    BOT_INBOX_LIMIT_SEARCH_CANDIDATES, BotInboxBatchItem, BotInboxBatchRequestItem, BotInboxChatMeta,
    BotInboxProjectionDeps, BotInboxProjectionError, BotInboxProjectionService, BotInboxQuery,
    merge_bot_inbox_activity_previews, project_bot_favorite_order, sanitize_bot_inbox_text,
};
use aiden_bots::types::BotDefinition;
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

fn make_bot(id: &str, name: Option<&str>, desc: Option<&str>) -> BotDefinition {
    serde_json::from_value(json!({
        "id": id,
        "revision": format!("bot_{id}"),
        "name": name.map(str::to_owned).unwrap_or_else(|| format!("Bot {id}")),
        "description": desc.map(str::to_owned).unwrap_or_else(|| format!("Purpose {id}")),
        "instructions": format!("Private instructions {id}"),
        "avatar": { "version": 1, "shape": "wisp", "color": "lilac" },
        "createdAt": 1,
        "updatedAt": 2
    }))
    .unwrap()
}

fn make_chat(
    id: &str,
    bot_id: Option<&str>,
    updated_at: i64,
    created_at: i64,
    title: Option<&str>,
    owned: bool,
) -> BotInboxChatMeta {
    BotInboxChatMeta {
        id: id.into(),
        title: title.map(str::to_owned).unwrap_or_else(|| format!("Title {id}")),
        bot_id: bot_id.map(str::to_owned),
        has_feature_owner: owned,
        created_at,
        updated_at,
        preview: None,
    }
}

#[derive(Default)]
struct Calls {
    bots: usize,
    metadata: usize,
    batch: usize,
    requested: Vec<Vec<String>>,
}

struct Fixture {
    service: BotInboxProjectionService,
    calls: Arc<Mutex<Calls>>,
}

fn fixture(
    bots: Vec<BotDefinition>,
    chats: Vec<BotInboxChatMeta>,
    previews: HashMap<String, String>,
    activity: HashMap<String, String>,
) -> Fixture {
    let calls = Arc::new(Mutex::new(Calls::default()));
    let c1 = calls.clone();
    let c2 = calls.clone();
    let c3 = calls.clone();
    let service = BotInboxProjectionService::new(BotInboxProjectionDeps {
        list_bots: Box::new(move || {
            c1.lock().unwrap().bots += 1;
            Ok(bots.clone())
        }),
        list_chat_metadata: Box::new(move || {
            c2.lock().unwrap().metadata += 1;
            Ok(chats.clone())
        }),
        project_batch: Box::new(move |req| {
            let mut g = c3.lock().unwrap();
            g.batch += 1;
            g.requested.push(req.iter().map(|e| e.chat_id.clone()).collect());
            drop(g);
            Ok(req
                .iter()
                .map(|e| {
                    let state = activity.get(&e.chat_id).cloned().unwrap_or_else(|| "idle".into());
                    let can_resp = state == "waiting_for_approval";
                    BotInboxBatchItem {
                        chat_id: e.chat_id.clone(),
                        preview: previews.get(&e.chat_id).cloned(),
                        activity_state: state,
                        can_respond_to_approval: can_resp,
                    }
                })
                .collect())
        }),
    });
    Fixture { service, calls }
}

/// ts: projects recent Bot conversations newest-first with one indexed and one bounded batch read
#[test]
fn projects_recent_bot_conversations_newest_first_with_one_indexed_and_one_bounded_batch_read() {
    let app = fixture(
        vec![make_bot("bot-a", None, None), make_bot("bot-b", None, None)],
        vec![
            make_chat("regular-newest", None, 100, 1, None, false),
            make_chat("bot-new", Some("bot-a"), 50, 1, None, false),
            make_chat("unknown-bot", Some("bot-missing"), 45, 1, None, false),
            make_chat("bot-old", Some("bot-b"), 40, 1, None, false),
        ],
        HashMap::from([
            ("bot-new".into(), "Latest visible reply".into()),
            ("bot-old".into(), "Older visible reply".into()),
        ]),
        HashMap::from([("bot-new".into(), "running".into()), ("bot-old".into(), "waiting_for_approval".into())]),
    );
    let page = app.service.list(&BotInboxQuery::default()).unwrap();
    let ids: Vec<&str> = page.conversations.iter().map(|e| e.chat_id.as_str()).collect();
    assert_eq!(ids, vec!["bot-new", "bot-old"]);
    assert_eq!(page.conversations[0].preview.as_deref(), Some("Latest visible reply"));
    assert_eq!(page.conversations[0].activity_state, "running");
    assert_eq!(page.conversations[1].activity_state, "waiting_for_approval");
    assert!(page.conversations[1].can_respond_to_approval);
    let c = app.calls.lock().unwrap();
    assert_eq!((c.bots, c.metadata, c.batch), (1, 1, 1));
    assert_eq!(c.requested, vec![vec!["bot-new".to_owned(), "bot-old".to_owned()]]);
}

/// ts: projects only the deterministic newest canonical chat for each Bot
#[test]
fn projects_only_the_deterministic_newest_canonical_chat_for_each_bot() {
    let app = fixture(
        vec![make_bot("bot-a", None, None), make_bot("bot-b", None, None)],
        vec![
            make_chat("legacy-a", Some("bot-a"), 40, 20, None, false),
            make_chat("canonical-a", Some("bot-a"), 50, 10, None, false),
            make_chat("tie-z", Some("bot-b"), 30, 10, None, false),
            make_chat("tie-a", Some("bot-b"), 30, 10, None, false),
        ],
        HashMap::new(),
        HashMap::new(),
    );
    let page = app.service.list(&BotInboxQuery::default()).unwrap();
    let ids: Vec<&str> = page.conversations.iter().map(|e| e.chat_id.as_str()).collect();
    assert_eq!(ids, vec!["canonical-a", "tie-a"]);
    assert_eq!(app.calls.lock().unwrap().requested, vec![vec!["canonical-a".to_owned(), "tie-a".to_owned()]]);
}

/// ts: normal pagination batches only the selected page and uses a stable keyset cursor
#[test]
fn normal_pagination_batches_only_the_selected_page_and_uses_a_stable_keyset_cursor() {
    let bots: Vec<_> = (0..61).map(|i| make_bot(&format!("bot-{i:02}"), None, None)).collect();
    let chats: Vec<_> = bots
        .iter()
        .enumerate()
        .map(|(i, b)| make_chat(&format!("chat-{i:02}"), Some(&b.id), 100 - i as i64, 1, None, false))
        .collect();
    let app = fixture(bots, chats, HashMap::new(), HashMap::new());

    let first = app.service.list(&BotInboxQuery { limit: Some(10), ..Default::default() }).unwrap();
    assert_eq!(first.conversations.len(), 10);
    assert_eq!(app.calls.lock().unwrap().requested[0].len(), 10);
    assert!(first.next_cursor.is_some());

    let second = app
        .service
        .list(&BotInboxQuery { limit: Some(10), cursor: first.next_cursor.clone(), ..Default::default() })
        .unwrap();
    assert_eq!(second.conversations.len(), 10);
    assert_eq!(app.calls.lock().unwrap().requested[1].len(), 10);
    let unique: HashSet<_> =
        first.conversations.iter().chain(second.conversations.iter()).map(|e| e.chat_id.as_str()).collect();
    assert_eq!(unique.len(), 20);
    let t_second = OffsetDateTime::parse(&second.conversations[0].updated_at, &Rfc3339).unwrap();
    let t_first_last = OffsetDateTime::parse(&first.conversations.last().unwrap().updated_at, &Rfc3339).unwrap();
    assert!(t_second < t_first_last);
}

/// ts: search uses one bounded precomputed-preview batch and never requests full histories
#[test]
fn search_uses_one_bounded_precomputed_preview_batch_and_never_requests_full_histories() {
    let bots: Vec<_> = (0..250).map(|i| make_bot(&format!("bot-{i:03}"), None, None)).collect();
    let chats: Vec<_> = bots
        .iter()
        .enumerate()
        .map(|(i, b)| make_chat(&format!("chat-{i:03}"), Some(&b.id), 1_000 - i as i64, 1, None, false))
        .collect();
    let previews: HashMap<_, _> = chats
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.clone(), if i == 199 { "The unique needle".into() } else { "ordinary".into() }))
        .collect();
    let app = fixture(bots, chats, previews, HashMap::new());

    let page = app
        .service
        .list(&BotInboxQuery { query: Some("needle".into()), limit: Some(10), ..Default::default() })
        .unwrap();
    assert_eq!(page.conversations.iter().map(|e| e.chat_id.as_str()).collect::<Vec<_>>(), vec!["chat-199"]);
    assert_eq!(app.calls.lock().unwrap().batch, 1);
    assert_eq!(app.calls.lock().unwrap().requested[0].len(), BOT_INBOX_LIMIT_SEARCH_CANDIDATES);
    assert!(page.next_cursor.is_some());

    let continued = app
        .service
        .list(&BotInboxQuery {
            query: Some("needle".into()),
            limit: Some(10),
            cursor: page.next_cursor,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(app.calls.lock().unwrap().batch, 2);
    assert!(app.calls.lock().unwrap().requested[1].len() <= BOT_INBOX_LIMIT_SEARCH_CANDIDATES);
    assert!(continued.conversations.is_empty());
}

/// ts: search covers safe bot name, purpose, title, and precomputed preview
#[test]
fn search_covers_safe_bot_name_purpose_title_and_precomputed_preview() {
    let bots = vec![
        make_bot("bot-name", Some("Sherlock"), None),
        make_bot("bot-purpose", None, Some("Research outbreaks")),
        make_bot("bot-title", None, None),
        make_bot("bot-preview", None, None),
    ];
    let chats = vec![
        make_chat("by-name", Some("bot-name"), 40, 1, Some("One"), false),
        make_chat("by-purpose", Some("bot-purpose"), 30, 1, Some("Two"), false),
        make_chat("by-title", Some("bot-title"), 20, 1, Some("Tokyo plan"), false),
        make_chat("by-preview", Some("bot-preview"), 10, 1, Some("Four"), false),
    ];
    let previews = HashMap::from([("by-preview".into(), "Make a latte".into())]);
    let app = fixture(bots, chats, previews, HashMap::new());

    assert_eq!(
        app.service
            .list(&BotInboxQuery { query: Some("sherlock".into()), ..Default::default() })
            .unwrap()
            .conversations
            .len(),
        1
    );
    assert_eq!(
        app.service
            .list(&BotInboxQuery { query: Some("outbreak".into()), ..Default::default() })
            .unwrap()
            .conversations
            .len(),
        1
    );
    assert_eq!(
        app.service
            .list(&BotInboxQuery { query: Some("tokyo".into()), ..Default::default() })
            .unwrap()
            .conversations
            .iter()
            .map(|e| e.chat_id.as_str())
            .collect::<Vec<_>>(),
        vec!["by-title"]
    );
    assert_eq!(
        app.service
            .list(&BotInboxQuery { query: Some("latte".into()), ..Default::default() })
            .unwrap()
            .conversations
            .iter()
            .map(|e| e.chat_id.as_str())
            .collect::<Vec<_>>(),
        vec!["by-preview"]
    );
}

/// ts: bot filters remain disjoint and a cursor is bound to its exact search scope
#[test]
fn bot_filters_remain_disjoint_and_a_cursor_is_bound_to_its_exact_search_scope() {
    let app = fixture(
        vec![make_bot("bot-a", None, None), make_bot("bot-b", None, None)],
        vec![
            make_chat("a-one", Some("bot-a"), 30, 1, None, false),
            make_chat("b-one", Some("bot-b"), 20, 1, None, false),
            make_chat("regular", None, 40, 1, None, false),
        ],
        HashMap::new(),
        HashMap::new(),
    );
    let first = app
        .service
        .list(&BotInboxQuery { bot_id: Some("bot-a".into()), limit: Some(1), ..Default::default() })
        .unwrap();
    assert_eq!(first.conversations.iter().map(|e| e.chat_id.as_str()).collect::<Vec<_>>(), vec!["a-one"]);
    assert!(first.next_cursor.is_none());

    let paged = fixture(
        vec![make_bot("bot-a", None, None), make_bot("bot-b", None, None)],
        vec![
            make_chat("a-one", Some("bot-a"), 30, 1, None, false),
            make_chat("b-one", Some("bot-b"), 20, 1, None, false),
        ],
        HashMap::new(),
        HashMap::new(),
    );
    let page = paged
        .service
        .list(&BotInboxQuery { query: Some("title".into()), limit: Some(1), ..Default::default() })
        .unwrap();
    assert!(page.next_cursor.is_some());
    assert!(
        paged
            .service
            .list(&BotInboxQuery {
                query: Some("different".into()),
                cursor: page.next_cursor.clone(),
                ..Default::default()
            })
            .is_err()
    );
    assert!(
        paged
            .service
            .list(&BotInboxQuery {
                bot_id: Some("bot-b".into()),
                query: Some("title".into()),
                cursor: page.next_cursor,
                ..Default::default()
            })
            .is_err()
    );
}

/// ts: ambient text projection redacts paths, links, and common credentials
#[test]
fn ambient_text_projection_redacts_paths_links_and_common_credentials() {
    let secret = "sk-1234567890abcdef";
    let source = format!(
        "Saved /Users/person/.aiden/bots/home/private.txt at https://user:pass@example.test?q=secret API_KEY={secret}"
    );
    let sanitized = sanitize_bot_inbox_text(Some(&source), 500);
    assert!(!sanitized.contains("/Users"));
    assert!(!sanitized.contains("example.test"));
    assert!(!sanitized.contains(secret));
    assert!(sanitized.contains("[file]"));
    assert!(sanitized.contains("[link]"));
    assert!(sanitized.contains("[private]"));

    let app = fixture(
        vec![make_bot("bot-a", None, None)],
        vec![make_chat("chat-a", Some("bot-a"), 10, 1, Some(&source), false)],
        HashMap::from([("chat-a".into(), format!("{source} private tool result"))]),
        HashMap::new(),
    );
    let page = app.service.list(&BotInboxQuery::default()).unwrap();
    let serialized = serde_json::to_string(&page).unwrap();
    assert!(!serialized.contains("Private instructions"));
    assert!(!serialized.contains(secret));
}

/// ts: result strings, response bytes, query, cursor, index, and batch work stay bounded
#[test]
fn result_strings_response_bytes_query_cursor_index_and_batch_work_stay_bounded() {
    let chats: Vec<_> = (0..50)
        .map(|i| make_chat(&format!("chat-{i}"), Some("bot-a"), 100 - i as i64, 1, Some(&"🧪".repeat(2_000)), false))
        .collect();
    let previews: HashMap<_, _> = chats.iter().map(|c| (c.id.clone(), "🧪".repeat(1_000))).collect();
    let app = fixture(vec![make_bot("bot-a", None, None)], chats, previews, HashMap::new());

    let page = app.service.list(&BotInboxQuery { limit: Some(50), ..Default::default() }).unwrap();
    assert!(!page.conversations.is_empty());
    assert!(page.conversations.iter().all(|e| e.title.chars().count() <= 1_024));
    assert!(page.conversations.iter().all(|e| e.preview.as_deref().unwrap_or("").chars().count() <= 500));
    assert!(serde_json::to_string(&page).unwrap().len() <= BOT_INBOX_LIMIT_RESPONSE_BYTES);

    let err_q = app.service.list(&BotInboxQuery { query: Some("x".repeat(201)), ..Default::default() }).unwrap_err();
    assert!(err_q.to_string().contains("search is invalid"));
    let err_c = app.service.list(&BotInboxQuery { cursor: Some("x".repeat(129)), ..Default::default() }).unwrap_err();
    assert!(err_c.to_string().contains("cursor is invalid"));

    let too_large = fixture(
        vec![make_bot("bot-a", None, None)],
        (0..=BOT_INBOX_LIMIT_INDEX_ENTRIES)
            .map(|i| make_chat(&format!("chat-{i}"), Some("bot-a"), (i + 1) as i64, 1, None, false))
            .collect(),
        HashMap::new(),
        HashMap::new(),
    );
    let err_l = too_large.service.list(&BotInboxQuery::default()).unwrap_err();
    assert!(err_l.to_string().contains("too large"));
    assert_eq!(too_large.calls.lock().unwrap().batch, 0);
}

/// ts: batch output is exact, bounded to requested ids, and must include authoritative activity
#[test]
fn batch_output_is_exact_bounded_to_requested_ids_and_must_include_authoritative_activity() {
    let make_svc =
        |pb: Box<dyn Fn(&[BotInboxBatchRequestItem]) -> Result<Vec<BotInboxBatchItem>, String> + Send + Sync>| {
            BotInboxProjectionService::new(BotInboxProjectionDeps {
                list_bots: Box::new(|| Ok(vec![make_bot("bot-a", None, None)])),
                list_chat_metadata: Box::new(|| Ok(vec![make_chat("chat-a", Some("bot-a"), 10, 1, None, false)])),
                project_batch: pb,
            })
        };

    assert!(make_svc(Box::new(|_| Ok(vec![]))).list(&BotInboxQuery::default()).is_err());
    assert!(
        make_svc(Box::new(|_| Ok(vec![BotInboxBatchItem {
            chat_id: "different".into(),
            activity_state: "idle".into(),
            can_respond_to_approval: false,
            preview: None,
        }])))
        .list(&BotInboxQuery::default())
        .is_err()
    );
    assert!(
        make_svc(Box::new(|_| Ok(vec![BotInboxBatchItem {
            chat_id: "chat-a".into(),
            activity_state: "private_runtime_state".into(),
            can_respond_to_approval: false,
            preview: None,
        }])))
        .list(&BotInboxQuery::default())
        .is_err()
    );
    let err = make_svc(Box::new(|_| Err("/Users/person/.aiden/private/state.json".into())))
        .list(&BotInboxQuery::default())
        .unwrap_err();
    assert_eq!(err, BotInboxProjectionError::generic());
}

/// ts: projection keeps order and excludes unknown, duplicate, and excess ids
#[test]
fn projection_keeps_order_and_excludes_unknown_duplicate_and_excess_ids() {
    let mut bots = vec![make_bot("one", None, None), make_bot("two", None, None)];
    for i in 0..30 {
        bots.push(make_bot(&format!("extra-{i}"), None, None));
    }
    let mut stored: Vec<String> = vec!["two".into(), "unknown".into(), "archived".into(), "two".into(), "one".into()];
    for i in 0..30 {
        stored.push(format!("extra-{i}"));
    }
    let refs: Vec<&str> = stored.iter().map(String::as_str).collect();
    let projected = project_bot_favorite_order(&refs, &bots);
    assert_eq!(&projected[..2], &["two", "one"]);
    assert_eq!(projected.len(), BOT_INBOX_LIMIT_FAVORITE_COUNT);
    assert_eq!(projected.iter().collect::<HashSet<_>>().len(), projected.len());
}

/// ts: production batch composition joins indexed previews by chat identity
#[test]
fn production_batch_composition_joins_indexed_previews_by_chat_identity() {
    let merged = merge_bot_inbox_activity_previews(
        &[
            BotInboxBatchRequestItem {
                chat_id: "chat-a".into(),
                bot_id: "bot-a".into(),
                updated_at: 2,
                preview: Some("Latest answer".into()),
            },
            BotInboxBatchRequestItem { chat_id: "chat-b".into(), bot_id: "bot-b".into(), updated_at: 1, preview: None },
        ],
        &[
            BotInboxBatchItem {
                chat_id: "chat-b".into(),
                activity_state: "idle".into(),
                can_respond_to_approval: false,
                preview: None,
            },
            BotInboxBatchItem {
                chat_id: "chat-a".into(),
                activity_state: "running".into(),
                can_respond_to_approval: false,
                preview: None,
            },
        ],
    );
    assert_eq!(
        merged,
        vec![
            BotInboxBatchItem {
                chat_id: "chat-b".into(),
                activity_state: "idle".into(),
                can_respond_to_approval: false,
                preview: None
            },
            BotInboxBatchItem {
                chat_id: "chat-a".into(),
                activity_state: "running".into(),
                can_respond_to_approval: false,
                preview: Some("Latest answer".into()),
            },
        ]
    );
}

/// ts: feature-owned chats never appear in the Bot inbox even when they carry a botId
#[test]
fn feature_owned_chats_never_appear_in_the_bot_inbox_even_when_they_carry_a_botid() {
    let app = fixture(
        vec![make_bot("bot-a", None, None), make_bot("bot-b", None, None)],
        vec![
            make_chat("owned-bot-chat", Some("bot-a"), 60, 1, None, true),
            make_chat("bot-chat", Some("bot-b"), 20, 1, None, false),
        ],
        HashMap::new(),
        HashMap::new(),
    );
    let page = app.service.list(&BotInboxQuery::default()).unwrap();
    assert_eq!(page.conversations.iter().map(|e| e.chat_id.as_str()).collect::<Vec<_>>(), vec!["bot-chat"]);
    assert_eq!(app.calls.lock().unwrap().requested, vec![vec!["bot-chat".to_owned()]]);
}

/// Rust-only: ambient inbox text hides a credential that directly follows a non-ASCII letter
#[test]
fn inbox_text_hides_a_credential_after_a_non_ascii_letter() {
    assert_eq!(sanitize_bot_inbox_text(Some("密码password=hunter2 ok"), 200), "密码[private] ok");
    assert_eq!(sanitize_bot_inbox_text(Some("énote api_key: abc\u{feff}/Users/ana/x"), 200), "énote [private][file]");
}

/// Rust-only: a whole-second time keeps its milliseconds, as `toISOString` writes it and phones parse it
#[test]
fn times_always_carry_three_fraction_digits() {
    let f = fixture(
        vec![make_bot("bot-a", None, None)],
        vec![make_chat("chat-a", Some("bot-a"), 1_700_000_000_000, 1_699_999_999_050, None, false)],
        HashMap::new(),
        HashMap::new(),
    );
    let page = f.service.list(&BotInboxQuery::default()).unwrap();
    assert_eq!(page.conversations[0].created_at, "2023-11-14T22:13:19.050Z");
    assert_eq!(page.conversations[0].updated_at, "2023-11-14T22:13:20.000Z");
}
