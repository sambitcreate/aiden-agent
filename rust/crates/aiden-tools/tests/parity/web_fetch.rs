//! port-of: main/services/web-fetch.test.ts
//!
//! Extraction runs against an in-process fake of the Clairic endpoint; nothing leaves the machine.

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_tools::seam::{ReplayPolicy, ToolCall, ToolSpec};
use aiden_tools::web::{
    FetchPage, WEB_FETCH_MAX_TEXT_CHARS, WebExtractSettings, WebFetchSettings, active_web_extract, web_fetch_tool,
    web_fetch_tool_for_generation,
};
use aiden_tools::web_extract::parse_web_extract_recap;
use aiden_web::extract_model::{ExtractFetch, ExtractHttpResponse};
use aiden_web::search::key_pool::{KeyPool, KeyPoolStrategy, KeyPoolTracker, PooledKey};
use aiden_web::transport::{WebFetchError, WebFetchErrorKind, WebFetchResult};

const PAGE_HTML: &str = "<html><head><title>Acme Pricing</title></head><body>
  <h1>Pricing</h1><p>Pro is $20 per month, billed monthly.</p><p>Team is $1,299 per year.</p>
</body></html>";

struct Harness {
    fetched: Arc<Mutex<Vec<String>>>,
    fetch: FetchPage,
}

fn harness(media_type: &str, body: &str) -> Harness {
    let fetched: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&fetched);
    let (media_type, body) = (media_type.to_owned(), body.to_owned());
    let fetch: FetchPage = Arc::new(move |url, _signal| {
        log.lock().unwrap().push(url.as_str().to_owned());
        Ok(WebFetchResult {
            url: url.as_str().to_owned(),
            status: 200,
            media_type: media_type.clone(),
            body: body.clone(),
            truncated: false,
        })
    });
    Harness { fetched, fetch }
}

fn page() -> Harness {
    harness("text/html", PAGE_HTML)
}

/// ts: web_fetch is offered only while Web Search and page reading are both on
#[test]
fn web_fetch_is_offered_only_while_web_search_and_page_reading_are_both_on() {
    assert!(web_fetch_tool(WebFetchSettings::default(), false, page().fetch).is_none());
    assert!(web_fetch_tool(WebFetchSettings { enabled: false }, true, page().fetch).is_none());
    let tool = web_fetch_tool(WebFetchSettings::default(), true, page().fetch).expect("web_fetch is offered");
    assert_eq!(tool.name, "web_fetch");
    // Scripts may call it; it is never replayed after a crash.
    assert!(tool.codemode);
    assert_eq!(tool.replay, Some(ReplayPolicy::Never));
}

/// ts: read mode returns the page as text, with typed structured content for scripts
#[test]
fn read_mode_returns_the_page_as_text_with_typed_structured_content_for_scripts() {
    let h = page();
    let tool = web_fetch_tool(WebFetchSettings::default(), true, Arc::clone(&h.fetch)).unwrap();
    let result = tool.call(&ToolCall::new("call-1", json!({"url": "acme.example/pricing"})), None).unwrap();
    assert_eq!(h.fetched.lock().unwrap()[0], "https://acme.example/pricing");
    assert_eq!(
        result.first_text().unwrap(),
        "Acme Pricing\nhttps://acme.example/pricing\n\n# Pricing\nPro is $20 per month, billed monthly.\nTeam is $1,299 per year."
    );
    assert_eq!(
        result.structured_content,
        Some(json!({
            "url": "https://acme.example/pricing",
            "title": "Acme Pricing",
            "mode": "read",
            "text": "# Pricing\nPro is $20 per month, billed monthly.\nTeam is $1,299 per year.",
            "truncated": false,
        }))
    );
    assert_eq!(result.details, Value::Null);

    let long = harness("text/plain", &"y".repeat(WEB_FETCH_MAX_TEXT_CHARS + 10));
    let tool = web_fetch_tool(WebFetchSettings::default(), true, long.fetch).unwrap();
    let cut = tool.call(&ToolCall::new("call-2", json!({"url": "https://acme.example/big.txt"})), None).unwrap();
    let structured = cut.structured_content.as_ref().unwrap().as_object().unwrap();
    assert_eq!(structured.get("text").and_then(Value::as_str).unwrap().len(), WEB_FETCH_MAX_TEXT_CHARS);
    assert_eq!(structured.get("truncated").and_then(Value::as_bool), Some(true));
    assert!(cut.first_text().unwrap().ends_with("[Page cut at 40,000 characters.]"));
}

