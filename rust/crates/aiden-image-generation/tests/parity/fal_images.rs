//! port-of: main/services/image-generation/fal-images.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_image_generation::abort::AbortController;
use aiden_image_generation::fal_images::{FAL_INLINE_REFERENCE_BYTES, FalImagesApi};
use aiden_image_generation::models::{AssistantImages, ImageContent, ImagesApi as _, ImagesItem, ImagesOptions};
use aiden_image_generation::types::{FalAdapter, FalReferenceField};
use aiden_json::{Value, json};
use aiden_pi_ai::StopReason;
use pretty_assertions::assert_eq;

use crate::support::{
    Answer, FakeFetch, TEXT_AND_IMAGE, adapter_deps, assert_stopped, bytes, context, empty, fake_fetch, image_model,
    json as reply, json_status, message, padded_png, png, png_content, png_uri, secret_fragment_in, straddling_pads,
    with_key,
};

const KEY: &str = "fal-key-1234:secret";
const SCHNELL: &str = "fal-ai/flux/schnell";
const BANANA: &str = "google/nano-banana-2.1";
const KONTEXT: &str = "fal-ai/flux-pro/kontext/max/text-to-image";

fn metadata(id: &str) -> Option<FalAdapter> {
    let text = FalAdapter { text_endpoint: id.to_owned(), ..FalAdapter::default() };
    match id {
        BANANA => Some(FalAdapter {
            edit_endpoint: Some("google/nano-banana-2.1/edit".to_owned()),
            reference_field: Some(FalReferenceField::ImageUrls),
            max_references: Some(4),
            ..text
        }),
        KONTEXT => Some(FalAdapter {
            edit_endpoint: Some("fal-ai/flux-pro/kontext/max".to_owned()),
            reference_field: Some(FalReferenceField::ImageUrl),
            ..text
        }),
        SCHNELL => Some(text),
        _ => None,
    }
}

async fn generate(
    fetch: &Arc<FakeFetch>,
    id: &str,
    prompt: &str,
    references: &[&ImageContent],
    options: ImagesOptions,
) -> AssistantImages {
    FalImagesApi::new(adapter_deps(fetch), Arc::new(metadata))
        .generate_images(&image_model("fal", id, "fal-images", &TEXT_AND_IMAGE), &context(prompt, references), &options)
        .await
}

fn queue(endpoint: &str, overrides: &[(&str, &str)]) -> Value {
    let app: Vec<&str> = endpoint.split('/').take(2).collect();
    let base = format!("https://queue.fal.run/{}/requests/r1", app.join("/"));
    let mut info = json!({
        "request_id": "r1",
        "status_url": format!("{base}/status"),
        "response_url": base,
        "cancel_url": format!("{base}/cancel"),
    });
    for (name, value) in overrides {
        info.as_object_mut().unwrap().insert(*name, (*value).into());
    }
    info
}

fn is(info: &Value, field: &str, url: &str) -> bool {
    info.get(field).and_then(Value::as_str) == Some(url)
}

fn scripted(endpoint: &str, result: Value, overrides: &[(&str, &str)]) -> Arc<FakeFetch> {
    let info = queue(endpoint, overrides);
    let polls = AtomicUsize::new(0);
    fake_fetch(move |request| {
        if request.method == "POST" {
            return reply(&info);
        }
        if is(&info, "status_url", &request.url) {
            let poll = polls.fetch_add(1, Ordering::SeqCst);
            let status = ["IN_QUEUE", "IN_PROGRESS"].get(poll).unwrap_or(&"COMPLETED");
            return reply(&json!({ "status": status }));
        }
        if is(&info, "response_url", &request.url) {
            return reply(&result);
        }
        if request.url.starts_with("https://v3.fal.media/") { bytes(png(2)) } else { empty(500) }
    })
}

/// ts: a queued text request is submitted, polled and read back
#[tokio::test]
async fn a_queued_text_request_is_submitted_polled_and_read_back() {
    let fetch = scripted(SCHNELL, json!({ "images": [{ "url": png_uri(1) }] }), &[]);
    let result = generate(&fetch, SCHNELL, "a lighthouse", &[], with_key(KEY)).await;

    assert_stopped(&result);
    assert_eq!(result.output, [ImagesItem::Image(png_content(1))]);
    let requests = fetch.requests();
    assert_eq!(requests[0].url, "https://queue.fal.run/fal-ai/flux/schnell");
    assert_eq!(requests[0].header("authorization"), Some(format!("Key {KEY}").as_str()));
    assert_eq!(requests[0].header("x-fal-store-io"), Some("0"));
    assert_eq!(requests[0].json(), json!({ "prompt": "a lighthouse", "num_images": 1, "sync_mode": true }));
    assert_eq!(requests.iter().filter(|request| request.url.ends_with("/status")).count(), 3);
}

