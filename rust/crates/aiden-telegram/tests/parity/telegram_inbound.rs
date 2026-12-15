//! port-of: main/services/telegram/telegram-inbound.test.ts

use std::sync::{Arc, Mutex};

use aiden_telegram::bot_api::{
    TelegramAudio, TelegramChat, TelegramDocument, TelegramFile, TelegramMessage, TelegramPhotoSize, TelegramVideo,
    TelegramVoice,
};
use aiden_telegram::inbound::{
    StoreInboundFileInput, TelegramInboundDeps, TelegramInboundLocalFile, TranscribeAudioInput, TranscribeInput,
    TranscribeRouter, TranscribeRouterDeps, normalize_telegram_inbound,
};
use aiden_voice::budget::{VoiceProviderResolution, VoiceSetupReason};
use async_trait::async_trait;
use base64::Engine;
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn private_chat() -> TelegramChat {
    TelegramChat { id: 1, chat_type: "private".into(), title: None, username: None, first_name: None, last_name: None }
}

fn base_message(message_id: i64) -> TelegramMessage {
    TelegramMessage {
        message_id,
        from: None,
        chat: private_chat(),
        date: 0,
        text: None,
        caption: None,
        entities: None,
        reply_to_message: None,
        media_group_id: None,
        message_thread_id: None,
        photo: None,
        document: None,
        voice: None,
        audio: None,
        video: None,
        animation: None,
        forward_origin: None,
        reply_markup: None,
    }
}

struct TestInboundDeps {
    bytes: Vec<u8>,
    transcribe: Option<Box<dyn Fn(TranscribeAudioInput) -> Result<String, String> + Send + Sync>>,
    store: Option<Box<dyn Fn(StoreInboundFileInput) -> Result<String, String> + Send + Sync>>,
}

#[async_trait]
impl TelegramInboundDeps for TestInboundDeps {
    async fn download_file(&self, file_id: &str) -> Result<(TelegramFile, Vec<u8>), String> {
        Ok((
            TelegramFile {
                file_id: file_id.to_owned(),
                file_unique_id: file_id.to_owned(),
                file_size: Some(self.bytes.len() as u64),
                file_path: None,
            },
            self.bytes.clone(),
        ))
    }

    async fn transcribe_audio(&self, input: TranscribeAudioInput) -> Option<Result<String, String>> {
        self.transcribe.as_ref().map(|f| f(input))
    }

    async fn store_file(&self, input: StoreInboundFileInput) -> Option<Result<String, String>> {
        self.store.as_ref().map(|f| f(input))
    }
}

/// ts: normalizes a downloaded photo into an Aiden image attachment
#[tokio::test]
async fn normalizes_downloaded_photo_into_image_attachment() {
    let deps = TestInboundDeps { bytes: vec![1, 2, 3], transcribe: None, store: None };
    let mut msg = base_message(4);
    msg.caption = Some("What is this?".into());
    msg.photo = Some(vec![TelegramPhotoSize {
        file_id: "f".into(),
        file_unique_id: "u".into(),
        width: 10,
        height: 10,
        file_size: Some(3),
    }]);

    let result = normalize_telegram_inbound(&deps, &msg).await;
    assert_eq!(result.text, "What is this?");
    assert_eq!(result.attachments[0].kind, "image");
    assert_eq!(
        result.attachments[0].data.as_deref(),
        Some(base64::engine::general_purpose::STANDARD.encode([1, 2, 3]).as_str())
    );
}

/// ts: transcribes voice and includes reply/forward context
#[tokio::test]
async fn transcribes_voice_and_includes_reply_forward_context() {
    let deps =
        TestInboundDeps { bytes: vec![9], transcribe: Some(Box::new(|_| Ok("voice words".into()))), store: None };
    let mut replied = base_message(2);
    replied.text = Some("Earlier".into());

    let mut msg = base_message(5);
    msg.voice = Some(TelegramVoice {
        file_id: "v".into(),
        file_unique_id: "u".into(),
        duration: 1,
        mime_type: Some("audio/ogg".into()),
        file_size: None,
    });
    msg.reply_to_message = Some(Box::new(replied));
    msg.forward_origin = Some(json!({ "type": "user" }));

    let result = normalize_telegram_inbound(&deps, &msg).await;
    assert!(result.text.contains("Forwarded Telegram message"));
    assert!(result.text.contains("Replying to"));
    assert!(result.text.contains("voice words"));
    assert!(result.has_voice_input);
}

