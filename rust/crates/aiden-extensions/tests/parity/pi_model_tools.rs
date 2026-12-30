//! port-of: main/services/pi-model-tools.test.ts

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentError, AgentEvent, AgentHooks, AgentListener, AgentMessage, AgentTool, AgentToolResult, BeforeToolCallContext,
    BeforeToolCallResult, CancelSignal, ToolExecution, ToolUpdates,
};
use aiden_agent_runtime::codemode::{
    CodemodeExecuteFuture, CodemodeToolOutcome, PiCodemodeHost, create_pi_codemode_tool,
};
use aiden_agent_runtime::{HarnessExtras, HarnessOptions, RuntimeHarness};
use aiden_agent_testkit::{FauxModel, FauxStep, clock, ids, text_reply, tool_reply};
use aiden_approvals::classifier_approval::classifier_approval_for;
use aiden_approvals::coordinator::{ApprovalOutcome, ApprovalRequest, ToolApprovalCoordinator, ToolApprovalPrompt};
use aiden_extensions::model_image_references::{Attachment, CurrentAttachments, ModelImageReferences};
use aiden_extensions::model_tools::{
    AccountOperation, ClassifierContext, ClassifierModel, ClassifierModels, ClassifierResult, DefaultImageModel,
    ImageReference, ImageReferences, ModelToolsHost, Operation, OperationRecord, OperationStatus, PlaceImages,
    PresentImage, ResolvedImage, SaveImage, SaveImageError, SavedImage, create_model_tools, image_save_paths,
    model_operation_provider_label, model_operation_usage, model_operations_system_prompt, resolve_image_inputs,
};
use aiden_image_generation::abort::AbortSignal;
use aiden_image_generation::error::ImageRuntimeError;
use aiden_image_generation::models::{
    AssistantImages, ImageContent, ImageModality, ImageModel, ImagesContext, ImagesItem, ImagesOptions,
};
use aiden_image_generation::runtime::ImageModels;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{Content, ModelCost, StopReason, Usage, UsageCost};
use aiden_tools::coding::{
    BinaryWriteOptions, DISCLOSURE_APPROVAL_TOOL_NAMES, summarize_tool_call, write_workspace_binary_file,
};
use aiden_tools::image_save::{check_image_save_path, describe_image_save};
use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn image() -> ImageContent {
    ImageContent { mime_type: "image/png".into(), data: PNG.into() }
}

fn usage() -> Usage {
    Usage {
        input: 10.0,
        output: 5.0,
        cache_read: 0.0,
        cache_write: 0.0,
        total_tokens: 15.0,
        cost: UsageCost {
            input: 0.1,
            output: 0.2,
            cache_read: 0.0,
            cache_write: 0.0,
            total: 0.3,
            ..UsageCost::default()
        },
        ..Usage::default()
    }
}

fn object(value: Value) -> Object {
    match value {
        Value::Object(object) => object,
        other => panic!("not an object: {other:?}"),
    }
}

fn with(base: Value, changes: Value) -> Value {
    let mut base = object(base);
    for (key, value) in object(changes).iter() {
        base.insert(key.clone(), value.clone());
    }
    Value::Object(base)
}

fn question_set() -> Value {
    json!({
        "category": {
            "type": "choice", "instructions": "Choose the topic",
            "criteria": { "code": "Software", "other": "Other topics" },
        },
        "urgency": { "type": "score", "instructions": "Rate urgency", "criteria": ["Low", "High"] },
        "relevant": {
            "type": "bool", "instructions": "Is it relevant?",
            "criteria": { "true": "Relevant", "false": "Irrelevant" },
        },
    })
}

fn good_answers() -> Value {
    json!({
        "category": {
            "type": "choice", "choice": "code", "probabilities": { "code": 0.9, "other": 0.1 }, "confidence": 0.9,
        },
        "urgency": { "type": "score", "score": 0.7, "confidence": 0.8 },
        "relevant": { "type": "bool", "probability": 0.95 },
    })
}

fn image_request() -> Value {
    json!({ "provider": "fixture", "model": "image", "prompt": "Draw a small lighthouse" })
}

fn classifier_request() -> Value {
    json!({
        "provider": "fixture", "model": "classifier",
        "state": { "subject": "Please review this code", "count": 2 }, "questions": question_set(),
    })
}

fn image_model(provider: &str, id: &str, name: &str, reads_images: bool) -> Arc<ImageModel> {
    let mut input = vec![ImageModality::Text];
    if reads_images {
        input.push(ImageModality::Image);
    }
    Arc::new(ImageModel {
        id: id.into(),
        name: name.into(),
        api: "fixture-images".into(),
        provider: provider.into(),
        base_url: "https://secret.invalid".into(),
        input,
        output: vec![ImageModality::Image],
        cost: ModelCost::default(),
        max_images_per_request: None,
    })
}

type ImageEffect = Arc<dyn Fn(AbortSignal) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// The image registry: what it offers, and what it was asked.
struct FakeImages {
    catalog: Mutex<Vec<Arc<ImageModel>>>,
    keyless: Vec<String>,
    spoof: AtomicBool,
    calls: AtomicUsize,
    ratio: Mutex<Option<String>>,
    context: Mutex<Option<ImagesContext>>,
    effect: Mutex<Option<ImageEffect>>,
    output: Mutex<Vec<ImagesItem>>,
    stop_reason: Mutex<StopReason>,
}