/// ts: reference images switch to the edit endpoint and its field
#[tokio::test]
async fn reference_images_switch_to_the_edit_endpoint_and_its_field() {
    let reference = png_content(5);
    let many = scripted(BANANA, json!({ "images": [{ "url": "https://v3.fal.media/files/out.png" }] }), &[]);
    let result = generate(&many, BANANA, "restyle", &[&reference, &reference], with_key(KEY)).await;
    assert_stopped(&result);
    let requests = many.requests();
    assert_eq!(requests[0].url, "https://queue.fal.run/google/nano-banana-2.1/edit");
    assert_eq!(requests[0].json().get("image_urls"), Some(&json!([png_uri(5), png_uri(5)])));
    let download = requests.iter().find(|request| request.url.starts_with("https://v3.fal.media/")).unwrap();
    assert_eq!(download.header("authorization"), None);

    let single = scripted("fal-ai/flux-pro/kontext/max", json!({ "images": [{ "url": png_uri(3) }] }), &[]);
    let edited = generate(&single, KONTEXT, "edit", &[&reference], with_key(KEY)).await;
    assert_stopped(&edited);
    let requests = single.requests();
    assert_eq!(requests[0].url, "https://queue.fal.run/fal-ai/flux-pro/kontext/max");
    assert_eq!(requests[0].json().get("image_url"), Some(&json!(png_uri(5))));
}

