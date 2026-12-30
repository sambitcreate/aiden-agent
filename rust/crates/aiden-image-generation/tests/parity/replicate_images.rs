//! port-of: main/services/image-generation/replicate-images.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_image_generation::abort::AbortController;
use aiden_image_generation::http::{FetchBody, FetchResponse};
use aiden_image_generation::models::{AssistantImages, ImageContent, ImagesApi as _, ImagesItem, ImagesOptions};
use aiden_image_generation::replicate_images::{REPLICATE_INLINE_REFERENCE_BYTES, ReplicateImagesApi};
use aiden_image_generation::types::{ReplicateAdapter, ReplicateReferenceField};
use aiden_json::json;
use aiden_pi_ai::StopReason;
use pretty_assertions::assert_eq;

use crate::support::{
    Answer, FakeFetch, RecordedRequest, TEXT_AND_IMAGE, adapter_deps, assert_stopped, bytes, context, empty,
    fake_fetch, image_model, json as reply, json_status, message, padded_png, png, png_content, png_uri,
    secret_fragment_in, straddling_pads, with_key,
};

const KEY: &str = "r8_secret_token_value";
const DELIVERY: &str = "https://replicate.delivery/xezq/abc/out.png";
const PREDICTIONS: &str = "https://api.replicate.com/v1/predictions";
const VERSION: &str = "5c7d5dc6dd8bf75c1acaa8565735e7986bc5b66206b55cca93cb72c9bf15ccaa";
const BANANA: &str = "google/nano-banana-2.1";
const KONTEXT: &str = "black-forest-labs/flux-kontext-max";
const SCHNELL: &str = "black-forest-labs/flux-schnell";

fn metadata(id: &str) -> Option<ReplicateAdapter> {
    let text = ReplicateAdapter::default();
    match id {
        BANANA => Some(ReplicateAdapter {
            reference_field: Some(ReplicateReferenceField::ImageInput),
            max_references: Some(3),
            ..text
        }),
        KONTEXT => Some(ReplicateAdapter { reference_field: Some(ReplicateReferenceField::InputImage), ..text }),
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
    let api = ReplicateImagesApi::new(adapter_deps(fetch), Arc::new(metadata));
    let model = image_model("replicate", id, "replicate-images", &TEXT_AND_IMAGE);
    api.generate_images(&model, &context(prompt, references), &options).await
}

fn large_reference() -> ImageContent {
    padded_png(9, REPLICATE_INLINE_REFERENCE_BYTES + 1024)
}

fn is_create(request: &RecordedRequest) -> bool {
    request.method == "POST" && request.url.ends_with("/predictions") && request.url.contains("/models/")
}

fn is_upload(request: &RecordedRequest) -> bool {
    request.url.ends_with("/v1/files")
}

/// ts: a prediction finished within Prefer: wait is downloaded once, without the key
#[tokio::test]
async fn a_finished_prediction_is_downloaded_once_without_the_key() {
    let fetch = fake_fetch(|request| {
        if is_create(request) {
            return json_status(&json!({ "id": "p1", "status": "succeeded", "output": DELIVERY }), 201);
        }
        if request.url == DELIVERY { bytes(png(3)) } else { empty(500) }
    });
    let result = generate(&fetch, BANANA, "a red fox", &[&png_content(7)], with_key(KEY)).await;

    assert_stopped(&result);
    assert_eq!(result.output, [ImagesItem::Image(png_content(3))]);
    let requests = fetch.requests();
    let [create, download] = requests.as_slice() else { panic!("{} requests", requests.len()) };
    assert_eq!(create.url, "https://api.replicate.com/v1/models/google/nano-banana-2.1/predictions");
    assert_eq!(create.header("authorization"), Some(format!("Bearer {KEY}").as_str()));
    assert_eq!(create.header("prefer"), Some("wait=60"));
    assert_eq!(create.json(), json!({ "input": { "prompt": "a red fox", "image_input": [png_uri(7)] } }));
    assert_eq!(download.url, DELIVERY);
    assert_eq!(download.header("authorization"), None);
}

/// ts: an unfinished prediction is polled until it succeeds
#[tokio::test]
async fn an_unfinished_prediction_is_polled_until_it_succeeds() {
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let outputs = ["https://replicate.delivery/a.png", "https://cdn.replicate.delivery/b.png"];
    let fetch = fake_fetch(move |request| {
        if is_create(request) {
            return reply(&json!({ "id": "p2", "status": "starting", "output": null }));
        }
        if request.url == format!("{PREDICTIONS}/p2") {
            return reply(&if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                json!({ "id": "p2", "status": "processing" })
            } else {
                json!({ "id": "p2", "status": "succeeded", "output": outputs })
            });
        }
        if outputs.contains(&request.url.as_str()) { bytes(png(1)) } else { empty(500) }
    });
    let result = generate(&fetch, SCHNELL, "a fox", &[], with_key(KEY)).await;

    assert_stopped(&result);
    assert_eq!(polls.load(Ordering::SeqCst), 2);
    assert_eq!(result.output.len(), 2);
    let authorization = format!("Bearer {KEY}");
    let requests = fetch.requests();
    let reads = requests.iter().filter(|request| request.method == "GET" && request.url.contains("/predictions/"));
    assert!(reads.into_iter().all(|request| request.header("authorization") == Some(authorization.as_str())));
}

