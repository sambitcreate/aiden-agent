//! On-device Form Fill runtime coordinator (`main/services/form-fill/runtime.ts`)
//! and specialist tool contract (`main/services/form-fill/tool.ts`).

use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use async_trait::async_trait;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::form_fill::artifacts::{
    FormFillArtifactStore, FormFillSupport, form_fill_package_path, is_form_fill_supported, verify_form_fill_package,
};
use crate::form_fill::batch::FormFillBatchResult;
use crate::form_fill::helper_client::{
    FormFillHelperClient, FormFillHelperError, FormFillHelperErrorCode, FormFillScoreResult,
};
use crate::form_fill::manifest::{FORM_FILL_MODEL_REVISION, form_fill_artifact_files};
use crate::form_fill::service::{
    FORM_FILL_TOOL_NAME, FormFillError, FormFillExecutionResult, FormFillRawScore, FormFillScorerLike, FormFillService,
};

/// Helper client interface consumed by [`FormFillRuntime`].
#[async_trait]
pub trait FormFillHelperClientLike: Send + Sync {
    /// Whether this client is poisoned and must be replaced.
    fn is_poisoned(&self) -> bool;

    /// Compiles an `.mlpackage` into `destination_directory`.
    async fn compile_model(
        &self,
        model_path: &str,
        destination_directory: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<String, FormFillHelperError>;

    /// Loads a compiled `.mlmodelc`.
    async fn load_model(&self, model_path: &str, cancel: Option<CancellationToken>) -> Result<(), FormFillHelperError>;

    /// Scores one element context against `options`.
    async fn score(
        &self,
        context: &str,
        options: &[String],
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillScoreResult, FormFillHelperError>;

    /// Gracefully shuts down the helper.
    async fn shutdown(&self);

    /// Immediately fails pending requests and kills the helper.
    fn dispose(&self);
}

#[async_trait]
impl FormFillHelperClientLike for FormFillHelperClient {
    fn is_poisoned(&self) -> bool {
        self.is_poisoned()
    }

    async fn compile_model(
        &self,
        model_path: &str,
        destination_directory: &str,
        cancel: Option<CancellationToken>,
    ) -> Result<String, FormFillHelperError> {
        FormFillHelperClient::compile_model(self, model_path, destination_directory, cancel).await
    }

    async fn load_model(&self, model_path: &str, cancel: Option<CancellationToken>) -> Result<(), FormFillHelperError> {
        FormFillHelperClient::load_model(self, model_path, cancel).await.map(|_| ())
    }

    async fn score(
        &self,
        context: &str,
        options: &[String],
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillScoreResult, FormFillHelperError> {
        FormFillHelperClient::score(self, context, options, cancel).await
    }

    async fn shutdown(&self) {
        FormFillHelperClient::shutdown(self).await;
    }

    fn dispose(&self) {
        FormFillHelperClient::dispose(self);
    }
}

/// Package verifier returning `None` when valid or `Some(reason)` when invalid.
pub type FormFillPackageVerifier = Arc<dyn Fn(&Path) -> Option<String> + Send + Sync>;

/// Dependencies for [`FormFillRuntime`].
pub struct FormFillRuntimeDeps {
    /// Factory that creates a fresh helper client when needed.
    pub client_factory: Arc<dyn Fn() -> Arc<dyn FormFillHelperClientLike> + Send + Sync>,
    /// Platform/arch/OS support check.
    pub supported: Arc<dyn Fn() -> FormFillSupport + Send + Sync>,
    /// Package verifier returning `None` when valid or `Some(reason)` when invalid.
    pub verify_package: FormFillPackageVerifier,
}

impl FormFillRuntimeDeps {
    /// Default macOS Apple-silicon support check and pinned manifest verifier.
    #[must_use]
    pub fn with_defaults(
        client_factory: Arc<dyn Fn() -> Arc<dyn FormFillHelperClientLike> + Send + Sync>,
        platform: &'static str,
        arch: &'static str,
        os_release: String,
    ) -> Self {
        Self {
            client_factory,
            supported: Arc::new(move || is_form_fill_supported(platform, arch, &os_release)),
            verify_package: Arc::new(|root| verify_form_fill_package(root, &form_fill_artifact_files())),
        }
    }
}

/// Settled result of one preparation (`Promise<void>`), shared by every waiter.
type PrepResult = Option<Result<(), FormFillHelperError>>;

struct RuntimeState {
    client: Option<Arc<dyn FormFillHelperClientLike>>,
    compiled: Option<String>,
    /// In-flight or settled preparation (`this.preparation`): id + shared result.
    preparation: Option<(u64, watch::Receiver<PrepResult>)>,
    next_preparation: u64,
    /// In-flight graceful shutdown (`this.stopping`).
    stopping: Option<watch::Receiver<bool>>,
    lifecycle: CancellationToken,
}

struct RuntimeInner {
    artifacts: Arc<FormFillArtifactStore>,
    deps: FormFillRuntimeDeps,
    state: Mutex<RuntimeState>,
}

/// Coordinator for the on-device Form Fill runtime: artifact verification plus
/// warm helper process (`FormFillRuntime`).
pub struct FormFillRuntime {
    inner: Arc<RuntimeInner>,
}

fn cancelled_error() -> FormFillHelperError {
    FormFillHelperError::new(FormFillHelperErrorCode::Cancelled, "Form fill cancelled.")
}

fn stopping_error() -> FormFillHelperError {
    FormFillHelperError::new(FormFillHelperErrorCode::Cancelled, "The form-fill runtime is stopping.")
}

/// `bound.throwIfAborted()` for `AbortSignal.any([signal, lifecycle])`.
fn check_aborted(cancel: Option<&CancellationToken>, lifecycle: &CancellationToken) -> Result<(), FormFillHelperError> {
    if lifecycle.is_cancelled() || cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(cancelled_error());
    }
    Ok(())
}

/// Resolves when the caller's signal or the runtime lifecycle aborts.
async fn bound_cancelled(cancel: Option<&CancellationToken>, lifecycle: &CancellationToken) {
    match cancel {
        Some(c) => tokio::select! {
            () = c.cancelled() => {}
            () = lifecycle.cancelled() => {}
        },
        None => lifecycle.cancelled().await,
    }
}

/// Awaits a shared preparation result; a dropped sender reads as cancelled.
async fn await_preparation(mut rx: watch::Receiver<PrepResult>) -> Result<(), FormFillHelperError> {
    loop {
        if let Some(res) = rx.borrow_and_update().clone() {
            return res;
        }
        if rx.changed().await.is_err() {
            return rx.borrow().clone().unwrap_or_else(|| Err(cancelled_error()));
        }
    }
}

impl RuntimeInner {
    fn lock(&self) -> std::sync::MutexGuard<'_, RuntimeState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `getClient()`: replaces a missing or poisoned client and drops its preparation.
    fn get_client_locked(&self, s: &mut RuntimeState) -> Arc<dyn FormFillHelperClientLike> {
        if let Some(existing) = s.client.as_ref()
            && !existing.is_poisoned()
        {
            return Arc::clone(existing);
        }
        if let Some(old) = s.client.take() {
            old.dispose();
        }
        s.preparation = None;
        let fresh = (self.deps.client_factory)();
        s.client = Some(Arc::clone(&fresh));
        fresh
    }

    fn get_client(&self) -> Arc<dyn FormFillHelperClientLike> {
        let mut s = self.lock();
        self.get_client_locked(&mut s)
    }

    /// `prepare(client, lifecycle)`: compile once, then load (one transport/timeout retry).
    async fn prepare(
        &self,
        client: Arc<dyn FormFillHelperClientLike>,
        lifecycle: CancellationToken,
    ) -> Result<(), FormFillHelperError> {
        let compiled = self.compiled_model_path(&lifecycle).await?;
        check_aborted(None, &lifecycle)?;
        match client.load_model(&compiled, Some(lifecycle.clone())).await {
            Ok(()) => Ok(()),
            Err(err) => {
                check_aborted(None, &lifecycle)?;
                if matches!(err.code, FormFillHelperErrorCode::Transport | FormFillHelperErrorCode::Timeout) {
                    client.dispose();
                    let next = (self.deps.client_factory)();
                    self.lock().client = Some(Arc::clone(&next));
                    return next.load_model(&compiled, Some(lifecycle)).await;
                }
                Err(err)
            }
        }
    }

    /// Compile-once cache: `<rootDir>.compiled/<revision>/<package>.mlmodelc`. Generated files
    /// never enter the manifest-verified source tree.
    async fn compiled_model_path(&self, lifecycle: &CancellationToken) -> Result<String, FormFillHelperError> {
        let package_path = form_fill_package_path(self.artifacts.root_dir());
        let compiled_dir = self.artifacts.compiled_dir().join(FORM_FILL_MODEL_REVISION);
        if let Some(existing) = self.lock().compiled.clone() {
            return Ok(existing);
        }
        // Never trust compiled bytes left by an earlier process.
        drop(tokio::fs::remove_dir_all(self.artifacts.compiled_dir()).await);
        check_aborted(None, lifecycle)?;
        let compiled = self
            .get_client()
            .compile_model(&package_path.to_string_lossy(), &compiled_dir.to_string_lossy(), Some(lifecycle.clone()))
            .await?;
        check_aborted(None, lifecycle)?;
        self.lock().compiled = Some(compiled.clone());
        Ok(compiled)
    }
}

impl FormFillRuntime {
    /// Constructs a Form Fill runtime coordinator.
    #[must_use]
    pub fn new(artifacts: Arc<FormFillArtifactStore>, deps: FormFillRuntimeDeps) -> Self {
        Self {
            inner: Arc::new(RuntimeInner {
                artifacts,
                deps,
                state: Mutex::new(RuntimeState {
                    client: None,
                    compiled: None,
                    preparation: None,
                    next_preparation: 0,
                    stopping: None,
                    lifecycle: CancellationToken::new(),
                }),
            }),
        }
    }

    /// Backing artifact store.
    #[must_use]
    pub fn artifacts(&self) -> &Arc<FormFillArtifactStore> {
        &self.inner.artifacts
    }

    /// Ensures the downloaded package verifies, then warms the helper with the
    /// process-owned compiled bundle (`ensureReady`). Preparation is shared by every caller and
    /// bound to the runtime lifecycle, so one caller's cancellation never cancels it for others.
    pub async fn ensure_ready(&self, cancel: Option<CancellationToken>) -> Result<(), FormFillHelperError> {
        let inner = &self.inner;
        let lifecycle = {
            let s = inner.lock();
            if s.stopping.is_some() {
                return Err(stopping_error());
            }
            s.lifecycle.clone()
        };
        check_aborted(cancel.as_ref(), &lifecycle)?;
        let support = (inner.deps.supported)();
        if !support.supported {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::Unavailable,
                support.reason.unwrap_or_else(|| "Form fill is unsupported.".to_owned()),
            ));
        }
        let failure = (inner.deps.verify_package)(inner.artifacts.root_dir());
        check_aborted(cancel.as_ref(), &lifecycle)?;
        if let Some(reason) = failure {
            return Err(FormFillHelperError::new(
                FormFillHelperErrorCode::ArtifactUnavailable,
                format!("The form-fill model is not usable: {reason}"),
            ));
        }
        let preparation = {
            let mut s = inner.lock();
            let client = inner.get_client_locked(&mut s);
            if let Some((_, rx)) = &s.preparation {
                rx.clone()
            } else {
                s.next_preparation += 1;
                let id = s.next_preparation;
                let (tx, rx) = watch::channel(None);
                s.preparation = Some((id, rx.clone()));
                let prep_lifecycle = s.lifecycle.clone();
                let task_inner = Arc::clone(inner);
                tokio::spawn(async move {
                    let res = task_inner.prepare(client, prep_lifecycle).await;
                    if res.is_err() {
                        let mut s = task_inner.lock();
                        if s.preparation.as_ref().is_some_and(|(current, _)| *current == id) {
                            s.preparation = None;
                        }
                    }
                    drop(tx.send(Some(res)));
                });
                rx
            }
        };
        tokio::select! {
            biased;
            () = bound_cancelled(cancel.as_ref(), &lifecycle) => return Err(cancelled_error()),
            res = await_preparation(preparation) => res?,
        }
        check_aborted(cancel.as_ref(), &lifecycle)
    }

