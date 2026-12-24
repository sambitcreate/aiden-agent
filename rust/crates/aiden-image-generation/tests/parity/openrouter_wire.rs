//! Rust-only: the OpenRouter image request on the wire, through the E2E loopback redirect
//! (`tests/e2e/electron-test-bootstrap.cjs`, `tests/e2e/fake-openrouter.ts`).

use std::sync::Arc;

use aiden_core::{EnvSnapshot, SystemClock};
use aiden_image_generation::credential_view::CredentialStore;
use aiden_image_generation::http::{NetImageFetch, OPENROUTER_REDIRECT_VAR, loopback_origin};
use aiden_image_generation::models::{ImagesItem, ImagesOptions};
use aiden_image_generation::runtime::{
    ImageGenerationRuntime, ImageGenerationRuntimeDeps, ImageModels as _, bundled_open_router_image_models,
};
use aiden_image_generation::settings_store::FileImageGenerationSettingsStore;
use aiden_json::json;
use aiden_testkit::TempRoot;
use aiden_testkit::net::{FakeHttp, Response};
use pretty_assertions::assert_eq;

use crate::support::{MemoryCredentialStore, assert_stopped, context, fake_fetch, json_status, png_content, png_uri};

const GEMINI: &str = "google/gemini-3.1-flash-image";
const KEY_VAR: &str = "AIDEN_IMAGE_OPENROUTER_API_KEY";

fn deps(root: &TempRoot, env: &[(&str, &str)]) -> ImageGenerationRuntimeDeps {
    ImageGenerationRuntimeDeps {
        credentials: MemoryCredentialStore::new([("openrouter", "sk-or-chat-only-key")]) as Arc<dyn CredentialStore>,
        settings: Arc::new(FileImageGenerationSettingsStore::new(root.path())),
        open_router_models: Arc::new(bundled_open_router_image_models),
        env: EnvSnapshot::from_pairs(env.iter().copied()),
        fetch: NetImageFetch::shared(),
        clock: Arc::new(SystemClock::default()),
        poll_interval_ms: None,
        catalog_fetch_timeout: None,
        catalog_fetch_cooldown: None,
        on_warning: Arc::new(|_| {}),
    }
}

/// The bundled model, the dedicated key and the bundled price, over a real socket.
#[tokio::test]
async fn a_redirected_request_reaches_the_loopback_fake_with_the_image_key_and_is_priced() {
    let root = TempRoot::new();
    let server = FakeHttp::start(|_| {
        let body = json!({
            "id": "gen-1",
            "choices": [{ "message": { "images": [{ "image_url": { "url": png_uri(4) } }] } }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 1290, "total_tokens": 1302 }
        });
        Response::json(&aiden_json::to_string(&body))
    });
    let origin = server.url();
    let runtime =
        ImageGenerationRuntime::new(deps(&root, &[(OPENROUTER_REDIRECT_VAR, &origin), (KEY_VAR, "sk-or-image-key")]));
    runtime.ready().await.unwrap();
    let model = runtime.get_model("openrouter", GEMINI).unwrap();

    let reference = png_content(1);
    let result = runtime.generate_images(&model, &context("a fox", &[&reference]), &ImagesOptions::default()).await;

    assert_stopped(&result);
    assert!(matches!(result.output.as_slice(), [ImagesItem::Image(image)] if image.mime_type == "image/png"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!((requests[0].method.as_str(), requests[0].path.as_str()), ("POST", "/api/v1/chat/completions"));
    assert_eq!(requests[0].header("authorization"), Some("Bearer sk-or-image-key"));
    // Without a split, all output is billed as image tokens.
    let cost = result.usage.unwrap().cost.total;
    assert!((cost - 0.077_406).abs() < 1e-9, "{cost}");
}

/// A model the catalog puts on `/images`: its own body, its own reply shape, and the billed cost.
#[tokio::test]
async fn an_image_only_model_uses_the_images_endpoint_and_its_reported_cost() {
    let root = TempRoot::new();
    let server = FakeHttp::start(|_| {
        let body = json!({
            "created": 1,
            "data": [{ "b64_json": png_content(4).data, "media_type": "image/png" }],
            "usage": {
                "prompt_tokens": 0, "completion_tokens": 4096, "total_tokens": 4096, "cost": 0.03,
                "completion_tokens_details": { "image_tokens": 4096 }
            }
        });
        Response::json(&aiden_json::to_string(&body))
    });
    let origin = server.url();
    let runtime =
        ImageGenerationRuntime::new(deps(&root, &[(OPENROUTER_REDIRECT_VAR, &origin), (KEY_VAR, "sk-or-image-key")]));
    runtime.ready().await.unwrap();
    let model = runtime.get_model("openrouter", "black-forest-labs/flux.2-pro").unwrap();
    let options = ImagesOptions { aspect_ratio: Some("16:9".to_owned()), ..ImagesOptions::default() };
    let result = runtime.generate_images(&model, &context("a fox", &[]), &options).await;

    assert_stopped(&result);
    assert!(matches!(result.output.as_slice(), [ImagesItem::Image(image)] if image.data == png_content(4).data));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!((requests[0].method.as_str(), requests[0].path.as_str()), ("POST", "/api/v1/images"));
    let usage = result.usage.unwrap();
    assert_eq!(usage.image_output, Some(4096.0));
    assert_eq!((usage.cost.total, usage.cost.total_from_provider), (0.03, Some(true)));
}

/// Only OpenRouter is redirected, and only to this computer.
#[tokio::test]
async fn other_hosts_and_other_origins_are_left_alone() {
    assert_eq!(loopback_origin("http://127.0.0.1:4321").as_deref(), Some("http://127.0.0.1:4321"));
    assert_eq!(loopback_origin("http://[::1]:4321/").as_deref(), Some("http://[::1]:4321"));
    for refused in [
        "",
        "http://127.0.0.1",
        "https://127.0.0.1:4321",
        "http://localhost:4321",
        "http://10.0.0.2:4321",
        "http://127.0.0.1.example.com:4321",
        "http://user@127.0.0.1:4321",
        "http://127.0.0.1:4321/api",
        "http://127.0.0.1:4321/?x=1",
        "http://127.0.0.1:4321/#x",
    ] {
        assert_eq!(loopback_origin(refused), None, "{refused}");
    }

    let urls = |origin: &'static str, provider: &'static str, key: &'static str, model: &'static str| async move {
        let root = TempRoot::new();
        let network = fake_fetch(|_| json_status(&json!({ "detail": "no" }), 401));
        let env = [(OPENROUTER_REDIRECT_VAR, origin), (key, "an-image-key-123")];
        let runtime = ImageGenerationRuntime::new(ImageGenerationRuntimeDeps {
            fetch: Arc::clone(&network) as _,
            ..deps(&root, &env)
        });
        runtime.ready().await.unwrap();
        let model = runtime.get_model(provider, model).unwrap();
        runtime.generate_images(&model, &context("a fox", &[]), &ImagesOptions::default()).await;
        network.requests().iter().map(|request| request.url.clone()).collect::<Vec<_>>()
    };
    let real = "https://openrouter.ai/api/v1/chat/completions";
    assert_eq!(urls("http://10.0.0.2:4321", "openrouter", KEY_VAR, GEMINI).await, [real]);
    let fal = urls("http://127.0.0.1:4321", "fal", "AIDEN_IMAGE_FAL_KEY", "fal-ai/flux/schnell").await;
    assert_eq!(fal, ["https://queue.fal.run/fal-ai/flux/schnell"]);
}
