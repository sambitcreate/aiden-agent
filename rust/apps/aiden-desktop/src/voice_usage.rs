//! Usage accounting for everything that transcribes recorded audio (`recordTranscription` in
//! `main/services/transcription.ts` and its on-device counterparts).
//!
//! Recording is best effort: a transcript never fails, and never waits on the window's thread,
//! because its usage could not be saved.

use std::sync::Arc;

use aiden_json::Value;
use aiden_limits::usage_accounting::{
    AccountingProvider, gemini_transcription_tokens, local_transcription_usage_record, openai_transcription_tokens,
    transcription_usage_record,
};
use aiden_limits::usage_store::{UsageRequestRecord, UsageRequestStatus, UsageStore, UsageTokens};
use aiden_voice::budget::VoiceProviderResolution;
use aiden_voice::transcription::{
    CloudTranscription, CloudTranscriptionInput, GEMINI_LIVE_TRANSCRIPTION_MODEL, GEMINI_TRANSCRIPTION_MODEL,
    resolve_cloud_voice_model, transcribe_gemini_with_usage, transcribe_openai_with_usage,
};

use crate::app::App;

/// Counts one dictation's transcription requests against the provider it was resolved to.
#[derive(Clone)]
pub struct VoiceUsage {
    store: Arc<UsageStore>,
    /// The stored cloud provider; `None` for on-device dictation.
    provider: Option<AccountingProvider>,
}

impl VoiceUsage {
    /// Counts into `store`, cloud requests under `provider`.
    #[must_use]
    pub fn new(store: Arc<UsageStore>, provider: Option<AccountingProvider>) -> Self {
        Self { store, provider }
    }

    /// For the provider `voice` resolved to, under the label it is saved with.
    #[must_use]
    pub fn for_voice(s: &App, voice: Option<&VoiceProviderResolution>) -> Self {
        let provider = match voice {
            Some(VoiceProviderResolution::ReadyCloud { provider: "gemini", .. }) => {
                stored_provider(s, aiden_shared::google_provider::GOOGLE_PROVIDER_ID)
            }
            Some(VoiceProviderResolution::ReadyCloud { .. }) => stored_provider(s, "openai"),
            _ => None,
        };
        Self::new(Arc::clone(&s.services.limits.usage), provider)
    }

    /// Saves one record. Accounting never interrupts dictation.
    pub fn record(&self, record: &UsageRequestRecord) {
        drop(self.store.record(record));
    }

    /// Transcribes with OpenAI, counting the request whatever its outcome.
    ///
    /// # Errors
    /// As [`transcribe_openai_with_usage`].
    pub fn transcribe_openai(
        &self,
        base_url: &str,
        api_key: &str,
        input: &CloudTranscriptionInput<'_>,
    ) -> Result<String, String> {
        let result = transcribe_openai_with_usage(base_url, api_key, input);
        self.count(&resolve_cloud_voice_model("openai", input.model), result, openai_transcription_tokens)
    }

    /// Transcribes with Gemini, counting the request whatever its outcome.
    ///
    /// # Errors
    /// As [`transcribe_gemini_with_usage`].
    pub fn transcribe_gemini(
        &self,
        endpoint: &str,
        api_key: &str,
        input: &CloudTranscriptionInput<'_>,
    ) -> Result<String, String> {
        let result = transcribe_gemini_with_usage(endpoint, api_key, input);
        self.count(GEMINI_TRANSCRIPTION_MODEL, result, gemini_transcription_tokens)
    }

    /// Counts a cloud request that failed without producing a response (e.g. cancelled in flight).
    pub fn record_cloud_failed(&self, model: &str) {
        self.cloud(model, UsageRequestStatus::Failed, None);
    }

    /// Counts a finished OpenAI cloud transcription result.
    pub fn record_openai_result(&self, model: &str, result: &Result<CloudTranscription, String>) {
        self.record_cloud_result(model, result, openai_transcription_tokens);
    }

