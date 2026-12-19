//! port-of: main/services/create-images/image-port.test.ts

use std::sync::{Arc, Mutex};

use aiden_create_images::image_port::{ImagePortHost, create_image_generation_port};
use aiden_create_images::port::{
    ImageGenerationFailure, ImageGenerationPort, ImageGenerationRequest, ImageModelOption, ReferenceImage,
    pick_default_image_model,
};
use aiden_create_images::scheduler_core::BoxError;
use aiden_create_images::schema::ImageModelRef;
use aiden_image_generation::abort::{AbortController, AbortSignal};
use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::models::{ImageModality, ImageModel};
use aiden_limits::usage_accounting::OperationUsage;
use aiden_limits::usage_store::UsageRequestStatus;
use async_trait::async_trait;
use pretty_assertions::assert_eq;

use crate::support::{
    FakeImageCall, FakeImageModels, FakeImageReply, Images, TEXT_AND_IMAGE, fake_catalog, fake_image_models,
    fake_replies, image_model, png_bytes, until,
};

const NANO: &str = "google/gemini-3.1-flash-image";
const TEXT: [ImageModality; 1] = [ImageModality::Text];

/// The options `createPiImageGenerationPort` is given, with what they observed.
#[derive(Default)]
struct Host {
    usage: Mutex<Vec<OperationUsage>>,
    prepared: Mutex<usize>,
    prepare_fails: bool,
    default_model: Option<ImageModelRef>,
    default_fails: bool,
    usage_fails: bool,
}

fn unexpected(message: &str) -> ImageRuntimeError {
    ImageRuntimeError::Unexpected(message.to_owned())
}

#[async_trait]
impl ImagePortHost for Host {
    fn provider_label(&self, provider_id: &str) -> String {
        if provider_id == "openrouter" { "OpenRouter".to_owned() } else { provider_id.to_owned() }
    }

    async fn prepare(&self) -> Result<(), ImageRuntimeError> {
        *self.prepared.lock().unwrap() += 1;
        if self.prepare_fails { Err(unexpected("image settings unreadable")) } else { Ok(()) }
    }

    async fn default_model(&self) -> Result<Option<ImageModelRef>, ImageRuntimeError> {
        if self.default_fails { Err(unexpected("settings unreadable")) } else { Ok(self.default_model.clone()) }
    }

    fn maker(&self, _: &str, model_id: &str) -> Option<String> {
        model_id.starts_with("google/").then(|| "google".to_owned())
    }

    async fn on_usage(&self, record: OperationUsage) -> Result<(), BoxError> {
        if self.usage_fails {
            return Err("usage store closed".into());
        }
        self.usage.lock().unwrap().push(record);
        Ok(())
    }
}

impl Host {
    fn statuses(&self) -> Vec<UsageRequestStatus> {
        self.usage.lock().unwrap().iter().map(|record| record.status).collect()
    }
}

struct Fixture {
    fake: Arc<FakeImageModels>,
    host: Arc<Host>,
    port: Arc<dyn ImageGenerationPort>,
}

fn port_with(fake: Arc<FakeImageModels>, host: Host) -> Fixture {
    let host = Arc::new(host);
    let port = create_image_generation_port(Arc::clone(&fake) as _, Arc::clone(&host) as _);
    Fixture { fake, host, port }
}

fn port(fake: Arc<FakeImageModels>) -> Fixture {
    port_with(fake, Host::default())
}

fn replying(reply: impl Fn(&FakeImageCall, usize) -> FakeImageReply + Send + Sync + 'static) -> Fixture {
    port(fake_replies(reply))
}

fn listing(models: Vec<ImageModel>) -> Arc<FakeImageModels> {
    fake_catalog(models, |_, _| FakeImageReply::Images(Images::default()))
}

fn model(id: &str, input: &[ImageModality], most: Option<u32>) -> ImageModel {
    image_model("openrouter", id, id, input, most)
}

fn named(id: &str, name: &str, input: &[ImageModality]) -> ImageModel {
    image_model("openrouter", id, name, input, None)
}

fn request() -> ImageGenerationRequest {
    ImageGenerationRequest {
        provider: "openrouter".to_owned(),
        model: NANO.to_owned(),
        prompt: "A red bicycle at dawn".to_owned(),
        references: Vec::new(),
        signal: AbortSignal::never(),
    }
}

