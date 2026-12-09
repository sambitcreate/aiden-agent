//! The speech worker's engines behind [`LocalSpeechWorkerEngine`]: transcribe.cpp for GGUF
//! models (`createTranscribeCppEngine` as `createRoutedSpeechEngine`'s second engine) and the
//! sherpa-onnx slot, with `failureCode`'s mapping from an engine error to a wire code
//! (`main/services/local-speech-worker-core.ts`, `local-speech-worker.ts`).

use crate::local_speech::catalog::{SpeechModelFamily, SpeechModelSpec};
use crate::local_speech::engine::{EngineTranscribeRequest, EngineTranscribeResult, SpeechEngine, SpeechEngineError};
use crate::local_speech::transcribe_cpp::{
    StreamFeedText, StreamStartRequest, TranscribeCppEngine, TranscribeCppError,
};
use crate::local_speech::worker_core::{LocalSpeechWorkerEngine, WorkerEngineError, WorkerEngineStatus};

/// Which request failed, for `failureCode` (`kind === "transcribe" || kind.startsWith("stream")`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestKind {
    Load,
    Decode,
}

/// `failureCode`: missing model, unavailable engine, else `decode-failed` for a decode (a load
/// failure carries no code, which the wire writes as an empty string).
fn gguf_failure(engine: &mut TranscribeCppEngine, err: &TranscribeCppError, kind: RequestKind) -> WorkerEngineError {
    let code = match err {
        TranscribeCppError::ModelMissing(_) => "model-missing",
        TranscribeCppError::EngineUnavailable(_) => "engine-unavailable",
        _ if !engine.status().ready => "engine-unavailable",
        _ if kind == RequestKind::Decode => "decode-failed",
        _ => "",
    };
    let message = match err {
        TranscribeCppError::EngineUnavailable(reason) => {
            format!("The transcribe.cpp voice engine failed to load: {reason}")
        }
        TranscribeCppError::StreamLost => "The live transcription stream ended early.".to_owned(),
        other => other.to_string(),
    };
    WorkerEngineError::new(code, message)
}

impl LocalSpeechWorkerEngine for TranscribeCppEngine {
    fn status(&mut self, _family: Option<SpeechModelFamily>) -> WorkerEngineStatus {
        let status = TranscribeCppEngine::status(self);
        WorkerEngineStatus { ready: status.ready, error: status.error }
    }

    fn load(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        _language: Option<&str>,
    ) -> Result<u64, WorkerEngineError> {
        TranscribeCppEngine::load(self, spec, model_directory)
            .map_err(|err| gguf_failure(self, &err, RequestKind::Load))
    }

    fn transcribe(&mut self, request: &EngineTranscribeRequest) -> Result<EngineTranscribeResult, WorkerEngineError> {
        TranscribeCppEngine::transcribe(self, request).map_err(|err| gguf_failure(self, &err, RequestKind::Decode))
    }

    fn release(&mut self) {
        TranscribeCppEngine::release(self);
    }

    fn stream_start(&mut self, request: &StreamStartRequest) -> Result<(), WorkerEngineError> {
        TranscribeCppEngine::stream_start(self, request).map_err(|err| gguf_failure(self, &err, RequestKind::Decode))
    }

    fn stream_feed(&mut self, stream_id: &str, samples: &[f32]) -> Result<StreamFeedText, WorkerEngineError> {
        TranscribeCppEngine::stream_feed(self, stream_id, samples)
            .map_err(|err| gguf_failure(self, &err, RequestKind::Decode))
    }

    fn stream_finalize(&mut self, stream_id: &str) -> Result<EngineTranscribeResult, WorkerEngineError> {
        TranscribeCppEngine::stream_finalize(self, stream_id)
            .map_err(|err| gguf_failure(self, &err, RequestKind::Decode))
    }
}

/// The sherpa-onnx engine behind the worker; `load` reports why it cannot run when the native
/// module is missing (`loadSherpa`'s cached "On-device engine failed to load: …").
pub struct SherpaWorkerEngine {
    engine: Option<SpeechEngine>,
    unavailable: Option<String>,
}

impl SherpaWorkerEngine {
    /// A worker engine over a loaded sherpa-onnx backend.
    #[must_use]
    pub fn new(engine: SpeechEngine) -> Self {
        Self { engine: Some(engine), unavailable: None }
    }

    /// The sherpa-onnx module failed to load; every request reports `reason`.
    #[must_use]
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self { engine: None, unavailable: Some(format!("On-device engine failed to load: {}", reason.into())) }
    }

    fn engine(&mut self) -> Result<&mut SpeechEngine, WorkerEngineError> {
        match (&mut self.engine, &self.unavailable) {
            (Some(engine), _) => Ok(engine),
            (None, reason) => Err(WorkerEngineError::new(
                "engine-unavailable",
                reason.clone().unwrap_or_else(|| "On-device engine failed to load.".to_owned()),
            )),
        }
    }
}

fn sherpa_failure(err: SpeechEngineError, kind: RequestKind) -> WorkerEngineError {
    let code = match &err {
        SpeechEngineError::ModelMissing(_) => "model-missing",
        SpeechEngineError::EngineUnavailable(_) => "engine-unavailable",
        _ if kind == RequestKind::Decode => "decode-failed",
        _ => "",
    };
    WorkerEngineError::new(code, err.to_string())
}

impl LocalSpeechWorkerEngine for SherpaWorkerEngine {
    fn status(&mut self, _family: Option<SpeechModelFamily>) -> WorkerEngineStatus {
        match &self.unavailable {
            Some(reason) => WorkerEngineStatus { ready: false, error: Some(reason.clone()) },
            None => WorkerEngineStatus { ready: true, error: None },
        }
    }

    fn load(
        &mut self,
        spec: &SpeechModelSpec,
        model_directory: &str,
        language: Option<&str>,
    ) -> Result<u64, WorkerEngineError> {
        self.engine()?.load(spec, model_directory, language).map_err(|err| sherpa_failure(err, RequestKind::Load))
    }

    fn transcribe(&mut self, request: &EngineTranscribeRequest) -> Result<EngineTranscribeResult, WorkerEngineError> {
        if request.samples.is_empty() {
            return Ok(EngineTranscribeResult { text: String::new(), language: None, decode_ms: 0 });
        }
        self.engine()?.transcribe(request).map_err(|err| sherpa_failure(err, RequestKind::Decode))
    }

    fn release(&mut self) {
        if let Some(engine) = &mut self.engine {
            engine.release();
        }
    }
}
