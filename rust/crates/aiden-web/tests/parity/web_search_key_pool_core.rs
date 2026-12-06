//! port-of: main/services/web-search-key-pool-core.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_web::search::AdapterRequest;
use aiden_web::search::adapters::HttpTransport;
use aiden_web::search::key_pool::{
    CooldownReason, KeyPoolStrategy, KeyPoolTracker, empty_key_pool_document, format_cooldown, move_entry,
    normalize_label, parse_key_pool_document, renderer_state, reorder_entries, run_with_key_pool,
    serialize_key_pool_document,
};
use aiden_web::search::key_pool::{KeyPool, KeyPoolError, PoolEntryMetadata, PooledKey};
use aiden_web::search::registry::CredentialMode;

use crate::web_search_adapters_support::{FakeTransport, fixture_text};

const MINUTE: i64 = 60_000;

fn clock(start: i64) -> (Arc<std::sync::Mutex<i64>>, Arc<dyn Fn() -> i64 + Send + Sync>) {
    let now = Arc::new(std::sync::Mutex::new(start));
    let reader = Arc::clone(&now);
    (now, Arc::new(move || *reader.lock().unwrap()))
}

fn pool(strategy: KeyPoolStrategy, keys: &[&str]) -> KeyPool {
    KeyPool {
        strategy,
        keys: keys
            .iter()
            .enumerate()
            .map(|(index, key)| PooledKey { id: format!("k{}", index + 1), key: (*key).to_owned() })
            .collect(),
    }
}

fn request(key: &str) -> AdapterRequest {
    AdapterRequest {
        query: "pool failover".to_owned(),
        num_results: 2,
        credential_mode: CredentialMode::ApiKey,
        credential: Some(key.to_owned()),
        existing_auth: None,
    }
}

#[derive(Clone)]
struct ScriptedTransport {
    statuses: Vec<(String, u16)>,
    sent: Arc<std::sync::Mutex<Vec<String>>>,
    success_body: String,
}

impl ScriptedTransport {
    fn new(statuses: &[(&str, u16)]) -> Self {
        Self {
            statuses: statuses.iter().map(|(key, status)| ((*key).to_owned(), *status)).collect(),
            sent: Arc::default(),
            success_body: fixture_text("tavily-search/json-success.json"),
        }
    }

    fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }

    fn search(
        &self,
        key: &str,
    ) -> Result<aiden_web::search::core::WebSearchResultSet, aiden_web::search::core::CaughtError> {
        let adapter = aiden_web::search::adapters::provider_adapter_with_transport(
            "tavily",
            Arc::new(KeyTransport { script: self.clone() }),
        )
        .unwrap();
        adapter.search(&request(key))
    }
}

struct KeyTransport {
    script: ScriptedTransport,
}

impl HttpTransport for KeyTransport {
    fn send(
        &self,
        request: &aiden_web::search::adapters::HttpRequest,
    ) -> Result<aiden_web::search::adapters::HttpResponse, aiden_web::search::adapters::TransportError> {
        let authorization = request.header("Authorization").unwrap_or_default();
        let key = authorization.strip_prefix("Bearer ").unwrap_or(authorization).to_owned();
        self.script.sent.lock().unwrap().push(key.clone());
        let status = self
            .script
            .statuses
            .iter()
            .find(|(scripted, _)| *scripted == key)
            .map(|(_, status)| *status)
            .unwrap_or(500);
        if status == 200 {
            Ok(aiden_web::search::adapters::HttpResponse {
                status: 200,
                body: self.script.success_body.as_bytes().to_vec(),
                content_type: Some("application/json".to_owned()),
            })
        } else {
            Ok(aiden_web::search::adapters::HttpResponse {
                status,
                body: format!(r#"{{"detail":"rejected {key}"}}"#).into_bytes(),
                content_type: Some("application/json".to_owned()),
            })
        }
    }
}

fn classify(error: &aiden_web::search::core::CaughtError) -> Option<CooldownReason> {
    match error {
        aiden_web::search::core::CaughtError::Search(error) if error.kind == "auth" => Some(CooldownReason::Auth),
        aiden_web::search::core::CaughtError::Search(error) if error.kind == "quota" => Some(CooldownReason::Quota),
        _ => None,
    }
}

/// ts: ordered pools fail over past rejected and rate-limited keys to a healthy one
#[test]
fn ordered_pools_fail_over_past_rejected_and_rate_limited_keys_to_a_healthy_one() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    let transport = ScriptedTransport::new(&[("tvly-a", 401), ("tvly-b", 429), ("tvly-c", 200)]);
    let keys = pool(KeyPoolStrategy::Ordered, &["tvly-a", "tvly-b", "tvly-c"]);
    let result =
        run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)).unwrap();
    assert!(!result.results.is_empty());
    assert_eq!(transport.sent(), ["tvly-a", "tvly-b", "tvly-c"]);
    assert_eq!(tracker.cooldown("tavily", "k1").map(|c| c.reason), Some(CooldownReason::Auth));
    assert_eq!(tracker.cooldown("tavily", "k2").map(|c| c.reason), Some(CooldownReason::Quota));
    assert_eq!(tracker.cooldown("tavily", "k3"), None);
    let transport = ScriptedTransport::new(&[("tvly-a", 401), ("tvly-b", 429), ("tvly-c", 200)]);
    run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)).unwrap();
    assert_eq!(transport.sent(), ["tvly-c"]);
}