fn with_references(model: &str, count: usize) -> ImageGenerationRequest {
    let reference = ReferenceImage { mime_type: "image/png".to_owned(), bytes: png_bytes(8, 8, 1) };
    ImageGenerationRequest { model: model.to_owned(), references: vec![reference; count], ..request() }
}

fn said(failure: &ImageGenerationFailure) -> (&str, &str) {
    (failure.code.as_str(), &failure.message)
}

/// ts: listModels lists configured image models and hides auto routers
#[tokio::test]
async fn list_models_lists_configured_image_models_and_hides_auto_routers() {
    let nano = "Google: Nano Banana 2 (Gemini 3.1 Flash Image)";
    let fixture = port(listing(vec![
        named("openrouter/auto", "Auto Router", &TEXT_AND_IMAGE),
        named("openrouter/auto-beta", "Auto Beta", &TEXT_AND_IMAGE),
        named(NANO, nano, &TEXT_AND_IMAGE),
        named("black-forest-labs/flux.2-pro", "FLUX.2 Pro", &TEXT),
    ]));
    let option = |model: &str, label: &str, references: Option<usize>, maker: Option<&str>| ImageModelOption {
        provider: "openrouter".to_owned(),
        provider_label: "OpenRouter".to_owned(),
        model: model.to_owned(),
        label: label.to_owned(),
        accepts_references: references.is_some(),
        max_references: references,
        text_output: true,
        is_default: false,
        maker: maker.map(str::to_owned),
    };
    assert_eq!(
        fixture.port.list_models(None).await.unwrap(),
        [option("black-forest-labs/flux.2-pro", "FLUX.2 Pro", None, None), option(NANO, nano, Some(4), Some("google"))]
    );
}

/// ts: a model's own reference limit is listed and enforced before anything is sent
#[tokio::test]
async fn a_model_s_own_reference_limit_is_listed_and_enforced_before_anything_is_sent() {
    let fixture = port(listing(vec![model("editor", &TEXT_AND_IMAGE, Some(1)), model(NANO, &TEXT_AND_IMAGE, Some(9))]));
    let listed = fixture.port.list_models(None).await.unwrap();
    let limits: Vec<_> = listed.iter().map(|option| (option.model.as_str(), option.max_references)).collect();
    assert_eq!(limits, [("editor", Some(1)), (NANO, Some(4))], "never above Aiden's four");
    let refused = fixture.port.preflight(with_references("editor", 2)).await.err().unwrap();
    assert_eq!(
        said(&refused),
        ("references-unsupported", "This image request has 2 reference images. This model accepts at most 1.")
    );
    let ready = fixture.port.preflight(with_references("editor", 1)).await.ok().unwrap();
    assert_eq!(fixture.fake.count(), 0, "a passed preflight still sends nothing");
    assert!(ready.send(None).await.is_ok());
    assert_eq!(fixture.fake.count(), 1);
}

/// ts: listModels lists nothing, rather than failing, when the image registry cannot load
#[tokio::test]
async fn list_models_lists_nothing_rather_than_failing_when_the_image_registry_cannot_load() {
    let fixture = port_with(fake_image_models(), Host { prepare_fails: true, ..Host::default() });
    assert_eq!(fixture.port.list_models(None).await.unwrap(), []);
}

/// ts: listModels marks the Settings default and names each model's maker
#[tokio::test]
async fn list_models_marks_the_settings_default_and_names_each_model_s_maker() {
    let flux = "black-forest-labs/flux.2-pro";
    let fake = listing(vec![named(NANO, "Nano Banana 2", &TEXT_AND_IMAGE), named(flux, "FLUX.2 Pro", &TEXT_AND_IMAGE)]);
    let chosen = ImageModelRef::new("openrouter", flux);
    let fixture = port_with(Arc::clone(&fake), Host { default_model: Some(chosen.clone()), ..Host::default() });
    let listed = fixture.port.list_models(None).await.unwrap();
    let marks: Vec<_> = listed.iter().map(|o| (o.model.as_str(), o.is_default, o.maker.as_deref())).collect();
    assert_eq!(marks, [(flux, true, None), (NANO, false, Some("google"))]);
    assert_eq!(pick_default_image_model(&listed), Some(chosen));

    let broken = port_with(fake, Host { default_fails: true, ..Host::default() });
    let listed = broken.port.list_models(None).await.unwrap();
    assert_eq!(listed.len(), 2, "a failed default lookup still lists models");
}

