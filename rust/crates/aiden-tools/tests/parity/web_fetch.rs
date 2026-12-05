//! port-of: main/services/web-fetch.test.ts
//!
//! Read mode only; extract mode (a paid extraction model) is v0.2.

use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_tools::seam::{ReplayPolicy, ToolCall};
use aiden_tools::web::{FetchPage, WEB_FETCH_MAX_TEXT_CHARS, WebFetchSettings, web_fetch_tool};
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
    // The extract-on cases (unknown field types) are v0.2 with extract mode.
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