    /// Counts a finished Gemini cloud transcription result.
    pub fn record_gemini_result(&self, result: &Result<CloudTranscription, String>) {
        self.record_cloud_result(GEMINI_TRANSCRIPTION_MODEL, result, gemini_transcription_tokens);
    }

    fn count(
        &self,
        model: &str,
        result: Result<CloudTranscription, String>,
        tokens: fn(&Value) -> Option<UsageTokens>,
    ) -> Result<String, String> {
        self.record_cloud_result(model, &result, tokens);
        result.map(|done| done.text)
    }

    fn record_cloud_result(
        &self,
        model: &str,
        result: &Result<CloudTranscription, String>,
        tokens: fn(&Value) -> Option<UsageTokens>,
    ) {
        match result {
            Ok(done) => self.cloud(model, UsageRequestStatus::Completed, done.usage.as_ref().and_then(tokens)),
            Err(_) => self.cloud(model, UsageRequestStatus::Failed, None),
        }
    }

    fn cloud(&self, model: &str, status: UsageRequestStatus, tokens: Option<UsageTokens>) {
        if let Some(provider) = &self.provider {
            self.record(&transcription_usage_record(provider, model, status, tokens));
        }
    }

    /// Counts a Gemini Live session that ended, off the window's thread. `usage` is the last
    /// `usageMetadata` the session reported.
    pub fn live_ended(self, status: UsageRequestStatus, usage: Option<Value>) {
        std::thread::spawn(move || {
            let tokens = usage.as_ref().and_then(gemini_transcription_tokens);
            self.cloud(GEMINI_LIVE_TRANSCRIPTION_MODEL, status, tokens);
        });
    }

    /// Counts one on-device transcription by its result.
    pub fn on_device<T, E>(&self, model_id: &str, result: &Result<T, E>) {
        let status = if result.is_ok() { UsageRequestStatus::Completed } else { UsageRequestStatus::Failed };
        self.record(&local_transcription_usage_record(model_id, status));
    }
}