/// ts: one generate is one provider call with maxRetries 0 and one usage record
#[tokio::test]
async fn one_generate_is_one_provider_call_and_one_usage_record() {
    let fixture = port(fake_image_models());
    let result = fixture.port.generate(request()).await.unwrap();
    let images: Vec<_> = result.images.iter().map(|i| (i.mime_type.as_str(), i.width, i.height)).collect();
    assert_eq!(images, [("image/png", 16, 16)]);
    // No retry option exists: one `generate_images` is one request.
    let calls = fixture.fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].prompt, "A red bicycle at dawn");
    let usage = fixture.host.usage.lock().unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!((usage[0].provider.as_str(), usage[0].provider_label.as_str()), ("openrouter", "OpenRouter"));
    assert_eq!(usage[0].model, NANO);
    assert_eq!(usage[0].status, UsageRequestStatus::Completed);
    assert_eq!(usage[0].usage.as_ref().unwrap().cost.total, 0.039);
}

/// ts: references reach the provider as image inputs, and text-only models refuse them unsent
#[tokio::test]
async fn references_reach_the_provider_as_image_inputs_and_text_only_models_refuse_them_unsent() {
    let fixture = port(listing(vec![model(NANO, &TEXT_AND_IMAGE, None), model("flux", &TEXT, None)]));
    fixture.port.generate(with_references(NANO, 2)).await.unwrap();
    assert_eq!(fixture.fake.calls()[0].references, 2);
    let refused = fixture.port.generate(with_references("flux", 1)).await.unwrap_err();
    assert_eq!(refused.code.as_str(), "references-unsupported");
    let oversized = fixture.port.generate(with_references(NANO, 5)).await.unwrap_err();
    assert_eq!(
        said(&oversized),
        ("references-unsupported", "This image request has 5 reference images. Aiden sends at most 4.")
    );
    assert_eq!(fixture.fake.count(), 1);
    assert_eq!(fixture.host.statuses().len(), 1);
}

/// ts: provider errors and aborts are outcomes, accounted exactly once
#[tokio::test]
async fn provider_errors_and_aborts_are_outcomes_accounted_exactly_once() {
    let fixture =
        replying(
            |_, index| {
                if index == 0 { FakeImageReply::error("Rate limited (429)") } else { FakeImageReply::hold() }
            },
        );
    let failed = fixture.port.generate(request()).await.unwrap_err();
    assert_eq!(said(&failed), ("provider-error", "Rate limited (429)"));
    let controller = AbortController::new();
    let pending = fixture.port.generate(ImageGenerationRequest { signal: controller.signal(), ..request() });
    let stop = async {
        until("the second call", || fixture.fake.count() == 2).await;
        controller.abort();
    };
    let (aborted, ()) = tokio::join!(pending, stop);
    assert_eq!(aborted.unwrap_err().code.as_str(), "aborted");
    assert_eq!(fixture.host.statuses(), [UsageRequestStatus::Failed, UsageRequestStatus::Cancelled]);
}

/// ts: more than four images are truncated, not failed; undecodable output is output-invalid
#[tokio::test]
async fn more_than_four_images_are_truncated_not_failed_undecodable_output_is_output_invalid() {
    let fixture = replying(|_, index| {
        if index == 0 {
            FakeImageReply::images(6)
        } else {
            FakeImageReply::Images(Images { data: Some("AAAA".to_owned()), ..Images::default() })
        }
    });
    let many = fixture.port.generate(request()).await.unwrap();
    assert_eq!((many.images.len(), many.truncated), (4, true));
    let broken = fixture.port.generate(request()).await.unwrap_err();
    assert_eq!(broken.code.as_str(), "output-invalid");
    assert_eq!(fixture.host.statuses(), [UsageRequestStatus::Completed; 2]);
}

/// ts: unsupported image types are dropped before the four-image cap, so valid images are kept
#[tokio::test]
async fn unsupported_image_types_are_dropped_before_the_four_image_cap_so_valid_images_are_kept() {
    let fixture = replying(|_, _| {
        let types = ["image/gif", "image/gif", "image/gif", "image/gif", "image/png"];
        let mime_types = types.map(str::to_owned).into();
        FakeImageReply::Images(Images { count: Some(5), mime_types, ..Images::default() })
    });
    let result = fixture.port.generate(request()).await.unwrap();
    assert_eq!(result.images.iter().map(|image| image.mime_type.as_str()).collect::<Vec<_>>(), ["image/png"]);
    assert!(result.truncated);
}