/// ts: keeps datasets as both bounded text attachments and inspectable local files
#[tokio::test]
async fn keeps_datasets_as_both_bounded_text_attachments_and_inspectable_local_files() {
    let stored = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let stored_clone = Arc::clone(&stored);
    let deps = TestInboundDeps {
        bytes: b"a,b\n1,2".to_vec(),
        transcribe: None,
        store: Some(Box::new(move |input| {
            stored_clone.lock().unwrap().push((input.name, input.mime_type));
            Ok("/private/inbox/data.csv".into())
        })),
    };
    let mut msg = base_message(6);
    msg.document = Some(TelegramDocument {
        file_id: "d".into(),
        file_unique_id: "u".into(),
        file_name: Some("data.csv".into()),
        mime_type: Some("text/csv".into()),
        file_size: None,
    });

    let result = normalize_telegram_inbound(&deps, &msg).await;
    assert_eq!(result.attachments[0].kind, "text");
    assert_eq!(*stored.lock().unwrap(), vec![("data.csv".to_owned(), "text/csv".to_owned())]);
    assert_eq!(
        result.local_files,
        vec![TelegramInboundLocalFile {
            name: "data.csv".into(),
            mime_type: "text/csv".into(),
            path: "/private/inbox/data.csv".into(),
            size: 7,
        }]
    );
    assert!(result.text.contains("Local path: /private/inbox/data.csv"));
}

/// ts: stores PDFs and videos as inspectable local files
#[tokio::test]
async fn stores_pdfs_and_videos_as_inspectable_local_files() {
    let deps = TestInboundDeps {
        bytes: vec![1, 2],
        transcribe: None,
        store: Some(Box::new(|input| Ok(format!("/private/inbox/{}", input.name)))),
    };
    let mut msg = base_message(7);
    msg.document = Some(TelegramDocument {
        file_id: "pdf".into(),
        file_unique_id: "p".into(),
        file_name: Some("paper.pdf".into()),
        mime_type: Some("application/pdf".into()),
        file_size: None,
    });
    msg.video = Some(TelegramVideo {
        file_id: "video".into(),
        file_unique_id: "v".into(),
        file_name: Some("clip.mp4".into()),
        mime_type: Some("video/mp4".into()),
        file_size: None,
        width: 10,
        height: 10,
        duration: 1,
    });

    let result = normalize_telegram_inbound(&deps, &msg).await;
    let names: Vec<&str> = result.local_files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["paper.pdf", "clip.mp4"]);
}

/// A router whose resolution is the on-device model; its cloud providers must never be called.
struct OnDeviceVoice {
    resolution: VoiceProviderResolution,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl TranscribeRouterDeps for OnDeviceVoice {
    async fn resolve(&self) -> Result<VoiceProviderResolution, String> {
        Ok(self.resolution.clone())
    }

    async fn local_ogg_opus(
        &self,
        bytes: Vec<u8>,
        model_id: &str,
        _cancel: Option<CancellationToken>,
    ) -> Result<String, String> {
        self.calls.lock().unwrap().push(format!("{model_id}:{}", bytes.len()));
        Ok("  spoken on this Mac ".to_owned())
    }

    async fn openai(&self, input: TranscribeInput) -> Result<String, String> {
        self.calls.lock().unwrap().push(format!("openai:{}", input.mime_type));
        Ok("cloud words".to_owned())
    }

    async fn gemini(&self, input: TranscribeInput) -> Result<String, String> {
        self.calls.lock().unwrap().push(format!("gemini:{}", input.mime_type));
        Ok("cloud words".to_owned())
    }
}

fn voice_router(resolution: VoiceProviderResolution) -> (Arc<OnDeviceVoice>, TranscribeRouter) {
    let voice = Arc::new(OnDeviceVoice { resolution, calls: Mutex::default() });
    (Arc::clone(&voice), TranscribeRouter::new(voice))
}

fn on_device() -> VoiceProviderResolution {
    VoiceProviderResolution::ReadyLocal { model_id: "parakeet-v3".into(), automatic: true }
}

struct RoutedVoiceDeps {
    bytes: Vec<u8>,
    router: TranscribeRouter,
}

#[async_trait]
impl TelegramInboundDeps for RoutedVoiceDeps {
    async fn download_file(&self, file_id: &str) -> Result<(TelegramFile, Vec<u8>), String> {
        Ok((
            TelegramFile { file_id: file_id.into(), file_unique_id: "u".into(), file_size: None, file_path: None },
            self.bytes.clone(),
        ))
    }