impl FakeImages {
    fn new(catalog: Vec<Arc<ImageModel>>) -> Self {
        Self {
            catalog: Mutex::new(catalog),
            keyless: Vec::new(),
            spoof: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            ratio: Mutex::default(),
            context: Mutex::default(),
            effect: Mutex::default(),
            output: Mutex::new(vec![ImagesItem::Image(image())]),
            stop_reason: Mutex::new(StopReason::Stop),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn set_output(&self, output: Vec<ImageContent>) {
        *self.output.lock().unwrap() = output.into_iter().map(ImagesItem::Image).collect();
    }
    fn set_stop(&self, reason: StopReason) {
        *self.stop_reason.lock().unwrap() = reason;
    }
    fn sent(&self) -> Vec<ImagesItem> {
        self.context.lock().unwrap().clone().unwrap().input
    }
}

#[async_trait]
impl ImageModels for FakeImages {
    async fn get_available(
        &self,
        _provider: Option<&str>,
        _signal: &AbortSignal,
    ) -> Result<Vec<Arc<ImageModel>>, ImageRuntimeError> {
        let catalog = self.catalog.lock().unwrap();
        Ok(catalog.iter().filter(|model| !self.keyless.contains(&model.provider)).cloned().collect())
    }
    fn get_model(&self, provider: &str, id: &str) -> Option<Arc<ImageModel>> {
        if self.spoof.load(Ordering::SeqCst) {
            return Some(image_model("fixture", "classifier", "Classifier", false));
        }
        self.catalog.lock().unwrap().iter().find(|m| m.provider == provider && m.id == id).cloned()
    }
    async fn generate_images(
        &self,
        model: &ImageModel,
        context: &ImagesContext,
        options: &ImagesOptions,
    ) -> AssistantImages {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.ratio.lock().unwrap() = options.aspect_ratio.clone();
        *self.context.lock().unwrap() = Some(context.clone());
        let effect = self.effect.lock().unwrap().clone();
        if let Some(effect) = effect {
            effect(options.signal.clone()).await;
        }
        AssistantImages {
            api: model.api.clone(),
            provider: model.provider.clone(),
            model: model.id.clone(),
            output: self.output.lock().unwrap().clone(),
            stop_reason: *self.stop_reason.lock().unwrap(),
            error_message: None,
            usage: Some(usage()),
            response_id: None,
            timestamp: 1,
        }
    }
}

/// The classifier registry.
struct FakeClassifiers {
    catalog: Vec<ClassifierModel>,
    calls: AtomicUsize,
    context: Mutex<Option<ClassifierContext>>,
    signal: Mutex<Option<CancelSignal>>,
    result: Mutex<Result<ClassifierResult, String>>,
}

impl FakeClassifiers {
    fn new(catalog: &[(&str, &str, &str)]) -> Self {
        Self {
            catalog: catalog
                .iter()
                .map(|(provider, id, name)| ClassifierModel {
                    provider: (*provider).into(),
                    id: (*id).into(),
                    name: (*name).into(),
                })
                .collect(),
            calls: AtomicUsize::new(0),
            context: Mutex::default(),
            signal: Mutex::default(),
            result: Mutex::new(Ok(ClassifierResult {
                answers: good_answers(),
                stop_reason: StopReason::Stop,
                error_message: None,
                usage: Some(usage()),
            })),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn set_stop(&self, reason: StopReason) {
        self.result.lock().unwrap().as_mut().unwrap().stop_reason = reason;
    }
    fn fail(&self, message: &str) {
        *self.result.lock().unwrap() = Err(message.into());
    }
}

#[async_trait]
impl ClassifierModels for FakeClassifiers {
    async fn get_available(&self, _signal: &CancelSignal) -> Result<Vec<ClassifierModel>, String> {
        Ok(self.catalog.clone())
    }
    fn get_model(&self, provider: &str, id: &str) -> Option<ClassifierModel> {
        self.catalog.iter().find(|m| m.provider == provider && m.id == id).cloned()
    }
    async fn classify(
        &self,
        _model: &ClassifierModel,
        context: &ClassifierContext,
        signal: &CancelSignal,
    ) -> Result<ClassifierResult, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.context.lock().unwrap() = Some(context.clone());
        *self.signal.lock().unwrap() = Some(signal.clone());
        self.result.lock().unwrap().clone()
    }
}

/// Images shown in the chat, or why they cannot be.
#[derive(Default)]
struct Staged {
    images: Mutex<Vec<ImageContent>>,
    failure: Option<&'static str>,
}

#[async_trait]
impl PresentImage for Staged {
    async fn present(&self, _id: &str, image: &ImageContent, _signal: &CancelSignal) -> Result<(), String> {
        if let Some(failure) = self.failure {
            return Err(failure.into());
        }
        self.images.lock().unwrap().push(image.clone());
        Ok(())
    }
}

#[derive(Default)]
struct Ledger {
    records: Mutex<Vec<OperationRecord>>,
    broken: bool,
}

impl Ledger {
    fn all(&self) -> Vec<OperationRecord> {
        self.records.lock().unwrap().clone()
    }
}

#[async_trait]
impl AccountOperation for Ledger {
    async fn account(&self, record: OperationRecord) -> Result<(), String> {
        self.records.lock().unwrap().push(record);
        if self.broken { Err("local ledger unavailable".into()) } else { Ok(()) }
    }
}

struct Fixture {
    images: Arc<FakeImages>,
    classifiers: Arc<FakeClassifiers>,
    staged: Arc<Staged>,
}

fn fixture() -> Fixture {
    Fixture {
        images: Arc::new(FakeImages::new(vec![image_model("fixture", "image", "Image", true)])),
        classifiers: Arc::new(FakeClassifiers::new(&[("fixture", "classifier", "Classifier")])),
        staged: Arc::default(),
    }
}

impl Fixture {
    fn host(&self) -> ModelToolsHost {
        ModelToolsHost {
            classifier_models: Some(self.classifiers.clone()),
            ..ModelToolsHost::new(self.images.clone(), self.staged.clone())
        }
    }
    fn tool(&self, name: &str) -> Arc<dyn AgentTool> {
        tool(self.host(), name)
    }
    async fn run(&self, name: &str, args: Value) -> Result<AgentToolResult, String> {
        run(&self.tool(name), args).await
    }
}

fn tool(host: ModelToolsHost, name: &str) -> Arc<dyn AgentTool> {
    create_model_tools(host).into_iter().find(|tool| tool.name() == name).unwrap()
}

async fn run(tool: &Arc<dyn AgentTool>, args: Value) -> Result<AgentToolResult, String> {
    run_with(tool, args, CancelSignal::new()).await
}

async fn run_with(tool: &Arc<dyn AgentTool>, args: Value, signal: CancelSignal) -> Result<AgentToolResult, String> {
    tool.execute("call", object(args), signal, ToolUpdates::new()).await.map_err(|failure| failure.0)
}

fn text_of(result: &AgentToolResult) -> String {
    let texts: Vec<&str> = result
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    texts.join("\n")
}

fn image_count(result: &AgentToolResult) -> usize {
    result.content.iter().filter(|part| matches!(part, Content::Image(_))).count()
}

fn structured(result: &AgentToolResult, key: &str) -> Value {
    result.structured_content.as_ref().unwrap().get(key).unwrap().clone()
}

/// ts: operation inventory includes only projected image/classifier metadata, never credentials or endpoints
#[tokio::test]
async fn inventory_projects_metadata_only() {
    let f = fixture();
    let result = f.run("list_operation_models", json!({})).await.unwrap();
    assert_eq!(
        result.structured_content,
        Some(json!({
            "models": [
                {
                    "provider": "fixture", "model": "image", "label": "Image", "type": "image",
                    "acceptsReferenceImages": true,
                },
                { "provider": "fixture", "model": "classifier", "label": "Classifier", "type": "classifier" },
            ],
            "truncated": false,
        }))
    );
    assert!(!format!("{result:?}").contains("secret.invalid"));
    assert_eq!(f.images.calls() + f.classifiers.calls(), 0);

    let single = f.run("list_operation_models", json!({ "type": "classifier" })).await.unwrap();
    assert_eq!(structured(&single, "models").as_array().unwrap().len(), 1);

    let more = (0..105).map(|i| image_model("fixture", &format!("image-{i}"), "Image", true));
    f.images.catalog.lock().unwrap().extend(more);
    let bounded = f.run("list_operation_models", json!({ "type": "image" })).await.unwrap();
    assert_eq!(structured(&bounded, "models").as_array().unwrap().len(), 100);
    assert_eq!(structured(&bounded, "truncated"), Value::Bool(true));
}

/// ts: image generation validates an entire batch before staging and carries usage
#[tokio::test]
async fn generation_validates_the_batch_before_staging() {
    let f = fixture();
    let result = f.run("generate_image", image_request()).await.unwrap();
    assert_eq!(result.is_error, None);
    assert_eq!(image_count(&result), 1);
    assert_eq!(*f.staged.images.lock().unwrap(), [image()]);
    assert_eq!(result.usage, Some(usage()));

    // Stopping the call reaches the provider's own signal.
    let signal = CancelSignal::new();
    let stop = signal.clone();
    *f.images.effect.lock().unwrap() = Some(Arc::new(move |abort: AbortSignal| {
        let stop = stop.clone();
        Box::pin(async move {
            assert!(!abort.aborted());
            stop.cancel();
            abort.cancelled().await;
        })
    }));
    let stopped = run_with(&f.tool("generate_image"), image_request(), signal).await.unwrap();
    assert_eq!(stopped.is_error, Some(true));
    *f.images.effect.lock().unwrap() = None;

    f.staged.images.lock().unwrap().clear();
    f.images.set_output(vec![image(), ImageContent { data: "!!!!".into(), ..image() }]);
    let invalid = f.run("generate_image", image_request()).await.unwrap();
    assert_eq!(invalid.is_error, Some(true));
    assert_eq!(invalid.usage, Some(usage()));
    assert!(f.staged.images.lock().unwrap().is_empty(), "a later malformed image leaves no earlier one staged");
}

/// ts: a requested aspect ratio is validated and forwarded as request metadata
#[tokio::test]
async fn an_aspect_ratio_is_validated_and_forwarded() {
    let f = fixture();
    f.run("generate_image", with(image_request(), json!({ "aspectRatio": "16:9" }))).await.unwrap();
    assert_eq!(f.images.ratio.lock().unwrap().as_deref(), Some("16:9"));
    f.run("generate_image", image_request()).await.unwrap();
    assert_eq!(*f.images.ratio.lock().unwrap(), None, "no ratio lets the model keep its default");
    let calls = f.images.calls();
    for ratio in [json!("21:9"), json!("16x9"), json!(1.5)] {
        let refused = f.run("generate_image", with(image_request(), json!({ "aspectRatio": ratio }))).await;
        assert!(refused.unwrap_err().contains("Aspect ratio must be one of"));
    }
    assert_eq!(f.images.calls(), calls, "an unknown ratio never reaches a provider");
}

/// ts: model type and request validation reject endpoints, credentials, oversized input and wrong inventories before requests
#[tokio::test]
async fn validation_rejects_bad_requests_before_dispatch() {
    let f = fixture();
    for change in [
        json!({ "endpoint": "https://attacker.invalid" }),
        json!({ "apiKey": "secret" }),
        json!({ "prompt": "x".repeat(16_385) }),
        json!({ "model": "classifier" }),
    ] {
        f.run("generate_image", with(image_request(), change)).await.unwrap_err();
    }
    f.images.spoof.store(true, Ordering::SeqCst);
    assert!(f.run("generate_image", image_request()).await.unwrap_err().contains("Unknown image model"));
    assert_eq!(f.images.calls(), 0);
}

/// ts: image errors, cancellation, output limits and artifact failures retain billed usage without success artifacts
#[tokio::test]
async fn failures_retain_billed_usage_without_artifacts() {
    let f = fixture();
    let assert_billed_failure = |result: AgentToolResult| {
        assert_eq!(result.is_error, Some(true));
        assert_eq!(result.usage, Some(usage()));
        assert!(f.staged.images.lock().unwrap().is_empty());
    };
    for reason in [StopReason::Error, StopReason::Aborted] {
        f.images.set_stop(reason);
        assert_billed_failure(f.run("generate_image", image_request()).await.unwrap());
    }
    f.images.set_stop(StopReason::Stop);
    for output in [
        vec![image(); 5],
        vec![ImageContent { data: STANDARD.encode(vec![0_u8; 8 * 1024 * 1024 + 1]), ..image() }],
        vec![ImageContent { mime_type: "image/jpeg".into(), ..image() }],
        vec![],
    ] {
        f.images.set_output(output);
        assert_billed_failure(f.run("generate_image", image_request()).await.unwrap());
    }
    f.images.set_output(vec![image()]);
    let signal = CancelSignal::new();
    let stop = signal.clone();
    *f.images.effect.lock().unwrap() = Some(Arc::new(move |_| {
        stop.cancel();
        Box::pin(async {})
    }));
    assert_billed_failure(run_with(&f.tool("generate_image"), image_request(), signal).await.unwrap());
    *f.images.effect.lock().unwrap() = None;

    let full = Arc::new(Staged { failure: Some("Disk full"), ..Staged::default() });
    let failing = tool(ModelToolsHost { present: full, ..f.host() }, "generate_image");
    let result = run(&failing, image_request()).await.unwrap();
    assert_eq!(text_of(&result), "Disk full");
    assert_billed_failure(result);
}

/// ts: classification supports choice, score and bool answers with bounded structured state and usage
#[tokio::test]
async fn classification_supports_every_question_type() {
    let f = fixture();
    let signal = CancelSignal::new();
    let result = run_with(&f.tool("classify"), classifier_request(), signal.clone()).await.unwrap();
    assert_eq!(result.structured_content, Some(json!({ "answers": good_answers() })));
    assert_eq!(result.usage, Some(usage()));
    signal.cancel();
    assert!(f.classifiers.signal.lock().unwrap().as_ref().unwrap().is_cancelled(), "the caller's signal is passed on");
    assert_eq!(f.classifiers.calls(), 1);
}

/// ts: malformed classifier questions/state cannot trigger requests or evaluate accessors
#[tokio::test]
async fn malformed_classifier_input_cannot_trigger_requests() {
    let f = fixture();
    // A cycle or an accessor cannot exist in a Rust value; nesting without end is its counterpart.
    let deep = (0..40).fold(json!({}), |inner, _| json!({ "self": inner }));
    for state in [json!([]), deep, json!({ "text": "x".repeat(32_769) })] {
        f.run("classify", with(classifier_request(), json!({ "state": state }))).await.unwrap_err();
    }
    for questions in [
        json!({}),
        json!({ "q": { "type": "boolean", "instructions": "x", "criteria": {} } }),
        json!({ "q": { "type": "bool", "instructions": "x", "criteria": { "true": "yes" } } }),
        json!({ "q": { "type": "score", "instructions": "x", "criteria": ["one"] } }),
        json!({ "q": { "type": "choice", "instructions": "x", "criteria": { "only": "One" }, "endpoint": "extra" } }),
    ] {
        f.run("classify", with(classifier_request(), json!({ "questions": questions }))).await.unwrap_err();
    }
    assert_eq!(f.classifiers.calls(), 0);
}

/// ts: classifier provider failures and invalid answer identities preserve usage and never present partial answers
#[tokio::test]
async fn invalid_answers_preserve_usage_and_present_nothing() {
    let f = fixture();
    f.classifiers.set_stop(StopReason::Error);
    let failure = f.run("classify", classifier_request()).await.unwrap();
    assert_eq!((failure.is_error, failure.usage), (Some(true), Some(usage())));

    f.classifiers.set_stop(StopReason::Stop);
    let unrequested = json!({
        "category": {
            "type": "choice", "choice": "unrequested", "probabilities": { "unrequested": 1 }, "confidence": 1,
        },
    });
    f.classifiers.result.lock().unwrap().as_mut().unwrap().answers = with(good_answers(), unrequested);
    let invalid = f.run("classify", classifier_request()).await.unwrap();
    assert_eq!(invalid.is_error, Some(true));
    assert_eq!(invalid.structured_content, None);
    assert_eq!(invalid.usage, Some(usage()));

    let aborted = CancelSignal::new();
    aborted.cancel();
    let refused = run_with(&f.tool("classify"), classifier_request(), aborted).await;
    assert!(refused.unwrap_err().contains("abort"));
    assert_eq!(f.classifiers.calls(), 2);
}

/// ts: provider accounting is once per paid call and survives failed rendering and provider results
#[tokio::test]
async fn accounting_is_once_per_paid_call() {
    let f = fixture();
    let ledger = Arc::new(Ledger::default());
    let broken = Arc::new(Staged { failure: Some("staging unavailable"), ..Staged::default() });
    let tools = create_model_tools(ModelToolsHost { present: broken, account: Some(ledger.clone()), ..f.host() });
    let generated = run(&tools[1], image_request()).await.unwrap();
    assert_eq!((generated.is_error, generated.usage), (Some(true), Some(usage())));
    let records = ledger.all();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].model, "image");
    // The paid inference succeeded even though showing it failed.
    assert_eq!(records[0].status, OperationStatus::Completed);

    f.classifiers.set_stop(StopReason::Error);
    run(&tools[2], classifier_request()).await.unwrap();
    assert_eq!(ledger.all().len(), 2);
    assert_eq!(ledger.all()[1].status, OperationStatus::Failed);
    assert_eq!(ledger.all()[1].usage, Some(usage()));
    run(&tools[0], json!({})).await.unwrap();
    assert_eq!(ledger.all().len(), 2);

    f.classifiers.fail("network failed");
    assert_eq!(run(&tools[2], classifier_request()).await.unwrap_err(), "network failed");
    assert_eq!(ledger.all().len(), 3);
    assert_eq!(ledger.all()[2].status, OperationStatus::Failed);
    assert_eq!(ledger.all()[2].usage, None);
}

struct CodemodeHost(Arc<Mutex<Option<RuntimeHarness>>>);

impl PiCodemodeHost for CodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.0.lock().unwrap().as_ref().map(RuntimeHarness::callable_tools).unwrap_or_default()
    }
    fn execute_tool(&self, parent: String, name: String, args: Value, signal: CancelSignal) -> CodemodeExecuteFuture {
        let harness = self.0.lock().unwrap().clone().unwrap();
        Box::pin(async move {
            harness
                .execute_nested_tool_call(&parent, &name, args, signal)
                .await
                .unwrap_or_else(|error| CodemodeToolOutcome { result: AgentToolResult::text(error), is_error: true })
        })
    }
}