/// ts: a reply with text and no images surfaces the model's words on one bounded line
#[tokio::test]
async fn a_reply_with_text_and_no_images_surfaces_the_model_s_words_on_one_bounded_line() {
    let fixture = replying(|_, index| {
        let text = if index == 0 {
            "I can't create that image.\n\nIt depicts a real person.".to_owned()
        } else {
            "x".repeat(1_000)
        };
        FakeImageReply::Images(Images { count: Some(0), text: Some(text), ..Images::default() })
    });
    let refused = fixture.port.generate(request()).await.unwrap_err();
    assert_eq!(
        said(&refused),
        (
            "output-invalid",
            "The model returned no images. It said: “I can't create that image. It depicts a real person.”"
        )
    );
    let long = fixture.port.generate(request()).await.unwrap_err();
    assert!(long.message.encode_utf16().count() < 340 && long.message.ends_with("…”"), "{}", long.message);
    assert_eq!(fixture.host.statuses(), [UsageRequestStatus::Completed; 2], "the paid call is still accounted");
}

/// ts: unknown and auto-router models are refused without a request
#[tokio::test]
async fn unknown_and_auto_router_models_are_refused_without_a_request() {
    let fixture =
        port(listing(vec![model(NANO, &TEXT_AND_IMAGE, None), model("openrouter/auto", &TEXT_AND_IMAGE, None)]));
    for model in ["openrouter/auto", "missing/model"] {
        let request = ImageGenerationRequest { model: model.to_owned(), ..request() };
        assert_eq!(fixture.port.generate(request).await.unwrap_err().code.as_str(), "unknown-model");
    }
    assert_eq!(fixture.fake.count(), 0);
    assert_eq!(fixture.host.statuses(), []);
}

/// ts: the default model is the Settings default, else Nano Banana 2, else the first available
#[test]
fn the_default_model_is_the_settings_default_else_nano_banana_2_else_the_first_available() {
    let option = |provider: &str, model: &str, is_default: bool| ImageModelOption {
        provider: provider.to_owned(),
        provider_label: provider.to_owned(),
        model: model.to_owned(),
        label: model.to_owned(),
        accepts_references: true,
        max_references: None,
        text_output: true,
        is_default,
        maker: None,
    };
    let pick = |options: &[ImageModelOption]| pick_default_image_model(options);
    let schnell = "fal-ai/flux/schnell";
    let options = [option("openrouter", NANO, false), option("fal", schnell, true)];
    assert_eq!(pick(&options), Some(ImageModelRef::new("fal", schnell)));
    let options = [option("openrouter", "flux", false), option("openrouter", NANO, false)];
    assert_eq!(pick(&options), Some(ImageModelRef::new("openrouter", NANO)));
    assert_eq!(pick(&options[..1]), Some(ImageModelRef::new("openrouter", "flux")));
    assert_eq!(pick(&[]), None);
}

/// ts: a finished result wins over an abort observed later, and a failing accounting hook never hides it
#[tokio::test]
async fn a_finished_result_wins_over_an_abort_observed_later_and_a_failing_accounting_hook_never_hides_it() {
    let controller = AbortController::new();
    let stopping = controller.clone();
    let fake = fake_replies(move |_, _| {
        stopping.abort();
        FakeImageReply::Images(Images::default())
    });
    let fixture = port_with(fake, Host { usage_fails: true, ..Host::default() });
    let request = ImageGenerationRequest { signal: controller.signal(), ..request() };
    assert_eq!(fixture.port.generate(request).await.unwrap().images.len(), 1);
}

/// ts: listing hydrates the offline registry first and gives up when the caller aborts
#[tokio::test]
async fn listing_hydrates_the_offline_registry_first_and_gives_up_when_the_caller_aborts() {
    let fixture = port(fake_image_models());
    assert_eq!(fixture.port.list_models(None).await.unwrap().len(), 1);
    assert_eq!(*fixture.host.prepared.lock().unwrap(), 1);
    let stopped = AbortController::new();
    stopped.abort();
    assert!(fixture.port.list_models(Some(&stopped.signal())).await.is_err());
}