/// ts: bad requests fail before anything is fetched
#[test]
fn bad_requests_fail_before_anything_is_fetched() {
    let on = ExtractHarness::new(Options { settings: extract_on(), ..Options::default() });
    let tool = on.tool();
    let error = tool
        .call(&ToolCall::new("call-1", json!({"url": "https://acme.example", "fields": {"a": "money"}})), None)
        .unwrap_err();
    assert!(error.message.contains("unknown type"), "{}", error.message);
    let error = tool
        .call(
            &ToolCall::new("call-2", json!({"url": "https://acme.example", "mode": "read", "fields": {"a": "text"}})),
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("only with mode \"extract\""), "{}", error.message);
    let error =
        tool.call(&ToolCall::new("call-3", json!({"url": "ftp://acme.example", "mode": "read"})), None).unwrap_err();
    assert_eq!(error.message, WebFetchError::new(WebFetchErrorKind::InvalidUrl).to_string());
    assert_eq!(on.fetched.lock().unwrap().len(), 0);
    assert_eq!(on.extract_requests.lock().unwrap().len(), 0);

    let off = page();
    let tool = web_fetch_tool(WebFetchSettings::default(), true, Arc::clone(&off.fetch)).unwrap();
    let error = tool
        .call(
            &ToolCall::new(
                "call-1",
                json!({"url": "https://acme.example", "mode": "extract", "fields": {"a": "text"}}),
            ),
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("Extract mode is off"), "{}", error.message);
    let error = tool
        .call(
            &ToolCall::new("call-2", json!({"url": "https://acme.example", "mode": "read", "fields": {"a": "text"}})),
            None,
        )
        .unwrap_err();
    assert!(error.message.contains("only with mode \"extract\""), "{}", error.message);
    let error =
        tool.call(&ToolCall::new("call-3", json!({"url": "ftp://acme.example", "mode": "read"})), None).unwrap_err();
    assert_eq!(error.message, WebFetchError::new(WebFetchErrorKind::InvalidUrl).to_string());
    assert_eq!(off.fetched.lock().unwrap().len(), 0);
}

// ── Extract mode ─────────────────────────────────────────────────────────

const ACCOUNT_ID: &str = "0123456789abcdef0123456789abcdef";

fn extract_on() -> WebExtractSettings {
    WebExtractSettings { enabled: true, account_id: Some(ACCOUNT_ID.to_owned()) }
}

type Clairic = Arc<dyn Fn(&str) -> (u16, Option<Value>) + Send + Sync>;

struct Options {
    settings: WebExtractSettings,
    keys: Vec<&'static str>,
    page: Option<(&'static str, String)>,
    clairic: Clairic,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            settings: WebExtractSettings::default(),
            keys: vec!["key-a"],
            page: None,
            clairic: Arc::new(|_| (200, Some(json!({"success": true, "result": {"answers": {}}})))),
        }
    }
}

struct ExtractRequest {
    url: String,
    key: String,
    body: Value,
}

struct ExtractHarness {
    fetched: Arc<Mutex<Vec<String>>>,
    extract_requests: Arc<Mutex<Vec<ExtractRequest>>>,
    settings: WebExtractSettings,
    pool: KeyPool,
    tracker: Arc<KeyPoolTracker>,
    fetch: FetchPage,
    extract_fetch: ExtractFetch,
}

impl ExtractHarness {
    fn new(options: Options) -> Self {
        let (media_type, body) = options.page.unwrap_or(("text/html", PAGE_HTML.to_owned()));
        let Harness { fetched, fetch } = harness(media_type, &body);
        let extract_requests: Arc<Mutex<Vec<ExtractRequest>>> = Arc::default();
        let log = Arc::clone(&extract_requests);
        let clairic = options.clairic;
        let extract_fetch: ExtractFetch = Arc::new(move |request| {
            let key = request.authorization.strip_prefix("Bearer ").unwrap_or(&request.authorization).to_owned();
            let body = aiden_json::parse(&request.body).expect("request body is JSON");
            log.lock().unwrap().push(ExtractRequest { url: request.url.clone(), key: key.clone(), body });
            let (status, answer) = clairic(&key);
            Ok(ExtractHttpResponse {
                status,
                body: answer.map(|answer| aiden_json::to_string(&answer).into_bytes()).unwrap_or_default(),
            })
        });
        let pool = KeyPool {
            strategy: KeyPoolStrategy::Ordered,
            keys: options
                .keys
                .iter()
                .enumerate()
                .map(|(index, key)| PooledKey { id: format!("k{index}"), key: (*key).to_owned() })
                .collect(),
        };
        let clock = aiden_core::SystemClock::new();
        let now = Arc::new(move || aiden_core::Clock::now_ms(&clock));
        Self {
            fetched,
            extract_requests,
            settings: options.settings,
            pool,
            tracker: Arc::new(KeyPoolTracker::new(now)),
            fetch,
            extract_fetch,
        }
    }