/// The host's approval: asks `ask` about each disclosing call and blocks what it refuses.
struct Approve<F>(F);

#[async_trait]
impl<F> AgentHooks for Approve<F>
where
    F: Fn(&str, &str, &Object) -> Result<(), &'static str> + Send + Sync,
{
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        _signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        let (id, name) = (&call.tool_call.id, &call.tool_call.name);
        if !DISCLOSURE_APPROVAL_TOOL_NAMES.contains(&name.as_str()) {
            return Ok(None);
        }
        Ok((self.0)(id, name, &call.tool_call.arguments).err().map(BeforeToolCallResult::block))
    }
}

fn harness(model: &FauxModel, tools: Vec<Arc<dyn AgentTool>>, host: Arc<dyn AgentHooks>) -> RuntimeHarness {
    RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.model(),
            thinking_level: "off".to_owned(),
            tools,
            messages: Vec::new(),
            stream: Arc::new(model.clone()),
            host,
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: None,
            accounting: None,
            tool_execution: ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras::default(),
    )
}

#[derive(Default)]
struct CountTokens(Mutex<f64>);

#[async_trait]
impl AgentListener for CountTokens {
    async fn on_event(&self, event: &AgentEvent, _signal: &CancelSignal) -> Result<(), AgentError> {
        if let AgentEvent::ToolExecutionEnd { tool_name, result, .. } = event {
            *self.0.lock().unwrap() += model_operation_usage(tool_name, result).map_or(0.0, |usage| usage.total_tokens);
        }
        Ok(())
    }
}