    /// Scores one element context against `options` (`score`).
    pub async fn score(
        &self,
        context: &str,
        options: &[String],
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillScoreResult, FormFillHelperError> {
        let lifecycle = self.inner.lock().lifecycle.clone();
        let bound = child_token(&lifecycle, cancel.as_ref());
        self.ensure_ready(Some(bound.clone())).await?;
        check_aborted(Some(&bound), &lifecycle)?;
        let client = self.inner.get_client();
        match client.score(context, options, Some(bound.clone())).await {
            Ok(result) => Ok(result),
            Err(err) if err.code == FormFillHelperErrorCode::ModelNotLoaded => {
                // Helper restarted or lost state — reload once, then fail closed.
                self.inner.lock().preparation = None;
                self.ensure_ready(Some(bound.clone())).await?;
                self.inner.get_client().score(context, options, Some(bound)).await
            }
            Err(err) => Err(err),
        }
    }

    /// App quit: kill the helper now instead of waiting for an in-flight compile
    /// or load (`dispose`). The runtime stays closed afterwards.
    pub fn dispose(&self) {
        let client = {
            let mut s = self.inner.lock();
            s.lifecycle.cancel();
            s.compiled = None;
            s.preparation = None;
            s.client.take()
        };
        if let Some(c) = client {
            c.dispose();
        }
    }

    /// Graceful shutdown (`shutdown`): aborts the lifecycle, waits for any in-flight
    /// preparation to settle, shuts the helper down, then resets so later calls start cleanly.
    ///
    /// As in TypeScript, the lifecycle aborts when this is called; the returned future resolves
    /// once the shutdown finished. Concurrent calls join the same shutdown.
    pub fn shutdown(&self) -> impl std::future::Future<Output = ()> + Send + use<> {
        let stopping = {
            let mut s = self.inner.lock();
            if let Some(rx) = &s.stopping {
                rx.clone()
            } else {
                s.lifecycle.cancel();
                let pending = s.preparation.as_ref().map(|(_, rx)| rx.clone());
                let (tx, rx) = watch::channel(false);
                s.stopping = Some(rx.clone());
                let inner = Arc::clone(&self.inner);
                tokio::spawn(async move {
                    if let Some(pending) = pending {
                        drop(await_preparation(pending).await);
                    }
                    let client = inner.lock().client.clone();
                    if let Some(client) = client {
                        client.shutdown().await;
                    }
                    {
                        let mut s = inner.lock();
                        s.client = None;
                        s.compiled = None;
                        s.preparation = None;
                        s.lifecycle = CancellationToken::new();
                        s.stopping = None;
                    }
                    tx.send_replace(true);
                });
                rx
            }
        };
        async move {
            let mut stopping = stopping;
            drop(stopping.wait_for(|done| *done).await);
        }
    }
}

#[async_trait]
impl FormFillScorerLike for FormFillRuntime {
    async fn score(
        &self,
        context: &str,
        options: &[String],
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillRawScore, FormFillError> {
        let res = FormFillRuntime::score(self, context, options, cancel)
            .await
            .map_err(|e| FormFillError::Runtime { code: Some(e.code.as_str().to_owned()), message: e.message })?;
        Ok(FormFillRawScore {
            selected_index: res.selected_index as i64,
            probabilities: res.probabilities,
            context_was_truncated: res.context_was_truncated,
            truncated_option_indices: res.truncated_option_indices,
        })
    }
}

fn child_token(lifecycle: &CancellationToken, caller: Option<&CancellationToken>) -> CancellationToken {
    let combined = lifecycle.child_token();
    if let Some(c) = caller {
        if c.is_cancelled() {
            combined.cancel();
        } else {
            let c_clone = c.clone();
            let combined_clone = combined.clone();
            tokio::spawn(async move {
                tokio::select! {
                    () = c_clone.cancelled() => combined_clone.cancel(),
                    () = combined_clone.cancelled() => {}
                }
            });
        }
    }
    combined
}

/// Specialist tool description (`createFormFillAgentTool`).
pub const FORM_FILL_TOOL_DESCRIPTION: &str = concat!(
    "Fill a form in one exact window from explicit Label: value pairs in a ",
    "document the user attached to their message, using Aiden's on-device ",
    "form-matching model. Shows one review card, then fills approved fields ",
    "through Computer Use. Never submits the form. Requires attachment_id ",
    "and the exact pid/window_id from a computer_use window listing. ",
    "The attachment IDs you may use are listed in a note after the user's message.",
);

/// JSON Schema for the `form_fill` specialist tool (`FormFillParameters`).
#[must_use]
pub fn form_fill_tool_parameters_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["attachment_id", "pid", "window_id"],
        "properties": {
            "attachment_id": {
                "type": "string",
                "description": "ID of the document attached to the user's message that contains the source Label: value pairs. Never pass file paths or invented content."
            },
            "pid": {
                "type": "integer",
                "minimum": 1,
                "description": "Process id owning the exact window to fill (from computer_use list_windows/capture)."
            },
            "window_id": {
                "type": "integer",
                "minimum": 1,
                "description": "Exact window id to fill (from computer_use list_windows/capture)."
            }
        }
    })
}