/// ts: a failed prediction reports Replicate's reason
#[tokio::test]
async fn a_failed_prediction_reports_the_reason() {
    let fetch = fake_fetch(|request| {
        if !is_create(request) {
            return empty(500);
        }
        reply(&json!({ "id": "p3", "status": "failed", "error": "NSFW content detected" }))
    });
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(message(&result).contains("NSFW content detected"));
    assert_eq!(result.output, []);
}

/// ts: cancelling mid-poll cancels the prediction and reports aborted
#[tokio::test]
async fn cancelling_mid_poll_cancels_the_prediction() {
    let controller = AbortController::new();
    let stop = controller.clone();
    let fetch = fake_fetch(move |request| {
        if is_create(request) {
            return Answer::from(reply(&json!({ "id": "p4", "status": "processing" })));
        }
        if request.url.ends_with("/cancel") {
            return reply(&json!({ "id": "p4", "status": "canceled" })).into();
        }
        stop.abort();
        Answer::Fail
    });
    let options = ImagesOptions { signal: controller.signal(), ..with_key(KEY) };
    let result = generate(&fetch, SCHNELL, "x", &[], options).await;

    assert_eq!(result.stop_reason, StopReason::Aborted);
    let requests = fetch.requests();
    let cancel = requests.iter().find(|request| request.url.ends_with("/cancel")).unwrap();
    assert_eq!(cancel.line(), format!("POST {PREDICTIONS}/p4/cancel"));
    assert_eq!(cancel.header("authorization"), Some(format!("Bearer {KEY}").as_str()));
}

/// ts: output outside replicate.delivery is refused without fetching it
#[tokio::test]
async fn output_outside_replicate_delivery_is_refused() {
    for output in [
        "https://evil.example/out.png",
        "https://replicate.delivery.evil.example/out.png",
        "http://replicate.delivery/out.png",
    ] {
        let fetch = fake_fetch(move |request| {
            if is_create(request) {
                reply(&json!({ "id": "p5", "status": "succeeded", "output": [output] }))
            } else {
                bytes(png(1))
            }
        });
        let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
        assert_eq!(result.stop_reason, StopReason::Error, "{output}");
        assert!(message(&result).contains("unexpected address"));
        assert_eq!(fetch.count(), 1, "{output}");
    }
}

/// ts: references over 256 KB are uploaded, smaller ones are inlined
#[tokio::test]
async fn large_references_are_uploaded_and_small_ones_inlined() {
    let uploaded = "https://api.replicate.com/v1/files/f1";
    let fetch = fake_fetch(move |request| {
        if is_upload(request) {
            return json_status(&json!({ "id": "f1", "urls": { "get": uploaded } }), 201);
        }
        if is_create(request) {
            return reply(&json!({ "id": "p6", "status": "succeeded", "output": DELIVERY }));
        }
        bytes(png(2))
    });
    let large = large_reference();
    let result = generate(&fetch, BANANA, "blend", &[&png_content(7), &large], with_key(KEY)).await;

    assert_stopped(&result);
    let requests = fetch.requests();
    let upload = requests.iter().find(|request| is_upload(request)).unwrap();
    match &upload.body {
        FetchBody::File { field, content_type, bytes, .. } => {
            assert_eq!((*field, content_type.as_str()), ("content", "image/png"));
            assert_eq!(bytes.len(), REPLICATE_INLINE_REFERENCE_BYTES + 1024);
        }
        other => panic!("not a file upload: {other:?}"),
    }
    let create = requests.iter().find(|request| is_create(request)).unwrap().json();
    assert_eq!(create.get("input").unwrap().get("image_input"), Some(&json!([png_uri(7), uploaded])));
}