/// ts: real codemode nested paid calls retain host disclosure admission and bill once
#[tokio::test]
async fn codemode_nested_paid_calls_are_admitted_and_billed_once() {
    for allow in [false, true] {
        let f = fixture();
        let ledger = Arc::new(Ledger::default());
        let slot = Arc::new(Mutex::new(None));
        let mut tools = create_model_tools(ModelToolsHost { account: Some(ledger.clone()), ..f.host() });
        tools.push(create_pi_codemode_tool(Arc::new(CodemodeHost(slot.clone()))));
        let code = format!(
            "const r = await tools.generate_image({}); text(r.isError);",
            aiden_json::to_string(&image_request())
        );
        let model = FauxModel::new(vec![
            FauxStep::from(tool_reply(&[("script", "codemode", json!({ "code": code }))])),
            FauxStep::from(text_reply("done")),
        ]);
        let prompts = Arc::new(AtomicUsize::new(0));
        let asked = prompts.clone();
        let approve = Approve(move |_: &str, _: &str, _: &Object| {
            asked.fetch_add(1, Ordering::SeqCst);
            if allow { Ok(()) } else { Err("User declined disclosure") }
        });
        let harness = harness(&model, tools, Arc::new(approve));
        *slot.lock().unwrap() = Some(harness.clone());
        let counted = Arc::new(CountTokens::default());
        harness.subscribe(counted.clone());

        harness.prompt("run").await.unwrap();

        assert_eq!(*counted.0.lock().unwrap(), if allow { 15.0 } else { 0.0 });
        assert_eq!(prompts.load(Ordering::SeqCst), 1);
        assert_eq!(f.images.calls(), usize::from(allow));
        assert_eq!(ledger.all().len(), usize::from(allow));
        let parent = harness.state().messages.into_iter().find_map(|message| match message {
            AgentMessage::ToolResult(result) if result.tool_name == "codemode" => Some(result),
            _ => None,
        });
        let Content::Text(text) = &parent.unwrap().content[0] else { panic!("expected text") };
        assert_eq!(text.text, if allow { "false" } else { "true" });
        harness.dispose();
        *slot.lock().unwrap() = None;
    }
}

/// ts: accounting failures cannot erase paid result usage or mask provider errors
#[tokio::test]
async fn accounting_failures_change_nothing() {
    let f = fixture();
    let ledger = Arc::new(Ledger { broken: true, ..Ledger::default() });
    let tools = create_model_tools(ModelToolsHost { account: Some(ledger), ..f.host() });
    let generated = run(&tools[1], image_request()).await.unwrap();
    assert_eq!((generated.is_error, generated.usage), (None, Some(usage())));
    assert_eq!(f.staged.images.lock().unwrap().len(), 1);
    f.classifiers.fail("original provider failure");
    assert_eq!(run(&tools[2], classifier_request()).await.unwrap_err(), "original provider failure");
}

fn attachment(id: &str) -> Attachment {
    named(id, "Original.png")
}

fn named(id: &str, name: &str) -> Attachment {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": name, "kind": "image", "mimeType": "image/png",
        "size": STANDARD.decode(PNG).unwrap().len(), "data": PNG,
    }))
    .unwrap()
}

/// The chat as it is stored now, and how often it was read.
#[derive(Default)]
struct Chat {
    now: Mutex<Vec<Attachment>>,
    reads: AtomicUsize,
}

impl Chat {
    fn of(now: Vec<Attachment>) -> Arc<Self> {
        Arc::new(Self { now: Mutex::new(now), reads: AtomicUsize::new(0) })
    }
    fn references(self: &Arc<Self>, generated: Vec<Attachment>) -> Arc<ModelImageReferences> {
        let snapshot = self.now.lock().unwrap().clone();
        Arc::new(ModelImageReferences::new(snapshot, self.clone(), Arc::new(move || generated.clone())))
    }
}

#[async_trait]
impl CurrentAttachments for Chat {
    async fn read(&self, _signal: &CancelSignal) -> Result<Vec<Attachment>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.now.lock().unwrap().clone())
    }
}

/// ts: image references list metadata only and edit with current-chat images after explicit disclosure
#[tokio::test]
async fn references_list_metadata_and_edit_current_images() {
    let chat = Chat::of(vec![attachment("chat-image")]);
    let references = chat.references(vec![attachment("generated-image")]);
    let f = fixture();
    let ledger = Arc::new(Ledger::default());
    let host = ModelToolsHost { references: Some(references.clone()), account: Some(ledger.clone()), ..f.host() };
    let listed = run(&tool(host.clone(), "list_image_references"), json!({})).await.unwrap();
    let listed_images = structured(&listed, "images");
    let listed_ids: Vec<_> =
        listed_images.as_array().unwrap().iter().map(|i| i.get("id").unwrap().as_str().unwrap()).collect();
    assert_eq!(listed_ids, ["chat-image", "generated-image"]);
    assert!(!format!("{listed:?}").contains("iVBOR"));

    let args = with(image_request(), json!({ "referenceImageIds": ["chat-image", "generated-image"] }));
    chat.reads.store(0, Ordering::SeqCst);
    let summary = references.disclosure(&object(args.clone()), &CancelSignal::new()).await.unwrap();
    assert!(summary.contains("2 reference images (140 bytes total)"), "{summary}");
    assert!(summary.contains("Original.png [chat-image]"));
    assert_eq!(chat.reads.load(Ordering::SeqCst), 1, "disclosure reads the chat once for the whole batch");

    let generate = tool(host, "generate_image");
    assert_eq!(run(&generate, args.clone()).await.unwrap().is_error, None);
    assert_eq!(chat.reads.load(Ordering::SeqCst), 2, "execution checks again with one more read");
    assert_eq!(
        f.images.sent(),
        [ImagesItem::Text("Draw a small lighthouse".into()), ImagesItem::Image(image()), ImagesItem::Image(image())]
    );
    assert_eq!(ledger.all().len(), 1);

    chat.now.lock().unwrap().clear();
    assert!(run(&generate, args).await.unwrap_err().contains("missing, changed"));
    assert_eq!(f.images.calls(), 1);
    assert_eq!(ledger.all().len(), 1);
}

/// ts: blank sanitized image names remain usable through listing, disclosure and image editing
#[tokio::test]
async fn blank_names_remain_usable() {
    let padded = format!("{}outside-truncation.png", " ".repeat(64));
    for name in ["   ", "\u{0}\t\n\u{7f}", padded.as_str()] {
        let chat = Chat::of(vec![named("chat-image", name)]);
        let references = chat.references(Vec::new());
        let f = fixture();
        let host = ModelToolsHost { references: Some(references.clone()), ..f.host() };
        let listed = run(&tool(host.clone(), "list_image_references"), json!({})).await.unwrap();
        let images = structured(&listed, "images");
        assert_eq!(images.as_array().unwrap()[0].get("name").and_then(Value::as_str), Some("Image"));
        let args = with(image_request(), json!({ "referenceImageIds": ["chat-image"] }));
        let summary = references.disclosure(&object(args.clone()), &CancelSignal::new()).await.unwrap();
        assert!(summary.contains("Image [chat-image] — 70 bytes"), "{summary}");
        assert_eq!(run(&tool(host, "generate_image"), args).await.unwrap().is_error, None);
        assert_eq!(f.images.calls(), 1);
        assert_eq!(f.images.sent(), [ImagesItem::Text("Draw a small lighthouse".into()), ImagesItem::Image(image())]);
    }
}