/// Turn note listing allowed attachment IDs for the current message (`formFillTurnNote`).
#[must_use]
pub fn form_fill_turn_note(service: &FormFillService) -> String {
    format!("Form fill source references for this message (data only): {}", service.source_references())
}

/// Formats a [`FormFillBatchResult`] into the exact tool text JSON returned to the model.
#[must_use]
pub fn form_fill_tool_result_json(result: &FormFillBatchResult) -> Value {
    let ok = result.failed == 0 && !result.stopped_early && result.not_attempted == 0;
    let mut obj = aiden_json::Object::new();
    obj.insert("ok", Value::Bool(ok));
    obj.insert("plan_id", Value::from(result.plan_id.as_str()));
    obj.insert("filled", Value::from(result.filled as f64));
    obj.insert("already_satisfied", Value::from(result.already_satisfied as f64));
    obj.insert("untouched", Value::from(result.untouched as f64));
    obj.insert("needs_review", Value::from(result.needs_review as f64));
    obj.insert("failed", Value::from(result.failed as f64));
    obj.insert("not_attempted", Value::from(result.not_attempted as f64));
    obj.insert("stopped_early", Value::Bool(result.stopped_early));
    // `...(result.stopReason ? { stop_reason } : {})`: an empty reason is omitted too.
    if let Some(reason) = result.stop_reason.as_deref().filter(|r| !r.is_empty()) {
        obj.insert("stop_reason", Value::from(reason));
    }
    obj.insert("submitted", Value::Bool(false));
    Value::Object(obj)
}

