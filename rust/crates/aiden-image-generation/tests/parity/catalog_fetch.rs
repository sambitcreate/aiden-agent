//! port-of: main/services/image-generation/catalog-fetch.test.ts

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_image_generation::abort::{AbortController, AbortSignal, TimeoutSignal};
use aiden_image_generation::catalog_fetch::{
    CatalogFetchError, FalModelSummary, ReplicateReference, fetch_fal_image_models, fetch_open_router_image_models,
    fetch_replicate_image_models, pair_fal_models, parse_open_router_image_models, parse_replicate_collection,
    replicate_aspect_ratios, replicate_reference_field,
};
use aiden_image_generation::http::{FetchError, FetchRequest, FetchResponse, ImageFetch as _, NetImageFetch};
use aiden_image_generation::settings_store::normalize_image_generation_settings;
use aiden_image_generation::types::{
    ImageGenerationErrorCode, ImageModelAdapter, OpenRouterAdapter, ReplicateAdapter, ReplicateReferenceField,
    ReplicateReferenceMode,
};
use aiden_json::{Value, json};
use pretty_assertions::assert_eq;

use crate::support::{Answer, fake_fetch, json as reply, json_status};

fn open_router_fixture() -> Value {
    let modalities =
        |input: &[&str], output: &[&str]| json!({ "input_modalities": input, "output_modalities": output });
    json!({ "data": [
        {
            "id": "google/gemini-nano-banana-2.1",
            "name": "Google: Nano Banana 2.1",
            "architecture": modalities(&["image", "text"], &["image", "text"]).to_serde(),
        },
        {
            "id": "black-forest-labs/flux.2-pro",
            "name": "Black Forest Labs: FLUX.2 Pro",
            "architecture": modalities(&["text"], &["image"]).to_serde(),
        },
        { "id": "openrouter/auto", "name": "Auto", "architecture": modalities(&["text"], &["image"]).to_serde() },
        { "id": "openai/gpt-6", "name": "GPT-6", "architecture": modalities(&["text"], &["text"]).to_serde() },
        { "id": "no slash", "name": "Bad", "architecture": { "output_modalities": ["image"] } },
        { "id": "black-forest-labs/flux.2-pro", "name": "Duplicate", "architecture": { "output_modalities": ["image"] } },
    ] })
}

/// Nest a [`Value`] in `json!`.
trait ToSerde {
    fn to_serde(&self) -> aiden_json::__private::serde_json::Value;
}

impl ToSerde for Value {
    fn to_serde(&self) -> aiden_json::__private::serde_json::Value {
        self.into()
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, CatalogFetchError>) -> (ImageGenerationErrorCode, String) {
    let error = result.unwrap_err();
    (error.code, error.message)
}

/// ts: OpenRouter's list keeps image-output models with their reference support
#[test]
fn open_routers_list_keeps_image_output_models() {
    let models = parse_open_router_image_models(&open_router_fixture()).unwrap();
    let adapter = |text| ImageModelAdapter::Openrouter(OpenRouterAdapter { text_output: Some(text) });
    let listed: Vec<_> = models
        .iter()
        .map(|model| {
            let maker = model.maker.as_deref().unwrap();
            (model.id.as_str(), model.name.as_str(), model.accepts_reference_images, maker, model.adapter.clone())
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("google/gemini-nano-banana-2.1", "Nano Banana 2.1", true, "google", adapter(true)),
            ("black-forest-labs/flux.2-pro", "FLUX.2 Pro", false, "black-forest-labs", adapter(false)),
        ]
    );
    let (code, _) = code(parse_open_router_image_models(&json!({ "models": [] })));
    assert_eq!(code, ImageGenerationErrorCode::InvalidCatalog);
}

/// ts: the OpenRouter fetch uses the fixed URL, no credentials and no redirects
#[tokio::test]
async fn the_open_router_fetch_uses_the_fixed_url() {
    let fetch = fake_fetch(|_| reply(&open_router_fixture()));
    let models = fetch_open_router_image_models(fetch.as_ref(), &AbortSignal::never()).await.unwrap();
    assert_eq!(models.len(), 2);
    let requests = fetch.requests();
    assert_eq!(requests[0].line(), "GET https://openrouter.ai/api/v1/models?output_modalities=image");
    assert_eq!(requests[0].header("authorization"), None);

    // Refusing redirects belongs to the app's fetch, so a real one is answered with a redirect.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/models", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut head = [0; 4096];
        assert!(socket.read(&mut head).unwrap() > 0);
        let answer =
            "HTTP/1.1 302 Found\r\nlocation: https://evil.example/\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        socket.write_all(answer.as_bytes()).unwrap();
    });
    let error = NetImageFetch.fetch(FetchRequest::get(url, &AbortSignal::never())).await.unwrap_err();
    assert_eq!(error, FetchError::Network("unexpected redirect".to_owned()));
    server.join().unwrap();
}