/// ts: Tavily's plan-quota status codes also rotate to the next key
#[test]
fn tavilys_plan_quota_status_codes_also_rotate_to_the_next_key() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    let transport = ScriptedTransport::new(&[("tvly-a", 432), ("tvly-b", 433), ("tvly-c", 200)]);
    let keys = pool(KeyPoolStrategy::Ordered, &["tvly-a", "tvly-b", "tvly-c"]);
    run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)).unwrap();
    assert_eq!(transport.sent(), ["tvly-a", "tvly-b", "tvly-c"]);
    assert_eq!(tracker.cooldown("tavily", "k1").map(|c| c.reason), Some(CooldownReason::Quota));
    assert_eq!(tracker.cooldown("tavily", "k2").map(|c| c.reason), Some(CooldownReason::Quota));
}

/// ts: non-credential failures stop immediately instead of burning other keys
#[test]
fn non_credential_failures_stop_immediately_instead_of_burning_other_keys() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    let transport = ScriptedTransport::new(&[("tvly-a", 500), ("tvly-b", 200)]);
    let keys = pool(KeyPoolStrategy::Ordered, &["tvly-a", "tvly-b"]);
    let outcome = run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key));
    match outcome {
        Err(KeyPoolError::Failed(aiden_web::search::core::CaughtError::Search(error))) => {
            assert_ne!(error.kind, "auth");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(transport.sent(), ["tvly-a"]);
    assert_eq!(tracker.cooldown("tavily", "k1"), None);
}

/// ts: when every key is cooling, no request is sent and the error names the recoverable kind
#[test]
fn when_every_key_is_cooling_no_request_is_sent_and_the_error_names_the_recoverable_kind() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    let transport = ScriptedTransport::new(&[("tvly-a", 401), ("tvly-b", 429)]);
    let keys = pool(KeyPoolStrategy::Ordered, &["tvly-a", "tvly-b"]);
    match run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)) {
        Err(KeyPoolError::Exhausted(CooldownReason::Quota)) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(transport.sent().len(), 2);
    let transport = ScriptedTransport::new(&[("tvly-a", 401), ("tvly-b", 429)]);
    match run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)) {
        Err(KeyPoolError::Exhausted(CooldownReason::Quota)) => {}
        other => panic!("{other:?}"),
    }
    assert!(transport.sent().is_empty(), "a fully cooling pool must not touch the network");
    let (_now, now) = clock(1_000_000);
    let auth_only = KeyPoolTracker::new(now);
    auth_only.record_failure("tavily", "k1", CooldownReason::Auth);
    match run_with_key_pool(
        "tavily",
        &pool(KeyPoolStrategy::Ordered, &["tvly-a"]),
        &auth_only,
        &|| false,
        classify,
        |key| transport.search(key),
    ) {
        Err(KeyPoolError::Exhausted(CooldownReason::Auth)) => {}
        other => panic!("{other:?}"),
    }
    assert!(transport.sent().is_empty());
}