/// ts: an upload answered with a foreign file address is refused
#[tokio::test]
async fn an_upload_answered_with_a_foreign_address_is_refused() {
    let fetch = fake_fetch(|request| {
        if is_upload(request) { reply(&json!({ "urls": { "get": "https://evil.example/f1" } })) } else { empty(500) }
    });
    let result = generate(&fetch, BANANA, "x", &[&large_reference()], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(!fetch.requests().iter().any(|request| is_create(request)));
}

/// ts: a single-image field gets one string; extra or unsupported references fail before any request
#[tokio::test]
async fn a_single_image_field_gets_one_string() {
    let small = png_content(7);
    let single = fake_fetch(|request| {
        if is_create(request) {
            reply(&json!({ "id": "p7", "status": "succeeded", "output": DELIVERY }))
        } else {
            bytes(png(4))
        }
    });
    let ok = generate(&single, KONTEXT, "edit", &[&small], with_key(KEY)).await;
    assert_stopped(&ok);
    assert_eq!(single.requests()[0].json(), json!({ "input": { "prompt": "edit", "input_image": png_uri(7) } }));

    for (id, count, expected) in [
        (KONTEXT, 2, "accepts one reference image"),
        (BANANA, 4, "at most 3 reference images"),
        (SCHNELL, 1, "doesn't accept reference images"),
    ] {
        let fetch = fake_fetch(|_| empty(500));
        let result = generate(&fetch, id, "x", &vec![&small; count], with_key(KEY)).await;
        assert_eq!(result.stop_reason, StopReason::Error);
        assert!(message(&result).contains(expected), "{}", message(&result));
        assert_eq!(fetch.count(), 0);
    }
}

/// ts: errors never carry the key, even when Replicate echoes it
#[tokio::test]
async fn errors_never_carry_the_key() {
    for (status, detail) in
        [(401, format!("Invalid token {KEY}")), (422, format!("input rejected for {KEY}")), (500, KEY.to_owned())]
    {
        let fetch = fake_fetch(move |_| json_status(&json!({ "detail": detail }), status));
        let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
        assert_eq!(result.stop_reason, StopReason::Error);
        assert!(!message(&result).is_empty(), "status {status}");
        assert!(!message(&result).contains(KEY), "status {status}");
    }
    let rejected = fake_fetch(|_| json_status(&json!({ "detail": "Unauthenticated" }), 401));
    let result = generate(&rejected, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(message(&result), "The Replicate image key was rejected.");
}

/// ts: a key straddling the error-length cutoff leaks no fragment of itself
#[tokio::test]
async fn a_key_straddling_the_cutoff_leaks_no_fragment() {
    let key = "r8_Zq7Xk2Pv9Lm4Tw6Yb3Nc";
    assert_eq!(key.len(), 23);
    let large = large_reference();
    for source in ["HTTP 422", "failed prediction", "failed upload"] {
        for pad in straddling_pads(key.len()) {
            let detail = format!("{}{key} tail", "x".repeat(pad));
            let fetch = fake_fetch(move |request| match source {
                "failed prediction" if is_create(request) => {
                    reply(&json!({ "id": "f1", "status": "failed", "error": detail }))
                }
                "HTTP 422" => json_status(&json!({ "detail": detail }), 422),
                "failed upload" if is_upload(request) => json_status(&json!({ "detail": detail }), 422),
                _ => empty(500),
            });
            let references: &[&ImageContent] = if source == "failed upload" { &[&large] } else { &[] };
            let result = generate(&fetch, BANANA, "x", references, with_key(key)).await;
            assert_eq!(result.stop_reason, StopReason::Error, "{source} pad {pad}");
            assert!(message(&result).contains("xxxx"), "{source}: the detail is shown");
            assert_eq!(secret_fragment_in(message(&result), key), None, "{source} {pad}: {}", message(&result));
        }
    }
}

/// ts: a missing key fails without a request
#[tokio::test]
async fn a_missing_key_fails_without_a_request() {
    let fetch = fake_fetch(|_| empty(500));
    let result = generate(&fetch, SCHNELL, "x", &[], ImagesOptions::default()).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(message(&result).contains("Settings → Web & Media → Image Generation"));
    assert_eq!(fetch.count(), 0);
}

/// ts: a fetched community model runs by its pinned version
#[tokio::test]
async fn a_fetched_community_model_runs_by_its_pinned_version() {
    let fetch = fake_fetch(|request| {
        if request.method == "POST" && request.url == PREDICTIONS {
            return json_status(&json!({ "id": "v1", "status": "succeeded", "output": DELIVERY }), 201);
        }
        if request.url == DELIVERY { bytes(png(4)) } else { empty(404) }
    });
    let pinned = ReplicateImagesApi::new(
        adapter_deps(&fetch),
        Arc::new(|_| Some(ReplicateAdapter { version: Some(VERSION.to_owned()), ..ReplicateAdapter::default() })),
    );
    let model = image_model("replicate", "someone/community-art", "replicate-images", &TEXT_AND_IMAGE);
    let result = pinned.generate_images(&model, &context("a lighthouse", &[]), &with_key(KEY)).await;

    assert_stopped(&result);
    let requests = fetch.requests();
    assert_eq!(requests[0].url, PREDICTIONS);
    assert_eq!(requests[0].json(), json!({ "version": VERSION, "input": { "prompt": "a lighthouse" } }));
    assert!(!requests.iter().any(|request| request.url.contains("/models/")));
}

/// ts: a model without a version that 404s by name is retried once through its latest version
#[tokio::test]
async fn a_model_that_404s_by_name_runs_through_its_latest_version() {
    let path = "https://api.replicate.com/v1/models/someone/custom-art";
    let fetch = fake_fetch(move |request| {
        if is_create(request) {
            return json_status(&json!({ "detail": "not found" }), 404);
        }
        if request.method == "GET" && request.url == path {
            return reply(&json!({ "owner": "someone", "name": "custom-art", "latest_version": { "id": VERSION } }));
        }
        if request.method == "POST" && request.url == PREDICTIONS {
            return json_status(&json!({ "id": "v2", "status": "succeeded", "output": DELIVERY }), 201);
        }
        if request.url == DELIVERY { bytes(png(5)) } else { empty(500) }
    });
    let result = generate(&fetch, "someone/custom-art", "a barn", &[], with_key(KEY)).await;

    assert_stopped(&result);
    let requests = fetch.requests();
    let lines: Vec<String> = requests.iter().map(|request| request.line()).collect();
    assert_eq!(
        lines,
        [
            format!("POST {path}/predictions"),
            format!("GET {path}"),
            format!("POST {PREDICTIONS}"),
            format!("GET {DELIVERY}"),
        ]
    );
    assert_eq!(requests[2].json(), json!({ "version": VERSION, "input": { "prompt": "a barn" } }));
}

/// ts: a transient poll failure is retried and the prediction still completes
#[tokio::test]
async fn a_transient_poll_failure_is_retried() {
    let polls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&polls);
    let fetch = fake_fetch(move |request| {
        if is_create(request) {
            return reply(&json!({ "id": "t1", "status": "starting" }));
        }
        if request.url == format!("{PREDICTIONS}/t1") {
            return match counted.fetch_add(1, Ordering::SeqCst) {
                0 => json_status(&json!({ "detail": "upstream" }), 503),
                1 => FetchResponse::from_bytes(200, Vec::new(), b"<html>gateway</html>".to_vec()),
                _ => reply(&json!({ "id": "t1", "status": "succeeded", "output": DELIVERY })),
            };
        }
        if request.url == DELIVERY { bytes(png(6)) } else { empty(500) }
    });
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_stopped(&result);
    assert_eq!(polls.load(Ordering::SeqCst), 3);
    assert!(!fetch.requests().iter().any(|request| request.url.ends_with("/cancel")));
}

/// ts: a poll that keeps failing gives up, cancels the paid prediction and reports an error
#[tokio::test]
async fn a_poll_that_keeps_failing_gives_up_and_cancels() {
    let fetch = fake_fetch(|request| {
        if is_create(request) {
            return reply(&json!({ "id": "t2", "status": "processing" }));
        }
        if request.url.ends_with("/cancel") {
            return reply(&json!({ "id": "t2", "status": "canceled" }));
        }
        json_status(&json!({ "detail": "down" }), 502)
    });
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert!(message(&result).contains("Replicate had a problem (502)"));
    let cancels: Vec<String> =
        fetch.requests().iter().filter(|r| r.url.ends_with("/cancel")).map(|r| r.line()).collect();
    assert_eq!(cancels, [format!("POST {PREDICTIONS}/t2/cancel")]);
}

/// ts: a prediction Replicate aborted is reported as cancelled
#[tokio::test]
async fn a_prediction_replicate_aborted_is_reported_as_cancelled() {
    let fetch =
        fake_fetch(
            |request| {
                if is_create(request) { reply(&json!({ "id": "t3", "status": "aborted" })) } else { empty(500) }
            },
        );
    let result = generate(&fetch, SCHNELL, "x", &[], with_key(KEY)).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(message(&result), "Replicate cancelled this prediction.");
}

/// ts: the time-limit message names the limit that applied
#[tokio::test]
async fn the_time_limit_message_names_the_limit() {
    let fetch =
        fake_fetch(|request| if request.url.ends_with("/cancel") { Answer::from(empty(200)) } else { Answer::Hang });
    let options = ImagesOptions { timeout_ms: Some(30), ..with_key(KEY) };
    let result = generate(&fetch, SCHNELL, "x", &[], options).await;
    assert_eq!(result.stop_reason, StopReason::Error);
    assert_eq!(message(&result), "Replicate took longer than 1 second.");
}