/// ts: oversized, malformed and redirected catalogs fail with typed errors
#[tokio::test]
async fn oversized_malformed_and_redirected_catalogs_fail() {
    let never = AbortSignal::never();
    let declared = fake_fetch(|_| {
        let length = vec![("content-length".to_owned(), (5 * 1024 * 1024).to_string())];
        FetchResponse::from_bytes(200, length, b"{}".to_vec())
    });
    let (kind, message) = code(fetch_open_router_image_models(declared.as_ref(), &never).await);
    assert_eq!(kind, ImageGenerationErrorCode::InvalidCatalog);
    assert!(message.contains("oversized"));

    let streamed = fake_fetch(|_| {
        let body = format!("{{\"data\":[{}\"x\"]}}", "\"x\",".repeat(1_200_000));
        FetchResponse::from_bytes(200, Vec::new(), body.into_bytes())
    });
    assert!(code(fetch_open_router_image_models(streamed.as_ref(), &never).await).1.contains("oversized"));

    let malformed = fake_fetch(|_| FetchResponse::from_bytes(200, Vec::new(), b"<html>nope</html>".to_vec()));
    let (kind, _) = code(fetch_open_router_image_models(malformed.as_ref(), &never).await);
    assert_eq!(kind, ImageGenerationErrorCode::InvalidCatalog);

    let redirected = fake_fetch(|_| Answer::Fail);
    let (kind, _) = code(fetch_open_router_image_models(redirected.as_ref(), &never).await);
    assert_eq!(kind, ImageGenerationErrorCode::NetworkError);
}