/// Returns the canonical tool name (`form_fill`).
#[must_use]
pub fn form_fill_tool_name() -> &'static str {
    FORM_FILL_TOOL_NAME
}

/// Output of one `form_fill` tool call: the JSON text part and the full result details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFillToolOutput {
    /// `content[0].text`: the [`form_fill_tool_result_json`] payload, serialized.
    pub text: String,
    /// `details`: the batch result plus its source document.
    pub details: FormFillExecutionResult,
}

/// The `form_fill` specialist tool bound to one generation's service (`createFormFillAgentTool`).
/// It references only a current attachment and an exact bound window; it accepts no entities,
/// values, or free text from the model.
pub struct FormFillAgentTool<'a> {
    service: &'a FormFillService,
}

impl FormFillAgentTool<'_> {
    /// Tool name (`form_fill`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        FORM_FILL_TOOL_NAME
    }

    /// Display label.
    #[must_use]
    pub fn label(&self) -> &'static str {
        "Form Fill"
    }

    /// Model-facing description; identical for every message.
    #[must_use]
    pub fn description(&self) -> &'static str {
        FORM_FILL_TOOL_DESCRIPTION
    }

    /// JSON Schema for the tool parameters.
    #[must_use]
    pub fn parameters(&self) -> Value {
        form_fill_tool_parameters_schema()
    }

    /// Runs the approved batch and reports it; never reports an interrupted batch as success.
    pub async fn execute(
        &self,
        tool_call_id: &str,
        params: &Value,
        cancel: Option<CancellationToken>,
    ) -> Result<FormFillToolOutput, FormFillError> {
        let result = self.service.execute(tool_call_id, params, cancel).await?;
        let text = aiden_json::to_string(&form_fill_tool_result_json(&result.batch));
        Ok(FormFillToolOutput { text, details: result })
    }
}

/// Builds the `form_fill` tool for `service` (`createFormFillAgentTool`).
#[must_use]
pub fn create_form_fill_agent_tool(service: &FormFillService) -> FormFillAgentTool<'_> {
    FormFillAgentTool { service }
}