    /// One generation's tool, built as `toolForGeneration` builds it.
    fn tool(&self) -> ToolSpec {
        let extract = active_web_extract(
            &self.settings,
            Some(self.pool.clone()),
            Arc::clone(&self.tracker),
            Arc::clone(&self.extract_fetch),
            Arc::new(|| "2026-10-26".to_owned()),
        );
        web_fetch_tool_for_generation(WebFetchSettings::default(), true, Arc::clone(&self.fetch), extract)
            .expect("web_fetch is offered")
    }
}

fn properties(tool: &ToolSpec) -> Vec<String> {
    tool.parameters.as_object().unwrap().get("properties").unwrap().as_object().unwrap().keys().cloned().collect()
}

fn answers(answers: Value) -> Clairic {
    Arc::new(move |_| (200, Some(json!({"success": true, "result": {"answers": answers.clone()}}))))
}

fn structured_fields(result: &aiden_tools::seam::ToolResult) -> aiden_json::Object {
    let structured = result.structured_content.as_ref().unwrap().as_object().unwrap();
    assert_eq!(structured.get("mode").and_then(Value::as_str), Some("extract"));
    structured.get("fields").and_then(Value::as_object).expect("fields").clone()
}

/// ts: extract options appear only while extract mode is on and set up
#[test]
fn extract_options_appear_only_while_extract_mode_is_on_and_set_up() {
    // Off by default, and on without a model is still off.
    for h in [
        ExtractHarness::new(Options::default()),
        ExtractHarness::new(Options {
            settings: WebExtractSettings { account_id: None, ..extract_on() },
            ..Options::default()
        }),
        ExtractHarness::new(Options { settings: extract_on(), keys: vec![], ..Options::default() }),
        ExtractHarness::new(Options {
            settings: WebExtractSettings { enabled: false, ..extract_on() },
            ..Options::default()
        }),
    ] {
        let tool = h.tool();
        assert_eq!(properties(&tool), ["url"]);
        assert!(!tool.description.contains("extract"), "{}", tool.description);
    }
    let tool = ExtractHarness::new(Options { settings: extract_on(), ..Options::default() }).tool();
    assert_eq!(properties(&tool), ["url", "mode", "fields"]);
    assert!(tool.description.contains("only specific facts"), "{}", tool.description);
}

/// ts: extract mode returns typed values with source lines, and the transcript recap
#[test]
fn extract_mode_returns_typed_values_with_source_lines_and_the_transcript_recap() {
    let h = ExtractHarness::new(Options {
        settings: extract_on(),
        clairic: answers(json!({
            "pro_monthly": {"value": 20, "confidence": 0.97},
            "team_yearly": {"value": 1399, "confidence": 0.92},
            "enterprise": {"value": null, "confidence": 0.88},
        })),
        ..Options::default()
    });
    let result = h
        .tool()
        .call(
            &ToolCall::new(
                "call-1",
                json!({
                    "url": "https://acme.example/pricing",
                    "mode": "extract",
                    "fields": {"pro_monthly": "number: Pro plan monthly price", "team_yearly": "number", "enterprise": "number"},
                }),
            ),
            None,
        )
        .unwrap();
    let requests = h.extract_requests.lock().unwrap();
    let request = &requests[0];
    assert_eq!(
        request.url,
        format!("https://api.cloudflare.com/client/v4/accounts/{ACCOUNT_ID}/ai/run/@cf/cloudflare/clairic")
    );
    assert_eq!(request.key, "key-a");
    let body = request.body.as_object().unwrap();
    assert_eq!(body.get("reference_date").and_then(Value::as_str), Some("2026-10-26"));
    assert_eq!(
        body.get("state").and_then(Value::as_str),
        Some("# Pricing\nPro is $20 per month, billed monthly.\nTeam is $1,299 per year.")
    );
    assert_eq!(
        body.get("fields"),
        Some(&json!({
            "pro_monthly": {"type": "number", "instructions": "Pro plan monthly price"},
            "team_yearly": {"type": "number"},
            "enterprise": {"type": "number"},
        }))
    );
    assert_eq!(
        result.structured_content,
        Some(json!({
            "url": "https://acme.example/pricing",
            "title": "Acme Pricing",
            "mode": "extract",
            "cut": false,
            "fields": {
                "pro_monthly": {"status": "extracted", "value": 20, "confidence": 0.97, "sourceLine": "Pro is $20 per month, billed monthly."},
                // Confident, but 1,399 is not on the page.
                "team_yearly": {"status": "uncertain", "guess": 1399, "confidence": 0.92, "notFound": true},
                "enterprise": {"status": "null", "value": null},
            },
        }))
    );
    assert_eq!(parse_web_extract_recap(&result.details).as_ref(), Some(&result.details));
    assert_eq!(
        result.details,
        json!({
            "version": 1,
            "host": "acme.example",
            "cut": false,
            "fields": [
                {"name": "pro_monthly", "status": "extracted", "value": "20", "confidence": 0.97, "sourceLine": "Pro is $20 per month, billed monthly."},
                {"name": "team_yearly", "status": "uncertain", "value": "1399", "confidence": 0.92, "notFound": true},
                {"name": "enterprise", "status": "null"},
            ],
        })
    );
    // The model reads three short lines instead of the page.
    let text = result.first_text().unwrap();
    assert!(!text.contains("Team is $1,299 per year"), "{text}");
    assert!(
        text.lines().any(|line| line == "pro_monthly: 20 (0.97) from \"Pro is $20 per month, billed monthly.\""),
        "{text}"
    );
}