/// References that answer every id alike.
struct Fixed {
    image: ImageContent,
    cancel: Option<CancelSignal>,
}

#[async_trait]
impl ImageReferences for Fixed {
    async fn list_images(&self, _signal: &CancelSignal) -> Result<Vec<ImageReference>, String> {
        Ok(Vec::new())
    }
    async fn resolve_images(&self, ids: &[String], _signal: &CancelSignal) -> Result<Vec<ResolvedImage>, String> {
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
        Ok(ids.iter().map(|_| ResolvedImage { name: "input.png".into(), image: self.image.clone() }).collect())
    }
}

/// ts: reference authority rejects foreign, changed, ambiguous or malformed images before paid dispatch
#[tokio::test]
async fn foreign_changed_or_ambiguous_references_are_refused() {
    let original = attachment("chat-image");
    let changed = Attachment { data: Some("AAAA".into()), ..original.clone() };
    let chat = Chat::of(vec![original.clone()]);
    let references = chat.references(Vec::new());
    let f = fixture();
    let generate = tool(ModelToolsHost { references: Some(references.clone()), ..f.host() }, "generate_image");
    for ids in [
        json!(["other-chat"]),
        json!(["file:///secret.png"]),
        json!(["chat-image", "chat-image"]),
        json!(["image-0", "image-1", "image-2", "image-3", "image-4"]),
    ] {
        run(&generate, with(image_request(), json!({ "referenceImageIds": ids }))).await.unwrap_err();
    }
    let signal = CancelSignal::new();
    *chat.now.lock().unwrap() = vec![changed.clone()];
    let refused = references.resolve_images(&["chat-image".to_owned()], &signal).await;
    assert!(refused.unwrap_err().contains("missing, changed"));
    *chat.now.lock().unwrap() = vec![original, changed];
    assert_eq!(references.list_images(&signal).await.unwrap(), []);

    let malformed = Fixed { image: ImageContent { data: "!!!!".into(), ..image() }, cancel: None };
    let generate = tool(ModelToolsHost { references: Some(Arc::new(malformed)), ..f.host() }, "generate_image");
    let refused = run(&generate, with(image_request(), json!({ "referenceImageIds": ["known"] }))).await;
    assert!(refused.unwrap_err().contains("Invalid generated image"));
    assert_eq!(f.images.calls(), 0);
}

/// ts: reference decoding, aggregate pixels, cancellation and model input capability are checked before requests
#[tokio::test]
async fn references_are_checked_before_requests() {
    let f = fixture();
    let signal = CancelSignal::new();
    let mut bytes = STANDARD.decode(PNG).unwrap();
    bytes[16..20].copy_from_slice(&4000_u32.to_be_bytes());
    bytes[20..24].copy_from_slice(&5000_u32.to_be_bytes());
    let large = Fixed { image: ImageContent { data: STANDARD.encode(&bytes), ..image() }, cancel: None };
    let refused = resolve_image_inputs(Some(&large), Some(&json!(["a", "b", "c"])), &signal).await;
    assert!(refused.unwrap_err().contains("decoded-pixel limit"));
    let huge = STANDARD.encode(vec![0_u8; 8 * 1024 * 1024 + 1]);
    let huge = Fixed { image: ImageContent { data: huge, ..image() }, cancel: None };
    let refused = resolve_image_inputs(Some(&huge), Some(&json!(["large"])), &signal).await;
    assert!(refused.unwrap_err().contains("image"));

    let args = with(image_request(), json!({ "referenceImageIds": ["one"] }));
    let aborting = Arc::new(Fixed { image: image(), cancel: Some(signal.clone()) });
    let generate = tool(ModelToolsHost { references: Some(aborting), ..f.host() }, "generate_image");
    assert!(run_with(&generate, args.clone(), signal).await.unwrap_err().contains("abort"));

    *f.images.catalog.lock().unwrap() = vec![image_model("fixture", "image", "Image", false)];
    let fixed = Arc::new(Fixed { image: image(), cancel: None });
    let text_only = tool(ModelToolsHost { references: Some(fixed), ..f.host() }, "generate_image");
    assert!(run(&text_only, args).await.unwrap_err().contains("does not support reference images"));
    assert_eq!(f.images.calls(), 0);
}

fn detail<'a>(details: &'a Value, key: &str) -> &'a str {
    details.get(key).and_then(Value::as_str).unwrap()
}

/// ts: classification approval includes the exact complete dispatched state and questions
#[tokio::test]
async fn the_approval_holds_the_complete_dispatched_payload() {
    let f = fixture();
    let state = json!({
        "first": "x".repeat(25_000), "last": "PRIVATE-LATE-FIELD\u{202e}", "html": "<script>private()</script>",
    });
    let request = with(classifier_request(), json!({ "state": state.clone() }));
    let details = classifier_approval_for(&request, Some("Research provider")).unwrap().to_value();
    assert_eq!(detail(&details, "providerLabel"), "Research provider");
    assert!(detail(&details, "stateJson").contains("PRIVATE-LATE-FIELD"));
    assert!(!detail(&details, "stateJson").contains('\u{202e}'));

    f.run("classify", request.clone()).await.unwrap();
    let sent = f.classifiers.context.lock().unwrap().clone().unwrap();
    assert_eq!(sent.state, aiden_json::parse(detail(&details, "stateJson")).unwrap());
    assert_eq!(sent.questions, aiden_json::parse(detail(&details, "questionsJson")).unwrap());
    let bytes = details.get("stateBytes").and_then(Value::as_f64);
    assert_eq!(bytes, Some(aiden_json::to_string(&state).len() as f64));

    let over = with(request, json!({ "state": { "data": "x".repeat(32_768) } }));
    assert!(classifier_approval_for(&over, None).unwrap_err().contains("size"));
}