/// ts: cooldowns expire on the clock and escalate on repeated failures of the same kind
#[test]
fn cooldowns_expire_on_the_clock_and_escalate_on_repeated_failures_of_the_same_kind() {
    let (now, clock_now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(clock_now);
    let first = tracker.record_failure("tavily", "k1", CooldownReason::Quota);
    assert_eq!(first.until - tracker.current_time(), MINUTE);
    let second = tracker.record_failure("tavily", "k1", CooldownReason::Quota);
    assert_eq!(second.until - tracker.current_time(), 2 * MINUTE);
    *now.lock().unwrap() += 2 * MINUTE - 1;
    assert!(tracker.cooldown("tavily", "k1").is_some());
    *now.lock().unwrap() += 1;
    assert_eq!(tracker.cooldown("tavily", "k1"), None);
    for _ in 0..12 {
        tracker.record_failure("tavily", "k2", CooldownReason::Quota);
    }
    assert_eq!(tracker.cooldown("tavily", "k2").unwrap().until - tracker.current_time(), 60 * MINUTE);
    let auth = tracker.record_failure("tavily", "k2", CooldownReason::Auth);
    assert_eq!(auth.consecutive_failures, 1);
    assert_eq!(auth.until - tracker.current_time(), 15 * MINUTE);
    tracker.record_success("tavily", "k2");
    assert_eq!(tracker.record_failure("tavily", "k2", CooldownReason::Quota).until - tracker.current_time(), MINUTE);
}

/// ts: round-robin starts each search on the next key while ordered always starts first
#[test]
fn round_robin_starts_each_search_on_the_next_key_while_ordered_always_starts_first() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    let transport = ScriptedTransport::new(&[("tvly-a", 200), ("tvly-b", 200), ("tvly-c", 200)]);
    let keys = pool(KeyPoolStrategy::RoundRobin, &["tvly-a", "tvly-b", "tvly-c"]);
    for _ in 0..4 {
        run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)).unwrap();
    }
    assert_eq!(transport.sent(), ["tvly-a", "tvly-b", "tvly-c", "tvly-a"]);
    let transport = ScriptedTransport::new(&[("tvly-a", 200), ("tvly-b", 200), ("tvly-c", 200)]);
    let ordered = pool(KeyPoolStrategy::Ordered, &["tvly-a", "tvly-b", "tvly-c"]);
    for _ in 0..3 {
        let (_now, now) = clock(1_000_000);
        let ordered_tracker = KeyPoolTracker::new(now);
        run_with_key_pool("tavily", &ordered, &ordered_tracker, &|| false, classify, |key| transport.search(key))
            .unwrap();
    }
    assert_eq!(transport.sent(), ["tvly-a", "tvly-a", "tvly-a"]);
}

/// ts: round-robin skips a cooling key and cancellation stops failover
#[test]
fn round_robin_skips_a_cooling_key_and_cancellation_stops_failover() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    tracker.record_failure("tavily", "k2", CooldownReason::Quota);
    let transport = ScriptedTransport::new(&[("tvly-a", 200), ("tvly-b", 200), ("tvly-c", 200)]);
    let keys = pool(KeyPoolStrategy::RoundRobin, &["tvly-a", "tvly-b", "tvly-c"]);
    for _ in 0..3 {
        run_with_key_pool("tavily", &keys, &tracker, &|| false, classify, |key| transport.search(key)).unwrap();
    }
    assert_eq!(transport.sent(), ["tvly-a", "tvly-c", "tvly-c"]);

    let cancelled = Arc::new(AtomicBool::new(false));
    let aborting = ScriptedTransport::new(&[("tvly-a", 429), ("tvly-b", 200)]);
    let probe = Arc::clone(&cancelled);
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    let outcome = run_with_key_pool(
        "tavily",
        &pool(KeyPoolStrategy::Ordered, &["tvly-a", "tvly-b"]),
        &tracker,
        &|| probe.load(Ordering::SeqCst),
        classify,
        |key| {
            let result = aborting.search(key);
            cancelled.store(true, Ordering::SeqCst);
            result
        },
    );
    match outcome {
        Err(KeyPoolError::Cancelled) => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(aborting.sent(), ["tvly-a"]);
}