    async fn transcribe_audio(&self, input: TranscribeAudioInput) -> Option<Result<String, String>> {
        let input =
            TranscribeInput { audio_base64: input.audio_base64, mime_type: input.mime_type, model: None, cancel: None };
        Some(self.router.transcribe(input).await)
    }
}

/// ts: an on-device resolution transcribes a Telegram voice note locally
#[tokio::test]
async fn on_device_resolution_transcribes_telegram_voice_note_locally() {
    let (voice, router) = voice_router(on_device());
    let deps = RoutedVoiceDeps { bytes: vec![79, 103, 103, 83], router };
    let mut msg = base_message(7);
    msg.voice = Some(TelegramVoice {
        file_id: "v".into(),
        file_unique_id: "u".into(),
        duration: 1,
        mime_type: Some("audio/ogg".into()),
        file_size: None,
    });

    let result = normalize_telegram_inbound(&deps, &msg).await;
    assert_eq!(result.text, "[Voice transcript]\nspoken on this Mac");
    assert_eq!(*voice.calls.lock().unwrap(), ["parakeet-v3:4"]);
    assert!(result.notices.is_empty());
}

/// ts: audio the on-device path cannot decode gets a cloud-provider notice
#[tokio::test]
async fn audio_on_device_cannot_decode_gets_cloud_provider_notice() {
    let (voice, router) = voice_router(on_device());
    let deps = RoutedVoiceDeps { bytes: vec![1, 2], router };
    let mut msg = base_message(8);
    msg.audio = Some(TelegramAudio {
        file_id: "a".into(),
        file_unique_id: "u".into(),
        duration: 1,
        mime_type: Some("audio/mpeg".into()),
        file_size: None,
        file_name: Some("song.mp3".into()),
        title: None,
        performer: None,
    });

    let result = normalize_telegram_inbound(&deps, &msg).await;
    assert_eq!(*voice.calls.lock().unwrap(), [""; 0]);
    assert_eq!(result.text, "");
    assert_eq!(result.notices, vec!["song.mp3 was not transcribed: This audio format needs a cloud voice provider."]);
}

/// rust-only: the router names the missing setup, and sends each cloud resolution to its own provider
#[tokio::test]
async fn voice_router_follows_the_resolution() {
    let input =
        || TranscribeInput { audio_base64: "T2dn".into(), mime_type: "audio/mpeg".into(), model: None, cancel: None };
    let (voice, router) = voice_router(VoiceProviderResolution::NeedsSetup { reason: VoiceSetupReason::NoProvider });
    assert_eq!(router.transcribe(input()).await.unwrap_err(), "Set up a voice provider in Settings → Voice & Speech.");
    assert_eq!(*voice.calls.lock().unwrap(), [""; 0]);
    for provider in ["openai", "gemini"] {
        let (voice, router) = voice_router(VoiceProviderResolution::ReadyCloud { provider, automatic: false });
        assert_eq!(router.transcribe(input()).await.unwrap(), "cloud words");
        assert_eq!(*voice.calls.lock().unwrap(), [format!("{provider}:audio/mpeg")]);
    }
    let (_, router) = voice_router(on_device());
    let spoken = TranscribeInput { mime_type: "Audio/OGG; codecs=opus".into(), ..input() };
    assert_eq!(router.transcribe(spoken).await.unwrap(), "  spoken on this Mac ");
}

/// rust-only: text limits count UTF-16 code units, as the composer's do
#[tokio::test]
async fn long_text_documents_are_truncated_by_utf16_length() {
    let mut msg = base_message(9);
    msg.document = Some(TelegramDocument {
        file_id: "d".into(),
        file_unique_id: "u".into(),
        file_name: Some("emoji.txt".into()),
        mime_type: Some("text/plain".into()),
        file_size: None,
    });
    let deps = TestInboundDeps { bytes: "😀".repeat(50_001).into_bytes(), transcribe: None, store: None };
    let result = normalize_telegram_inbound(&deps, &msg).await;
    let expected = format!("{}\n… [truncated]", "😀".repeat(50_000));
    assert_eq!(result.attachments[0].text.as_deref(), Some(expected.as_str()));
}