/// ts: cross-provider operation accounting uses configured or built-in display names
#[tokio::test]
async fn accounting_uses_display_names() {
    let f = fixture();
    let ledger = Arc::new(Ledger::default());
    let label = |id: &str, _: Operation| {
        model_operation_provider_label(id, &[("fixture".into(), "Research team".into())], Some("Built-in name"))
    };
    let host = ModelToolsHost { provider_label: Some(Arc::new(label)), account: Some(ledger.clone()), ..f.host() };
    run(&tool(host, "classify"), classifier_request()).await.unwrap();
    let labels: Vec<_> = ledger.all().into_iter().map(|record| record.provider_label).collect();
    assert_eq!(labels, ["Research team"]);
    assert_eq!(model_operation_provider_label("builtin", &[], Some("Readable provider")), "Readable provider");
    assert_eq!(model_operation_provider_label("unknown", &[], None), "unknown");
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Answer {
    Allow,
    Deny,
    Cancel,
}

/// A real approval coordinator whose person answers every card with `answer` after `seen` checked
/// it, and the hook that asks it.
fn approval_hooks(
    answer: Answer,
    reason: &'static str,
    describe: impl Fn(&str, &Object) -> (String, Option<Value>) + Send + Sync + 'static,
    seen: impl Fn(&ToolApprovalPrompt) + Send + Sync + 'static,
) -> (Arc<dyn AgentHooks>, Arc<AtomicUsize>) {
    let displayed = Arc::new(AtomicUsize::new(0));
    let cards = displayed.clone();
    let (show, shown) = std::sync::mpsc::channel::<String>();
    let show = Mutex::new(show);
    let coordinator = ToolApprovalCoordinator::new(
        Box::new(move |prompt| {
            seen(prompt);
            cards.fetch_add(1, Ordering::SeqCst);
            show.lock().unwrap().send(prompt.approval_id.clone()).map_err(|error| error.to_string())
        }),
        None,
        None,
        None,
    );
    let person = coordinator.clone();
    std::thread::spawn(move || {
        for approval_id in shown {
            match answer {
                Answer::Cancel => person.cancel_stream("stream"),
                _ => assert!(person.decide_as_host(&approval_id, answer == Answer::Allow, None, true)),
            }
        }
    });
    let hooks = Approve(move |id: &str, name: &str, args: &Object| {
        let (summary, details) = describe(name, args);
        let approval = coordinator.request(
            ApprovalRequest {
                stream_id: "stream".into(),
                tool_call_id: id.into(),
                tool_name: name.into(),
                summary,
                details,
                ..ApprovalRequest::default()
            },
            None,
            None,
        );
        if approval.wait() == ApprovalOutcome::Allowed { Ok(()) } else { Err(reason) }
    });
    (Arc::new(hooks), displayed)
}

/// ts: denying or cancelling full classifier approval dispatches no provider request
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_classification_is_never_sent() {
    for answer in [Answer::Deny, Answer::Cancel] {
        let f = fixture();
        let model = FauxModel::new(vec![
            FauxStep::from(tool_reply(&[("call", "classify", classifier_request())])),
            FauxStep::from(text_reply("done")),
        ]);
        let (hooks, displayed) = approval_hooks(
            answer,
            "User did not approve classification",
            |_, args| {
                (
                    "Classification".to_owned(),
                    Some(classifier_approval_for(&Value::Object(args.clone()), None).unwrap().to_value()),
                )
            },
            |prompt| {
                let details = prompt.details.as_ref().unwrap();
                assert_eq!(detail(details, "kind"), "model-classification");
                let state = aiden_json::parse(detail(details, "stateJson")).unwrap();
                assert_eq!(Some(&state), classifier_request().get("state"));
            },
        );
        let harness = harness(&model, create_model_tools(f.host()), hooks);
        harness.prompt("classify").await.unwrap();
        assert_eq!(displayed.load(Ordering::SeqCst), 1);
        assert_eq!(f.classifiers.calls(), 0);
        harness.dispose();
    }
}

/// ts: long image prompts are disclosed before approval and dispatched only after Allow
#[tokio::test(flavor = "multi_thread")]
async fn long_prompts_are_disclosed_whole_before_dispatch() {
    let prompt = format!("{}PRIVATE-LATE-PROMPT\nEnd of exact prompt", "x".repeat(3000));
    for answer in [Answer::Allow, Answer::Deny, Answer::Cancel] {
        let f = fixture();
        let request = with(image_request(), json!({ "prompt": prompt.as_str() }));
        let model = FauxModel::new(vec![
            FauxStep::from(tool_reply(&[("call", "generate_image", request)])),
            FauxStep::from(text_reply("done")),
        ]);
        let (images, quoted) = (f.images.clone(), aiden_json::to_string(&Value::from(prompt.as_str())));
        let (hooks, displayed) = approval_hooks(
            answer,
            "User did not approve image generation",
            |name, args| (summarize_tool_call(name, &Value::Object(args.clone())), None),
            move |card| {
                assert_eq!(images.calls(), 0, "approval comes before any dispatch");
                assert!(card.summary.ends_with(&quoted), "the complete exact prompt can be read");
                assert!(card.summary.contains("fixture/image") && card.summary.contains("charges"));
            },
        );
        let harness = harness(&model, create_model_tools(f.host()), hooks);
        harness.prompt("generate image").await.unwrap();
        assert_eq!(displayed.load(Ordering::SeqCst), 1);
        assert_eq!(f.images.calls(), usize::from(answer == Answer::Allow));
        if answer == Answer::Allow {
            assert_eq!(f.images.sent(), [ImagesItem::Text(prompt.clone())]);
        }
        harness.dispose();
    }
}

/// ts: image operations use only the image registry and classification only the classifier registry
#[tokio::test]
async fn each_operation_uses_its_own_registry() {
    let images = Arc::new(FakeImages::new(vec![image_model("fal", "fal-ai/flux/schnell", "FLUX schnell", false)]));
    let classifiers = Arc::new(FakeClassifiers::new(&[("custom:llama", "qwen", "Qwen classifier")]));
    classifiers.set_stop(StopReason::Error);
    let ledger = Arc::new(Ledger::default());
    let host = ModelToolsHost {
        classifier_models: Some(classifiers.clone()),
        account: Some(ledger.clone()),
        ..ModelToolsHost::new(images.clone(), Arc::new(Staged::default()))
    };
    let listed = run(&tool(host.clone(), "list_operation_models"), json!({})).await.unwrap();
    let models = structured(&listed, "models");
    let field = |model: &Value, key: &str| model.get(key).and_then(Value::as_str).unwrap().to_owned();
    let names: Vec<_> = models
        .as_array()
        .unwrap()
        .iter()
        .map(|m| format!("{}:{}/{}", field(m, "type"), field(m, "provider"), field(m, "model")))
        .collect();
    assert_eq!(names, ["image:fal/fal-ai/flux/schnell", "classifier:custom:llama/qwen"]);

    // An image model only a chat provider has is never offered, nor can it be asked for.
    let generate = tool(host.clone(), "generate_image");
    let chat_only = json!({ "provider": "openrouter", "model": "chat-only-image", "prompt": "A fox" });
    let refused = run(&generate, chat_only).await.unwrap_err();
    assert!(refused.contains("Unknown image model") && refused.contains("Settings → Web & Media → Image Generation"));
    let fal = json!({ "provider": "fal", "model": "fal-ai/flux/schnell", "prompt": "A fox" });
    assert_eq!(run(&generate, fal).await.unwrap().is_error, None);
    assert_eq!((images.calls(), classifiers.calls()), (1, 0));

    let request = with(classifier_request(), json!({ "provider": "custom:llama", "model": "qwen" }));
    run(&tool(host, "classify"), request).await.unwrap();
    assert_eq!((images.calls(), classifiers.calls()), (1, 1));
    let billed: Vec<_> = ledger.all().into_iter().map(|record| (record.operation, record.provider)).collect();
    assert_eq!(billed, [(Operation::Image, "fal".to_owned()), (Operation::Classifier, "custom:llama".to_owned())]);
}

/// ts: the operations prompt names the default image model, or says where image keys are added
#[test]
fn the_prompt_names_the_default_model_or_the_settings() {
    let flux =
        DefaultImageModel { provider: "fal".into(), id: "fal-ai/flux/schnell".into(), name: "FLUX schnell".into() };
    let with_default = model_operations_system_prompt(Some(&flux), true);
    assert!(with_default.contains("Default image model: fal/fal-ai/flux/schnell (FLUX schnell)"));
    assert!(with_default.contains("Settings → Web & Media → Image Generation"));
    assert!(with_default.contains("classify"));
    let without = model_operations_system_prompt(None, true);
    assert!(!without.contains("Default image model"));
    assert!(without.contains("Add an image key in Settings → Web & Media → Image Generation."));
    assert!(!model_operations_system_prompt(None, false).to_lowercase().contains("classif"));
}

/// ts: without classifier models, only the image tools exist and listing is image-scoped
#[tokio::test]
async fn without_classifiers_only_the_image_tools_exist() {
    let images = Arc::new(FakeImages::new(vec![image_model("fal", "fal-ai/flux/schnell", "FLUX schnell", false)]));
    let host = ModelToolsHost {
        references: Some(Arc::new(Fixed { image: image(), cancel: None })),
        ..ModelToolsHost::new(images, Arc::new(Staged::default()))
    };
    let tools = create_model_tools(host);
    let mut names: Vec<_> = tools.iter().map(|tool| tool.name()).collect();
    names.sort_unstable();
    assert_eq!(names, ["generate_image", "list_image_references", "list_operation_models"]);
    let listed = run(&tools[0], json!({})).await.unwrap();
    assert_eq!(
        listed.structured_content,
        Some(json!({
            "models": [{
                "provider": "fal", "model": "fal-ai/flux/schnell", "label": "FLUX schnell", "type": "image",
                "acceptsReferenceImages": false,
            }],
            "truncated": false,
        }))
    );
    assert!(run(&tools[0], json!({ "type": "classifier" })).await.unwrap_err().contains("not available"));
}

/// ts: an image model without a key, or no image model at all, points to Settings → Image Generation
#[tokio::test]
async fn a_missing_key_points_to_the_settings() {
    let model = image_model("replicate", "black-forest-labs/flux-schnell", "FLUX", false);
    let images = Arc::new(FakeImages { keyless: vec!["replicate".into()], ..FakeImages::new(vec![model]) });
    let host = ModelToolsHost {
        classifier_models: Some(Arc::new(FakeClassifiers::new(&[]))),
        ..ModelToolsHost::new(images.clone(), Arc::new(Staged::default()))
    };
    let request = json!({ "provider": "replicate", "model": "black-forest-labs/flux-schnell", "prompt": "A fox" });
    let refused = run(&tool(host.clone(), "generate_image"), request).await.unwrap_err();
    assert!(refused.contains("no image key. Add an image key in Settings → Web & Media → Image Generation."));
    assert_eq!(images.calls(), 0);

    let list = tool(host, "list_operation_models");
    assert_eq!(
        run(&list, json!({ "type": "image" })).await.unwrap().structured_content,
        Some(json!({
            "models": [], "truncated": false,
            "imageSetup": "No image model is available. Add an image key in Settings → Web & Media → Image Generation.",
        }))
    );
    assert_eq!(
        run(&list, json!({ "type": "classifier" })).await.unwrap().structured_content,
        Some(json!({ "models": [], "truncated": false }))
    );
}

/// A workspace and canvas that record what they were given.
#[derive(Default)]
struct Files {
    saves: Mutex<Vec<(String, String)>>,
    placements: Mutex<Vec<Vec<SavedImage>>>,
    failure: Option<&'static str>,
    design_off: bool,
}

#[async_trait]
impl SaveImage for Files {
    async fn save(
        &self,
        path: &str,
        image: &ImageContent,
        _replace: bool,
        _signal: &CancelSignal,
    ) -> Result<String, SaveImageError> {
        self.saves.lock().unwrap().push((path.into(), image.data.clone()));
        self.failure.map_or_else(|| Ok(path.to_owned()), |failure| Err(SaveImageError::Failed(failure.into())))
    }
}

#[async_trait]
impl PlaceImages for Files {
    async fn place(&self, images: &[SavedImage], _signal: &CancelSignal) -> Result<Option<Vec<String>>, String> {
        self.placements.lock().unwrap().push(images.to_vec());
        Ok((!self.design_off).then(|| (1..=images.len()).map(|index| format!("frame-{index}")).collect()))
    }
}

fn saving(f: &Fixture, files: Files) -> (Arc<Files>, Arc<dyn AgentTool>) {
    let files = Arc::new(files);
    let host = ModelToolsHost { save: Some(files.clone()), place: Some(files.clone()), ..f.host() };
    (files, tool(host, "generate_image"))
}

/// ts: a generated image saved in the workspace and put on the canvas reports its path and frame
#[tokio::test]
async fn a_saved_and_placed_image_reports_both() {
    let f = fixture();
    let (files, generate) = saving(&f, Files::default());
    let args = with(image_request(), json!({ "savePath": "./design/assets/hero.png", "placeOnCanvas": true }));
    let result = run(&generate, args).await.unwrap();
    assert_eq!(result.is_error, None);
    assert_eq!(*files.saves.lock().unwrap(), [("design/assets/hero.png".to_owned(), PNG.to_owned())]);
    let placed = SavedImage { path: "design/assets/hero.png".into(), width: 1, height: 1 };
    assert_eq!(*files.placements.lock().unwrap(), [vec![placed]]);
    let text = text_of(&result);
    assert!(text.contains("Saved in the workspace as design/assets/hero.png."));
    assert!(text.contains("On the design canvas as frame frame-1."));
    assert_eq!(image_count(&result), 1, "the image is still shown in the chat");
}

/// ts: with design mode off the image is saved and the canvas left alone, and a failed save keeps what was paid for
#[tokio::test]
async fn design_mode_off_or_a_failed_save_keeps_the_image() {
    let f = fixture();
    let (_, generate) = saving(&f, Files { design_off: true, ..Files::default() });
    let args = with(image_request(), json!({ "savePath": "logo", "placeOnCanvas": true }));
    let text = text_of(&run(&generate, args).await.unwrap());
    let saved = text.find("Saved in the workspace as logo.png.").unwrap();
    assert!(text.find("Design mode is off").unwrap() > saved);

    let (files, generate) = saving(&f, Files { failure: Some("Path is outside the workspace."), ..Files::default() });
    let args = with(image_request(), json!({ "savePath": "hero.png", "placeOnCanvas": true }));
    let failed = run(&generate, args).await.unwrap();
    assert_eq!(failed.is_error, None);
    assert!(text_of(&failed).contains("Could not save hero.png: Path is outside the workspace."));
    assert_eq!(failed.usage, Some(usage()));
    assert!(files.placements.lock().unwrap().is_empty(), "nothing unsaved goes on the canvas");
}

/// ts: a save path that could never be written, or a canvas request without one, is refused before the paid request
#[tokio::test]
async fn an_unwritable_save_path_is_refused_before_dispatch() {
    let f = fixture();
    let (_, generate) = saving(&f, Files::default());
    // Outside or hidden folders, other file types, names ending in a space, and characters that are
    // invisible, reversing or unassigned outside a real emoji sequence. (A lone surrogate, which TS
    // also refuses, cannot exist in a Rust string.)
    for save_path in [
        "../outside.png",
        "/Users/person/hero.png",
        "C:\\art\\hero.png",
        "design/../../hero.png",
        "notes.txt",
        ".png",
        "",
        "a\u{0000}.png",
        ".ssh/id.png",
        ".git/hooks/pre-commit.png",
        "design/.hidden/hero.png",
        "~/hero.png",
        "~\\hero.png",
        "design/hero\u{202e}gnp.png",
        "design/he\u{2066}ro.png",
        "design/\nhero.png",
        "design/hero\u{0085}.png",
        "design/he\u{200b}ro.png",
        "design/he\u{200d}ro.png",
        "design/he\u{00ad}ro.png",
        "design/\u{feff}hero.png",
        "design/hero\u{2028}.png",
        "design/hero\u{2029}.png",
        "design/\u{3164}/hero.png",
        "design/he\u{115f}ro.png",
        "design/he\u{1160}ro.png",
        "design/he\u{ffa0}ro.png",
        "design/hero\u{fe0f}.png",
        "design/he\u{034f}ro.png",
        "design/hero\u{e0041}.png",
        "design/\u{2800}/hero.png",
        "design/hero\u{3000}.png",
        "design/\u{1f44d}\u{200d}.png",
        "design/\u{200d}\u{1f44d}.png",
        "design/a\u{200d}\u{1f44d}.png",
        "design/\u{1f44d}\u{200d}\u{200d}\u{1f44d}.png",
        "design/\u{00a9}\u{200d}\u{00ae}.png",
        "design/\u{2764}\u{200d}\u{1f525}.png",
        "design/hero\u{00a0}art.png",
        "design/hero\u{2009}art.png",
        "design/hero\u{202f}art.png",
        "design/hero\u{1680}art.png",
        "design/hero\u{e000}.png",
        "design/hero\u{f0000}.png",
        "design/hero\u{0378}.png",
        "design/hero\u{ffff}.png",
        "design/hero\u{fffc}.png",
        "design/hero\u{1fc00}.png",
        "design/\u{1fffd}.png",
        "design/\u{1f8ff}.png",
        "design/\u{1fc00}\u{fe0f}.png",
        "design/\u{1fc00}\u{fe0f}\u{200d}\u{1fc01}\u{fe0f}.png",
        "design/\u{1f44b}\u{1f3fd}\u{fe0f}.png",
        "design/\u{1f44b}\u{1f3fd}\u{fe0e}.png",
        "design/\u{1f468}\u{1f3fd}\u{fe0f}\u{200d}\u{1f4bb}.png",
        "design /hero.png",
        "design/hero ",
        "design/art/hero.png ",
        "design/ /hero.png",
    ] {
        let refused = run(&generate, with(image_request(), json!({ "savePath": save_path }))).await;
        assert!(refused.is_err(), "{save_path:?}");
    }
    let refused = run(&generate, with(image_request(), json!({ "placeOnCanvas": true }))).await;
    assert!(refused.unwrap_err().contains("placeOnCanvas needs savePath"));
    assert_eq!(f.images.calls(), 0);
}

/// ts: a save path in any script, or named with emoji sequences, is saved as written
#[tokio::test]
async fn a_save_path_in_any_script_is_saved_as_written() {
    let names = [
        "デザイン/ヒーロー.png",
        "디자인/표지.png",
        "تصميم/غلاف.png",
        "дизайн/обложка.png",
        "设计/封面",
        "design/naïve café.png",
        "design/\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}.png",
        "design/\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}.png",
        "design/\u{2764}\u{fe0f}\u{200d}\u{1f525}.png",
        "design/\u{1f44b}\u{1f3fd}.png",
        "design/\u{1f469}\u{200d}\u{1f4bb}.png",
        "design/\u{1f469}\u{1f3fd}\u{200d}\u{1f4bb}.png",
        "design/\u{1f3c3}\u{200d}\u{2640}\u{fe0f}.png",
        "design/my hero.png",
        "design/\u{1f44d}\u{1f3fd}.png",
        "design/\u{261d}\u{1f3fd}.png",
    ];
    let f = fixture();
    let (files, generate) = saving(&f, Files::default());
    for save_path in names {
        let result = run(&generate, with(image_request(), json!({ "savePath": save_path }))).await;
        assert_eq!(result.unwrap().is_error, None, "{save_path:?}");
    }
    let saved: Vec<String> = files.saves.lock().unwrap().iter().map(|(path, _)| path.clone()).collect();
    let expected = names.map(|name| if name.ends_with(".png") { name.to_owned() } else { format!("{name}.png") });
    assert_eq!(saved, expected);
}

/// ts: savePath and placeOnCanvas exist only for a chat whose host can save and place
#[tokio::test]
async fn saving_and_placing_exist_only_when_the_host_can() {
    let f = fixture();
    let offers = |tool: &Arc<dyn AgentTool>, name: &str| {
        tool.parameters().get("properties").and_then(|properties| properties.get(name)).is_some()
    };
    let plain = f.tool("generate_image");
    assert!(!offers(&plain, "savePath") && !offers(&plain, "placeOnCanvas"));
    run(&plain, with(image_request(), json!({ "savePath": "hero.png" }))).await.unwrap_err();
    assert_eq!(f.images.calls(), 0);

    let save_only = ModelToolsHost { save: Some(Arc::new(Files::default())), ..f.host() };
    let save_only = tool(save_only, "generate_image");
    assert!(offers(&save_only, "savePath") && !offers(&save_only, "placeOnCanvas"));
    let (_, both) = saving(&f, Files::default());
    assert!(offers(&both, "savePath") && offers(&both, "placeOnCanvas"));
}

/// The real workspace writer, so the test sees what lands on disk.
struct Workspace(std::path::PathBuf);

#[async_trait]
impl SaveImage for Workspace {
    async fn save(
        &self,
        path: &str,
        image: &ImageContent,
        replace: bool,
        _signal: &CancelSignal,
    ) -> Result<String, SaveImageError> {
        let options = BinaryWriteOptions { replace: Some(replace), signal: None };
        write_workspace_binary_file(&self.0, path, &STANDARD.decode(&image.data).unwrap(), options)
            .map_err(|error| SaveImageError::of_workspace(&error, replace))
    }
}

/// ts: only the file the approval named is replaced; another type or an extra image never overwrites a file
#[tokio::test]
async fn only_the_named_file_is_replaced() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("design")).unwrap();
    for name in ["hero.png", "hero-2.png", "logo.jpg"] {
        std::fs::write(root.join("design").join(name), "old").unwrap();
    }
    let f = fixture();
    let host = ModelToolsHost { save: Some(Arc::new(Workspace(root.clone()))), ..f.host() };
    let generate = tool(host, "generate_image");
    let read = |name: &str| std::fs::read(Path::new(&root).join("design").join(name)).unwrap();
    let png = STANDARD.decode(PNG).unwrap();
    let save = |path: &str| with(image_request(), json!({ "savePath": path }));

    f.images.set_output(vec![image(); 3]);
    let named = text_of(&run(&generate, save("design/hero.png")).await.unwrap());
    assert_eq!(read("hero.png"), png, "the named file is replaced");
    assert_eq!(read("hero-2.png"), b"old", "an extra image never overwrites an unnamed file");
    assert_eq!(read("hero-3.png"), png, "an extra image with a free name is saved");
    assert!(named.contains("Saved in the workspace as design/hero.png, design/hero-3.png."), "{named}");
    let kept = named.find("Did not save design/hero-2.png: a file is already there").unwrap();
    assert!(named[kept..].contains("Pass that path as savePath to replace it"));

    // A PNG asked for as logo.jpg becomes logo.png, a new file, and logo.jpg stays.
    f.images.set_output(vec![image()]);
    run(&generate, save("design/logo.jpg")).await.unwrap();
    assert_eq!(read("logo.jpg"), b"old");
    assert_eq!(read("logo.png"), png);
    // A savePath without an extension names no file to replace either.
    let bare = text_of(&run(&generate, save("design/hero")).await.unwrap());
    assert_eq!(read("hero.png"), png);
    assert!(bare.contains("Did not save design/hero.png: a file is already there"), "{bare}");
}