/// ts: a text-only model refuses reference images before any request
#[tokio::test]
async fn a_text_only_model_refuses_reference_images_before_any_request() {
    let fetch = fake_fetch(|_| empty(500));
    let result = generate(&fetch, SCHNELL, "x", &[&png_content(5)], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(message(&result), "This model doesn't accept reference images.");
    assert_eq!(fetch.count(), 0);
}

/// ts: queue addresses outside https://queue.fal.run are never followed
#[tokio::test]
async fn queue_addresses_outside_the_fal_queue_are_never_followed() {
    let cancel = "PUT https://queue.fal.run/fal-ai/flux/requests/r1/cancel";
    let cases: [((&str, &str), &[&str]); 3] = [
        (("status_url", "https://evil.example/requests/r1/status"), &[cancel]),
        (("response_url", "http://queue.fal.run/fal-ai/flux/requests/r1"), &[cancel]),
        (("cancel_url", "https://queue.fal.run.evil.example/cancel"), &[]),
    ];
    for (replaced, follow_ups) in cases {
        let fetch = scripted(SCHNELL, json!({ "images": [] }), &[replaced]);
        let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
        assert_eq!(result.stop_reason, StopReason::Error);
        assert!(message(&result).contains("unexpected queue address"));
        // Nothing is polled; the only follow-up is cancelling the paid job at a valid address.
        let followed: Vec<String> = fetch.requests().iter().skip(1).map(|request| request.line()).collect();
        assert_eq!(followed, follow_ups, "{replaced:?}");
    }
}

/// ts: image URLs off fal.media are refused
#[tokio::test]
async fn image_urls_off_fal_media_are_refused() {
    let fetch = scripted(SCHNELL, json!({ "images": [{ "url": "https://evil.example/out.png" }] }), &[]);
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(message(&result).contains("unexpected address"));
    assert!(!fetch.requests().iter().any(|request| request.url.contains("evil.example")));
}

/// ts: cancelling while queued sends PUT cancel_url and reports aborted
#[tokio::test]
async fn cancelling_while_queued_sends_the_cancel_request() {
    let controller = AbortController::new();
    let info = queue(SCHNELL, &[]);
    let (answered, stop) = (info.clone(), controller.clone());
    let fetch = fake_fetch(move |request| match request.method {
        "POST" => Answer::from(reply(&answered)),
        "PUT" => reply(&json!({ "status": "CANCELLATION_REQUESTED" })).into(),
        _ => {
            stop.abort();
            Answer::Fail
        }
    });
    let options = ImagesOptions { signal: controller.signal(), ..with_key(KEY) };
    let result = generate(&fetch, SCHNELL, "x", &[], options).await;
    assert_eq!(result.stop_reason, StopReason::Aborted);
    let requests = fetch.requests();
    let cancel = requests.iter().find(|request| request.method == "PUT").unwrap();
    assert!(is(&info, "cancel_url", &cancel.url));
    assert_eq!(cancel.header("authorization"), Some(format!("Key {KEY}").as_str()));
}

/// ts: a rejected key maps to a friendly message without the key
#[tokio::test]
async fn a_rejected_key_maps_to_a_friendly_message() {
    let fetch = fake_fetch(|_| json_status(&json!({ "detail": format!("No user found for Key {KEY}") }), 401));
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(message(&result), "The fal image key was rejected.");

    let validation = fake_fetch(|_| json_status(&json!({ "detail": [{ "msg": format!("bad prompt {KEY}") }] }), 422));
    let rejected = generate(&validation, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(rejected.stop_reason, StopReason::Error);
    assert!(!message(&rejected).contains(KEY));
    assert!(message(&rejected).contains("bad prompt"));
}

/// ts: a key straddling the error-length cutoff leaks no fragment of itself
#[tokio::test]
async fn a_key_straddling_the_cutoff_leaks_no_fragment() {
    let key = "fal_Zq7Xk2Pv9Lm4Tw6Yb3N";
    assert_eq!(key.len(), 23);
    for result_failure in [false, true] {
        for pad in straddling_pads(key.len()) {
            let detail = format!("{}{key} tail", "x".repeat(pad));
            let info = queue(SCHNELL, &[]);
            let fetch = fake_fetch(move |request| {
                if !result_failure {
                    return json_status(&json!({ "detail": [{ "msg": detail }] }), 422);
                }
                if request.method == "POST" {
                    return reply(&info);
                }
                if is(&info, "status_url", &request.url) {
                    return reply(&json!({ "status": "COMPLETED" }));
                }
                json_status(&json!({ "detail": detail }), 422)
            });
            let result = generate(&fetch, SCHNELL, "x", &[], with_key(key)).await;
            assert_eq!(result.stop_reason, StopReason::Error, "{result_failure} pad {pad}");
            assert!(message(&result).contains("xxxx"), "the detail is shown");
            assert_eq!(secret_fragment_in(message(&result), key), None, "pad {pad}: {}", message(&result));
        }
    }
}

/// ts: references over fal's inline budget fail clearly before anything is sent
#[tokio::test]
async fn references_over_the_inline_budget_fail_before_anything_is_sent() {
    let fetch = fake_fetch(|_| empty(500));
    let big = padded_png(3, FAL_INLINE_REFERENCE_BYTES / 2 + 1024);
    let result = generate(&fetch, BANANA, "x", &[&big, &big], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(message(&result), "These reference images are too large for fal; use smaller images.");
    assert_eq!(fetch.count(), 0);
}

/// ts: a transient status failure is retried and the request still completes
#[tokio::test]
async fn a_transient_status_failure_is_retried() {
    let info = queue(SCHNELL, &[]);
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let fetch = fake_fetch(move |request| {
        if request.method == "POST" {
            return Answer::from(reply(&info));
        }
        if is(&info, "status_url", &request.url) {
            return match counted.fetch_add(1, Ordering::SeqCst) {
                0 => json_status(&json!({ "detail": "busy" }), 429).into(),
                1 => Answer::Fail,
                _ => reply(&json!({ "status": "COMPLETED" })).into(),
            };
        }
        if is(&info, "response_url", &request.url) {
            return reply(&json!({ "images": [{ "url": png_uri(1) }] })).into();
        }
        empty(500).into()
    });
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_stopped(&result);
    assert_eq!(polls.load(Ordering::SeqCst), 3);
    assert!(!fetch.requests().iter().any(|request| request.method == "PUT"));
}

/// ts: a status poll that keeps failing gives up, cancels the queued request and reports an error
#[tokio::test]
async fn a_status_poll_that_keeps_failing_gives_up_and_cancels() {
    let info = queue(SCHNELL, &[]);
    let answered = info.clone();
    let fetch = fake_fetch(move |request| match request.method {
        "POST" => reply(&answered),
        "PUT" => reply(&json!({ "status": "CANCELLATION_REQUESTED" })),
        _ => json_status(&json!({ "detail": "maintenance" }), 503),
    });
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(message(&result).contains("fal had a problem (503)"));
    let requests = fetch.requests();
    let cancels: Vec<_> = requests.iter().filter(|request| request.method == "PUT").collect();
    assert_eq!(cancels.len(), 1);
    assert!(is(&info, "cancel_url", &cancels[0].url));
}