/// ts: extraction checks reach structured output, model text and the bounded phone recap
#[test]
fn extraction_checks_reach_structured_output_model_text_and_the_bounded_phone_recap() {
    let long = format!("{} {}", "a".repeat(100), "b".repeat(100));
    for (media_type, body) in [
        (
            "text/html",
            format!("<p>Seats: 1.3k</p><p>Old: 1.2k</p><p>Price: $1.20</p><p>Ship: New<br>York</p><p>{long}</p>"),
        ),
        ("text/plain", format!("Seats: 1.3k\r\nOld: 1.2k\r\nPrice: $1.20\r\nShip: New\r\nYork\r\n{long}")),
    ] {
        let h = ExtractHarness::new(Options {
            settings: extract_on(),
            page: Some((media_type, body)),
            clairic: answers(json!({
                "unsupported": {"value": 1.3, "confidence": 0.99},
                "price": {"value": 1.2, "confidence": 0.99},
                "destination": {"value": "New York", "confidence": 0.99},
                "oversized": {"value": long.as_str(), "confidence": 0.99},
            })),
            ..Options::default()
        });
        let result = h
            .tool()
            .call(
                &ToolCall::new(
                    "call-1",
                    json!({
                        "url": "https://acme.example", "mode": "extract",
                        "fields": {"unsupported": "number", "price": "number", "destination": "text", "oversized": "text"},
                    }),
                ),
                None,
            )
            .unwrap();
        let fields = structured_fields(&result);
        assert_eq!(
            fields.get("unsupported"),
            Some(&json!({"status": "uncertain", "guess": 1.3, "confidence": 0.99, "notFound": true}))
        );
        assert_eq!(
            fields.get("price"),
            Some(&json!({"status": "extracted", "value": 1.2, "confidence": 0.99, "sourceLine": "Price: $1.20"}))
        );
        assert_eq!(
            fields.get("destination"),
            Some(
                &json!({"status": "extracted", "value": "New York", "confidence": 0.99, "sourceLine": "Ship: New York"})
            )
        );
        assert_eq!(
            fields.get("oversized"),
            Some(&json!({"status": "uncertain", "guess": long.as_str(), "confidence": 0.99}))
        );
        let wire = aiden_json::parse(&aiden_json::to_string(&result.details)).unwrap();
        let recap = parse_web_extract_recap(&wire).expect("the result remains a valid persisted and Remote recap");
        let recap_fields = recap.as_object().unwrap().get("fields").and_then(Value::as_array).unwrap();
        let named = |name: &str| {
            recap_fields
                .iter()
                .find(|field| field.as_object().unwrap().get("name").and_then(Value::as_str) == Some(name))
                .cloned()
        };
        assert_eq!(
            named("destination"),
            Some(
                json!({"name": "destination", "status": "extracted", "value": "New York", "confidence": 0.99, "sourceLine": "Ship: New York"})
            )
        );
        assert_eq!(
            named("oversized").unwrap().as_object().unwrap().get("status").and_then(Value::as_str),
            Some("uncertain")
        );
        let text = result.first_text().unwrap();
        assert!(text.contains("destination: New York (0.99) from \"Ship: New York\""), "{text}");
        assert!(text.contains("unsupported: uncertain"), "{text}");
        assert!(text.contains("oversized: uncertain"), "{text}");
    }
}