/// ts: the approval names the file that may be replaced and the new files other images become
#[test]
fn the_approval_names_the_files() {
    let named = describe_image_save("./design/hero.png");
    for part in [
        "\"design/hero.png\", replacing any file there",
        "\"design/hero.jpg\"",
        "\"design/hero-2.png\"",
        "never replaces one",
    ] {
        assert!(named.contains(part), "{named}");
    }
    let bare = describe_image_save("icons/star");
    assert!(!bare.contains("replacing"));
    assert!(bare.contains("new file \"icons/star.png\""));
    assert!(bare.contains("None of them replaces an existing file"));
}

/// ts: saved file names follow each image's real type and number the extra images
#[test]
fn saved_names_follow_the_real_type() {
    let paths = |path: &str, types: &[&str]| image_save_paths(path, types).unwrap();
    assert_eq!(
        paths("design/hero.png", &["image/png", "image/jpeg", "image/webp"]),
        ["design/hero.png", "design/hero-2.jpg", "design/hero-3.webp"]
    );
    assert_eq!(paths("photo.jpeg", &["image/jpeg"]), ["photo.jpeg"]);
    // The person's spelling stays when the type matches, so the named file is the one replaced.
    assert_eq!(paths("Hero.PNG", &["image/png", "image/png"]), ["Hero.PNG", "Hero-2.PNG"]);
    assert_eq!(paths("icons/star", &["image/gif"]), ["icons/star.gif"]);
    assert_eq!(check_image_save_path("design\\assets\\hero.webp").unwrap(), "design/assets/hero.webp");
}

/// The declarations the model reads are the ones Pi's TypeBox schemas serialize to.
#[test]
fn declarations_match_the_typescript_schemas() {
    let f = fixture();
    let fixed = Arc::new(Fixed { image: image(), cancel: None });
    let files = Arc::new(Files::default());
    let full =
        ModelToolsHost { references: Some(fixed), save: Some(files.clone()), place: Some(files.clone()), ..f.host() };
    let plain = ModelToolsHost::new(f.images.clone(), f.staged.clone());
    let save = ModelToolsHost { save: Some(files), ..plain.clone() };
    let expected = aiden_json::parse(include_str!("../fixtures/model_tools_declarations.json")).unwrap();
    for (name, host) in [("full", full), ("min", plain), ("save", save)] {
        let declared: Vec<Value> = create_model_tools(host)
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name(), "label": tool.label(), "description": tool.description(),
                    "codemode": tool.codemode() == Some(true),
                    "replay": if tool.replay() == Some(aiden_tools::seam::ReplayPolicy::Safe) { "safe" } else { "never" },
                    "parameters": tool.parameters().clone(),
                })
            })
            .collect();
        assert_eq!(Some(&Value::Array(declared)), expected.get(name), "{name}");
    }
}