fn query(url: &str, name: &str) -> String {
    let url = url::Url::parse(url).unwrap();
    url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// ts: fal pages are followed by cursor and capped, and edit siblings are paired
#[tokio::test]
async fn fal_pages_are_followed_and_edit_siblings_paired() {
    let fetch = fake_fetch(|request| {
        let page = (query(&request.url, "category"), query(&request.url, "cursor"));
        reply(&match (page.0.as_str(), page.1.as_str()) {
            ("text-to-image", "") => json!({
                "models": [
                    { "endpoint_id": "google/nano-banana-2.1", "metadata": { "display_name": "Nano Banana 2.1", "status": "active", "group": { "key": "nb21", "label": "Text to Image" } } },
                    { "endpoint_id": "fal-ai/flux/schnell", "metadata": { "display_name": "FLUX.1 [schnell]", "status": "active" } },
                ],
                "has_more": true,
                "next_cursor": "Mg",
            }),
            ("text-to-image", "Mg") => json!({
                "models": [
                    { "endpoint_id": "bytedance/seedream/v5/pro/text-to-image", "metadata": { "display_name": "Seedream 5 Pro", "status": "active" } },
                    { "endpoint_id": "retired/model", "metadata": { "display_name": "Old", "status": "deprecated" } },
                    { "endpoint_id": "../escape", "metadata": { "display_name": "Bad" } },
                ],
                "has_more": false,
                "next_cursor": null,
            }),
            ("image-to-image", "") => json!({
                "models": [
                    { "endpoint_id": "google/nano-banana-2.1/edit", "metadata": { "display_name": "Edit", "status": "active", "group": { "key": "nb21", "label": "Edit" } } },
                    { "endpoint_id": "bytedance/seedream/v5/pro/edit", "metadata": { "display_name": "Edit", "status": "active" } },
                ],
                "has_more": false,
            }),
            _ => json!({ "models": [] }),
        })
    });
    let models = fetch_fal_image_models(fetch.as_ref(), Some("fal-key-12345"), &AbortSignal::never()).await.unwrap();
    let paired: Vec<_> = models
        .iter()
        .map(|model| match &model.adapter {
            ImageModelAdapter::Fal(adapter) => (model.id.as_str(), adapter.edit_endpoint.as_deref()),
            _ => (model.id.as_str(), None),
        })
        .collect();
    assert_eq!(
        paired,
        [
            ("google/nano-banana-2.1", Some("google/nano-banana-2.1/edit")),
            ("fal-ai/flux/schnell", None),
            ("bytedance/seedream/v5/pro/text-to-image", Some("bytedance/seedream/v5/pro/edit")),
        ]
    );
    for request in fetch.requests() {
        assert!(request.url.starts_with("https://api.fal.ai/v1/models?"), "{}", request.url);
        assert_eq!(request.header("authorization"), Some("Key fal-key-12345"));
    }

    let page = AtomicUsize::new(0);
    let endless = fake_fetch(move |_| {
        let cursor = format!("c{}", page.fetch_add(1, Ordering::SeqCst));
        reply(&json!({ "models": [], "has_more": true, "next_cursor": cursor }))
    });
    fetch_fal_image_models(endless.as_ref(), None, &AbortSignal::never()).await.unwrap();
    assert_eq!(endless.count(), 10, "five pages per category");
    assert!(endless.requests().iter().all(|request| request.header("authorization").is_none()));
}

/// ts: fal group pairing stays inside one namespace
#[test]
fn fal_group_pairing_stays_inside_one_namespace() {
    let summary = |endpoint: &str, label: &str| FalModelSummary {
        endpoint: endpoint.to_owned(),
        name: "Painter".to_owned(),
        group: Some("shared".to_owned()),
        group_label: Some(label.to_owned()),
    };
    let text = [summary("acme/painter", "Text to Image")];
    assert!(!pair_fal_models(&text, &[summary("other/painter-edit", "Edit")])[0].accepts_reference_images);
    assert!(pair_fal_models(&text, &[summary("acme/painter-edit", "Edit")])[0].accepts_reference_images);
}

fn input_schema(properties: &Value, extra: &Value) -> Value {
    let mut schemas = json!({ "Input": { "properties": properties.to_serde() } });
    for (name, schema) in extra.as_object().unwrap().iter() {
        schemas.as_object_mut().unwrap().insert(name.clone(), schema.clone());
    }
    json!({ "components": { "schemas": schemas.to_serde() } })
}

/// ts: Replicate's reference field comes from the OpenAPI input schema
#[test]
fn replicates_reference_field_comes_from_the_input_schema() {
    use ReplicateReferenceField::{Image, ImageInput, InputImage};
    use ReplicateReferenceMode::{Array, Single};
    let read = |properties: Value, extra: Value| replicate_reference_field(Some(&input_schema(&properties, &extra)));
    let found = |field, mode, max| Some(ReplicateReference { field, mode, max });
    let none = || json!({});
    assert_eq!(
        read(json!({ "prompt": {}, "image_input": { "type": "array", "maxItems": 14 } }), none()),
        found(ImageInput, Array, 14)
    );
    assert_eq!(
        read(json!({ "prompt": {}, "input_image": { "type": "string" } }), none()),
        found(InputImage, Single, 1)
    );
    // The property's type decides the shape, not the field's name.
    assert_eq!(read(json!({ "prompt": {}, "image": { "type": "array" } }), none()), found(Image, Array, 4));
    assert_eq!(
        read(
            json!({ "image": { "allOf": [{ "$ref": "#/components/schemas/images" }] } }),
            json!({ "images": { "type": "array", "maxItems": 3 } })
        ),
        found(Image, Array, 3)
    );
    assert_eq!(read(json!({ "prompt": {}, "mask": { "type": "string" } }), none()), None);
    assert_eq!(replicate_reference_field(None), None);
}

/// ts: Replicate's aspect ratios are the schema enum's values Aiden can request
#[test]
fn replicates_aspect_ratios_are_the_schema_enums_values() {
    let read = |aspect: Value, extra: Value| {
        let schema = input_schema(&json!({ "prompt": {}, "aspect_ratio": aspect.to_serde() }), &extra);
        let ratios = replicate_aspect_ratios(Some(&schema))?;
        Some(ratios.into_iter().map(|ratio| ratio.as_str()).collect::<Vec<_>>())
    };
    let none = || json!({});
    let inline = json!({ "type": "string", "enum": ["21:9", "16:9", "1:1", "custom"] });
    assert_eq!(read(inline, none()), Some(vec!["1:1", "16:9"]));
    assert_eq!(
        read(
            json!({ "allOf": [{ "$ref": "#/components/schemas/aspect_ratio" }] }),
            json!({ "aspect_ratio": { "enum": ["9:16", "match_input_image"] } })
        ),
        Some(vec!["9:16"])
    );
    assert_eq!(read(json!({ "type": "string" }), none()), None, "free text is not a known set");
    assert_eq!(read(json!({ "enum": ["21:9", "custom"] }), none()), None);
    assert_eq!(read(json!({ "$ref": "#/components/schemas/missing" }), none()), None);
    assert_eq!(replicate_aspect_ratios(None), None);
}

/// ts: the Replicate collection needs a key and parses owner/name models
#[tokio::test]
async fn the_replicate_collection_needs_a_key() {
    let never = AbortSignal::never();
    let unauthenticated = fake_fetch(|_| reply(&json!({})));
    let (kind, _) = code(fetch_replicate_image_models(unauthenticated.as_ref(), None, &never).await);
    assert_eq!(kind, ImageGenerationErrorCode::KeyRequired);
    assert_eq!(unauthenticated.count(), 0);

    let fetch = fake_fetch(|_| {
        let schema = input_schema(&json!({ "input_images": { "type": "array", "maxItems": 8 } }), &json!({}));
        reply(&json!({ "models": [
            { "owner": "black-forest-labs", "name": "flux-2-pro", "latest_version": { "openapi_schema": schema.to_serde() } },
            { "owner": "ideogram-ai", "name": "ideogram-v4-turbo", "latest_version": null },
            { "owner": "bad owner", "name": "x" },
        ] }))
    });
    let models = fetch_replicate_image_models(fetch.as_ref(), Some("r8_key_value"), &never).await.unwrap();
    let requests = fetch.requests();
    assert_eq!(requests[0].url, "https://api.replicate.com/v1/collections/text-to-image");
    assert_eq!(requests[0].header("authorization"), Some("Bearer r8_key_value"));
    let listed: Vec<_> = models
        .iter()
        .map(|model| (model.id.as_str(), model.name.as_str(), model.maker.as_deref(), model.accepts_reference_images))
        .collect();
    assert_eq!(
        listed,
        [
            ("black-forest-labs/flux-2-pro", "Flux 2 Pro", Some("black-forest-labs"), true),
            ("ideogram-ai/ideogram-v4-turbo", "Ideogram V4 Turbo", Some("ideogram"), false),
        ]
    );

    let rejected = fake_fetch(|_| json_status(&json!({ "detail": "Unauthenticated" }), 401));
    let (kind, _) = code(fetch_replicate_image_models(rejected.as_ref(), Some("r8_key_value"), &never).await);
    assert_eq!(kind, ImageGenerationErrorCode::RejectedKey);
}

/// ts: Replicate collection entries keep the latest version and skip ids over the stored limit
#[test]
fn replicate_entries_keep_the_latest_version() {
    let version = "a".repeat(64);
    let models = parse_replicate_collection(&json!({ "models": [
        { "owner": "someone", "name": "community-art", "latest_version": { "id": version } },
        { "owner": "o".repeat(100), "name": "n".repeat(100), "latest_version": { "id": version } },
        { "owner": "someone", "name": "odd-version", "latest_version": { "id": "not a version!" } },
    ] }))
    .unwrap();
    let adapter = |version| ImageModelAdapter::Replicate(ReplicateAdapter { version, ..ReplicateAdapter::default() });
    let listed: Vec<_> = models.iter().map(|model| (model.id.as_str(), model.adapter.clone())).collect();
    assert_eq!(listed, [("someone/community-art", adapter(Some(version))), ("someone/odd-version", adapter(None)),]);
    // Every parsed entry is storable as a fetched list.
    let stored = aiden_json::to_value(&models).unwrap();
    let document = json!({ "version": 1, "fetched": { "replicate": { "fetchedAt": 1, "models": stored.to_serde() } } });
    assert!(normalize_image_generation_settings(&document).is_ok());
}

/// ts: a catalog fetch that runs past its deadline fails with a timed-out message
#[tokio::test]
async fn a_catalog_fetch_past_its_deadline_fails_as_timed_out() {
    let fetch = fake_fetch(|_| Answer::Hang);
    let deadline = TimeoutSignal::after(Duration::from_millis(20));
    let (kind, message) = code(fetch_open_router_image_models(fetch.as_ref(), deadline.signal()).await);
    assert_eq!(kind, ImageGenerationErrorCode::NetworkError);
    assert!(message.contains("took too long"));

    let controller = AbortController::new();
    let signal = controller.signal();
    let cancelled = fetch_open_router_image_models(fetch.as_ref(), &signal);
    let (cancelled, ()) = tokio::join!(cancelled, async { controller.abort() });
    assert!(code(cancelled).1.contains("cancelled"));
}