/// ts: Unicode citation limits agree through extraction, structured output and the wire recap
#[test]
fn unicode_citation_limits_agree_through_extraction_structured_output_and_the_wire_recap() {
    for (count, status) in [(101, "extracted"), (200, "extracted"), (201, "uncertain")] {
        let value = "😀".repeat(count);
        let h = ExtractHarness::new(Options {
            settings: extract_on(),
            page: Some(("text/plain", value.clone())),
            clairic: answers(json!({"symbols": {"value": value.as_str(), "confidence": 0.99}})),
            ..Options::default()
        });
        let result = h
            .tool()
            .call(
                &ToolCall::new(
                    "unicode",
                    json!({"url": "https://acme.example", "mode": "extract", "fields": {"symbols": "text"}}),
                ),
                None,
            )
            .unwrap();
        let fields = structured_fields(&result);
        let expected = if status == "extracted" {
            json!({"status": status, "value": value.as_str(), "confidence": 0.99, "sourceLine": value.as_str()})
        } else {
            json!({"status": status, "guess": value.as_str(), "confidence": 0.99})
        };
        assert_eq!(fields.get("symbols"), Some(&expected), "{count}");
        let wire = aiden_json::parse(&aiden_json::to_string(&result.details)).unwrap();
        let recap = parse_web_extract_recap(&wire).expect("recap");
        let field =
            recap.as_object().unwrap().get("fields").and_then(Value::as_array).unwrap()[0].as_object().unwrap().clone();
        assert_eq!(field.get("status").and_then(Value::as_str), Some(status), "{count}");
        assert_eq!(
            field.get("sourceLine").and_then(Value::as_str),
            (status == "extracted").then_some(value.as_str()),
            "{count}"
        );
    }
}

/// ts: a rejected or rate-limited key cools down and the next key is tried
#[test]
fn a_rejected_or_rate_limited_key_cools_down_and_the_next_key_is_tried() {
    let h = ExtractHarness::new(Options {
        settings: extract_on(),
        keys: vec!["bad", "limited", "good"],
        clairic: Arc::new(|key| match key {
            "bad" => (401, None),
            "limited" => (429, None),
            _ => (
                200,
                Some(json!({"success": true, "result": {"answers": {"price": {"value": 20, "confidence": 0.9}}}})),
            ),
        }),
        ..Options::default()
    });
    let call = |id: &str| {
        h.tool()
            .call(&ToolCall::new(id, json!({"url": "https://acme.example", "fields": {"price": "number"}})), None)
            .unwrap()
    };
    let result = call("call-1");
    let keys =
        |from: usize| h.extract_requests.lock().unwrap()[from..].iter().map(|r| r.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(0), ["bad", "limited", "good"]);
    assert_eq!(
        structured_fields(&result)
            .get("price")
            .and_then(Value::as_object)
            .unwrap()
            .get("status")
            .and_then(Value::as_str),
        Some("extracted")
    );
    // The next call skips the cooled-down keys.
    call("call-2");
    assert_eq!(keys(3), ["good"]);
}

/// ts: when extraction fails the page text still comes back, with the reason
#[test]
fn when_extraction_fails_the_page_text_still_comes_back_with_the_reason() {
    let h = ExtractHarness::new(Options {
        settings: extract_on(),
        keys: vec!["bad"],
        clairic: Arc::new(|_| (403, None)),
        ..Options::default()
    });
    let result = h
        .tool()
        .call(&ToolCall::new("call-1", json!({"url": "https://acme.example", "fields": {"price": "number"}})), None)
        .unwrap();
    let structured = result.structured_content.as_ref().unwrap().as_object().unwrap();
    assert_eq!(structured.get("mode").and_then(Value::as_str), Some("extract"));
    assert!(structured.get("error").and_then(Value::as_str).unwrap().contains("rejected every saved key"));
    assert!(structured.get("text").and_then(Value::as_str).unwrap().contains("Pro is $20 per month"));
    assert_eq!(
        result.details,
        json!({"version": 1, "host": "acme.example", "cut": false, "error": "auth", "fields": []})
    );
}