/// ts: the renderer projection carries labels and cooldowns but never key material
#[test]
fn the_renderer_projection_carries_labels_and_cooldowns_but_never_key_material() {
    let (_now, now) = clock(1_000_000);
    let tracker = KeyPoolTracker::new(now);
    tracker.record_failure("tavily", "primary", CooldownReason::Quota);
    let document = aiden_web::search::key_pool::KeyPoolDocument {
        version: 1,
        strategy: KeyPoolStrategy::RoundRobin,
        entries: vec![
            PoolEntryMetadata { id: "primary".to_owned(), label: "Personal".to_owned(), added_at: 10 },
            PoolEntryMetadata { id: "abc123".to_owned(), label: "Team".to_owned(), added_at: 20 },
        ],
    };
    let state = renderer_state("tavily", &document, &tracker);
    assert_eq!(state.strategy, KeyPoolStrategy::RoundRobin);
    assert_eq!(
        state
            .entries
            .iter()
            .map(|e| (e.id.as_str(), e.label.as_str(), e.cooldown.map(|c| c.reason)))
            .collect::<Vec<_>>(),
        [("primary", "Personal", Some(CooldownReason::Quota)), ("abc123", "Team", None)]
    );
    assert_eq!(state.entries[0].cooldown.unwrap().until, tracker.current_time() + MINUTE);
}

/// ts: the encrypted pool index round-trips and rejects malformed or oversized documents
#[test]
fn the_encrypted_pool_index_round_trips_and_rejects_malformed_or_oversized_documents() {
    use aiden_web::search::key_pool::KeyPoolDocument;
    let document = KeyPoolDocument {
        version: 1,
        strategy: KeyPoolStrategy::Ordered,
        entries: vec![
            PoolEntryMetadata { id: "primary".to_owned(), label: "Key 1".to_owned(), added_at: 1 },
            PoolEntryMetadata { id: "a1b2".to_owned(), label: "Key 2".to_owned(), added_at: 2 },
        ],
    };
    assert_eq!(parse_key_pool_document(&serialize_key_pool_document(&document)), Some(document.clone()));
    assert_eq!(
        parse_key_pool_document(&serialize_key_pool_document(&empty_key_pool_document())),
        Some(empty_key_pool_document())
    );
    for raw in [
        "not json".to_owned(),
        r#"{"version":2,"strategy":"ordered","entries":[]}"#.to_owned(),
        r#"{"version":1,"strategy":"random","entries":[]}"#.to_owned(),
        r#"{"version":1,"strategy":"ordered","entries":[{"id":"primary","label":"x","addedAt":1},{"id":"primary","label":"x","addedAt":1}]}"#.to_owned(),
        r#"{"version":1,"strategy":"ordered","entries":[{"id":"../x","label":"x","addedAt":1}]}"#.to_owned(),
        {
            let entries: Vec<String> = (0..9).map(|i| format!(r#"{{"id":"k{i}","label":"x","addedAt":1}}"#)).collect();
            format!(r#"{{"version":1,"strategy":"ordered","entries":[{}]}}"#, entries.join(","))
        },
    ] {
        assert_eq!(parse_key_pool_document(&raw), None, "{}", &raw[..raw.len().min(60)]);
    }
}

/// ts: shared list helpers reorder exact permutations and format remaining cooldown
#[test]
fn shared_list_helpers_reorder_exact_permutations_and_format_remaining_cooldown() {
    let entries: Vec<String> = ["a", "b", "c"].iter().map(|id| (*id).to_owned()).collect();
    assert_eq!(move_entry(&entries, 2, -1), ["a", "c", "b"]);
    assert_eq!(move_entry(&entries, 0, -1), ["a", "b", "c"]);
    let reordered = reorder_entries(&entries, &["c".to_owned(), "a".to_owned(), "b".to_owned()], Clone::clone).unwrap();
    assert_eq!(reordered, ["c", "a", "b"]);
    assert!(reorder_entries(&entries, &["a".to_owned(), "b".to_owned()], Clone::clone).is_none());
    assert!(reorder_entries(&entries, &["a".to_owned(), "a".to_owned(), "b".to_owned()], Clone::clone).is_none());
    assert_eq!(format_cooldown(45_000, 0), "45s");
    assert_eq!(format_cooldown(12 * MINUTE, 0), "12m");
    assert_eq!(format_cooldown(185 * MINUTE, 0), "3h 5m");
    assert_eq!(normalize_label(Some("  Team\u{0} key  "), "Key 2"), "Team key");
    assert_eq!(normalize_label(Some("   "), "Key 2"), "Key 2");
    assert_eq!(normalize_label(Some(&"x".repeat(80)), "Key 2").chars().count(), 48);
    let _ = FakeTransport::reply(200, "{}");
}