fn stored_provider(s: &App, id: &str) -> Option<AccountingProvider> {
    let provider = s.services.provider_services.providers.get(id)?;
    Some(AccountingProvider {
        id: provider.id,
        label: provider.label,
        base_url: provider.base_url,
        deployment: provider.deployment,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    use aiden_limits::usage_store::{UsageDatabase, UsagePersistence, UsageStoreOptions};

    use super::*;

    #[derive(Default)]
    struct MemoryPersistence(Mutex<Option<UsageDatabase>>);

    impl UsagePersistence for MemoryPersistence {
        fn load(&self) -> Result<Option<Value>, String> {
            Ok(None)
        }
        fn save(&self, database: &UsageDatabase) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(database.clone());
            Ok(())
        }
    }

    fn loopback_server(replies: Vec<(u16, String)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for (status, body) in replies {
                let Ok((mut stream, _)) = listener.accept() else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                drop(reader.read_exact(&mut vec![0; length]));
                drop(write!(
                    stream,
                    "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ));
            }
        });
        origin
    }

    fn test_input(model: Option<&str>) -> CloudTranscriptionInput<'_> {
        CloudTranscriptionInput {
            bytes: b"RIFF",
            mime_type: "audio/wav",
            model,
            language: None,
            vocabulary: &[],
            budget_ms: Some(5_000),
        }
    }

    #[test]
    fn gemini_one_shot_failure_and_reported_tokens_record_under_google_provider() {
        let endpoint = loopback_server(vec![
            (500, r#"{"error":{"message":"upstream failed"}}"#.to_owned()),
            (
                200,
                r#"{"steps":[{"type":"model_output","content":[{"type":"text","text":"hello"}]}],"usage":{"total_input_tokens":100,"total_cached_tokens":30,"total_output_tokens":30,"total_thought_tokens":10,"total_tokens":140}}"#
                    .to_owned(),
            ),
        ]);
        let persistence = Arc::new(MemoryPersistence::default());
        let store = Arc::new(UsageStore::new(
            Arc::clone(&persistence) as Arc<dyn UsagePersistence>,
            Arc::new(aiden_testkit::FakeClock::new(1_700_000_000_000)),
            Arc::new(aiden_limits::zone::UTC),
            UsageStoreOptions { save_delay_ms: 0, ..UsageStoreOptions::default() },
        ));
        let google = AccountingProvider {
            id: aiden_shared::google_provider::GOOGLE_PROVIDER_ID.to_owned(),
            label: "Google Gemini".to_owned(),
            base_url: "https://generativelanguage.googleapis.com/v1beta".to_owned(),
            deployment: Some("hosted".to_owned()),
        };
        let usage = VoiceUsage::new(store, Some(google));

        assert!(usage.transcribe_gemini(&endpoint, "key", &test_input(None)).is_err());
        let after_fail = persistence.0.lock().unwrap().clone().expect("usage saved");
        assert_eq!(after_fail.buckets.len(), 1);
        let b = &after_fail.buckets[0];
        assert_eq!(b.source, "voice-transcription");
        assert_eq!(b.provider_id, "google");
        assert_eq!(b.provider_label, "Google Gemini");
        assert_eq!(b.model_id, GEMINI_TRANSCRIPTION_MODEL);
        assert!(!b.local);
        assert_eq!(b.completed_requests, 0.0);
        assert_eq!(b.failed_requests, 1.0);
        assert_eq!(b.unmetered_requests, 1.0);
        assert_eq!(b.unpriced_hosted_requests, 1.0);
        assert_eq!(b.tokens.total, 0.0);

        let text = usage.transcribe_gemini(&endpoint, "key", &test_input(None)).unwrap();
        assert_eq!(text, "hello");
        let after_ok = persistence.0.lock().unwrap().clone().expect("usage saved");
        let b = &after_ok.buckets[0];
        assert_eq!(b.completed_requests, 1.0);
        assert_eq!(b.failed_requests, 1.0);
        assert_eq!(b.reported_token_requests, 1.0);
        assert_eq!(b.unmetered_requests, 1.0);
        assert_eq!(b.unpriced_hosted_requests, 2.0);
        assert_eq!(b.tokens.input, 70.0);
        assert_eq!(b.tokens.output, 40.0);
        assert_eq!(b.tokens.cache_read, 30.0);
        assert_eq!(b.tokens.reasoning, 10.0);
        assert_eq!(b.tokens.total, 140.0);
    }

    #[test]
    fn openai_one_shot_records_exact_input_output_and_total_tokens() {
        let base_url = loopback_server(vec![(
            200,
            r#"{"text":"hello","usage":{"type":"tokens","input_tokens":14,"output_tokens":31,"total_tokens":45}}"#
                .to_owned(),
        )]);
        let persistence = Arc::new(MemoryPersistence::default());
        let store = Arc::new(UsageStore::new(
            Arc::clone(&persistence) as Arc<dyn UsagePersistence>,
            Arc::new(aiden_testkit::FakeClock::new(1_700_000_000_000)),
            Arc::new(aiden_limits::zone::UTC),
            UsageStoreOptions { save_delay_ms: 0, ..UsageStoreOptions::default() },
        ));
        let openai = AccountingProvider {
            id: "openai".to_owned(),
            label: "Team OpenAI".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
            deployment: Some("hosted".to_owned()),
        };
        let usage = VoiceUsage::new(store, Some(openai));

        let text = usage.transcribe_openai(&base_url, "key", &test_input(Some("gpt-4o-transcribe"))).unwrap();
        assert_eq!(text, "hello");
        let db = persistence.0.lock().unwrap().clone().expect("usage saved");
        let b = &db.buckets[0];
        assert_eq!(b.provider_id, "openai");
        assert_eq!(b.provider_label, "Team OpenAI");
        assert_eq!(b.model_id, "gpt-4o-transcribe");
        assert_eq!(b.completed_requests, 1.0);
        assert_eq!(b.reported_token_requests, 1.0);
        assert_eq!(b.unpriced_hosted_requests, 1.0);
        assert_eq!(b.tokens.input, 14.0);
        assert_eq!(b.tokens.output, 31.0);
        assert_eq!(b.tokens.total, 45.0);
    }
}
