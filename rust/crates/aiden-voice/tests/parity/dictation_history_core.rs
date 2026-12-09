//! port-of: main/services/dictation-history-core.test.ts

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use base64::Engine as _;

use aiden_voice::history::{
    DictationHistoryAudioPolicy, DictationHistoryOutcome, DictationHistoryPolicy, DictationHistoryProvider,
    DictationHistoryRetention, DictationHistoryStatus,
};
use aiden_voice::history_store::{
    DictationAudio, DictationAudioMime, DictationHistoryEntry, DictationHistoryRecord, DictationHistoryRetryDeps,
    DictationHistoryStore, DictationHistoryStoreDeps, NEEDS_DECODED_AUDIO_MESSAGE, PruneLimits, RetryVoice,
    parse_dictation_capture, pcm16_from_dictation_wav, retry_dictation_history,
};
use aiden_voice::wav_audio::encode_mono_int16_wav;

const DAY: u64 = 24 * 60 * 60 * 1000;
const WEBM: [u8; 8] = [0x1a, 0x45, 0xdf, 0xa3, 1, 2, 3, 4];

fn wav(samples: &[i16]) -> Vec<u8> {
    encode_mono_int16_wav(samples, 16_000)
}

fn default_wav() -> Vec<u8> {
    wav(&[1, -2, 3, -4])
}

struct Harness {
    _dir: Option<tempfile::TempDir>,
    directory: PathBuf,
    now: Arc<AtomicU64>,
    policy: Arc<Mutex<DictationHistoryPolicy>>,
    changes: Arc<AtomicUsize>,
    store: Arc<DictationHistoryStore>,
}

impl Harness {
    fn new(policy: DictationHistoryPolicy, limits: PruneLimits, existing_root: Option<PathBuf>) -> Self {
        let (dir, root) = match existing_root {
            Some(r) => (None, r),
            None => {
                let d = tempfile::Builder::new().prefix("dictation-history-").tempdir().unwrap();
                let r = d.path().to_path_buf();
                (Some(d), r)
            }
        };
        let directory = root.join("dictation-history");
        let now = Arc::new(AtomicU64::new(1_000 * DAY));
        let policy = Arc::new(Mutex::new(policy));
        let changes = Arc::new(AtomicUsize::new(0));
        let now_c = Arc::clone(&now);
        let policy_c = Arc::clone(&policy);
        let changes_c = Arc::clone(&changes);
        let store = Arc::new(DictationHistoryStore::new(DictationHistoryStoreDeps {
            directory: directory.clone(),
            now: Arc::new(move || now_c.load(Ordering::SeqCst)),
            policy: Arc::new(move || *policy_c.lock().unwrap()),
            on_change: Some(Arc::new(move || {
                changes_c.fetch_add(1, Ordering::SeqCst);
            })),
            limits,
        }));
        Self { _dir: dir, directory, now, policy, changes, store }
    }

    fn default() -> Self {
        Self::new(
            DictationHistoryPolicy {
                retention: DictationHistoryRetention::SevenDays,
                audio: DictationHistoryAudioPolicy::Failed,
            },
            PruneLimits::default(),
            None,
        )
    }

    fn advance(&self, ms: u64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn set_policy(&self, next: DictationHistoryPolicy) {
        *self.policy.lock().unwrap() = next;
    }

    fn audio_files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.directory.join("audio"))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().and_then(|d| d.file_name().into_string().ok()))
            .collect();
        names.sort();
        names
    }

    fn changes(&self) -> usize {
        self.changes.load(Ordering::SeqCst)
    }
}

fn failed(id: &str, audio: Option<Vec<u8>>) -> DictationHistoryRecord {
    DictationHistoryRecord {
        id: id.into(),
        status: DictationHistoryStatus::Failed,
        text: String::new(),
        raw_text: None,
        error: Some("Network down.".into()),
        provider: DictationHistoryProvider::Local,
        model_id: Some("parakeet-v3".into()),
        duration_seconds: 2.0,
        outcome: None,
        audio: audio.map(|bytes| {
            let mime_type = if bytes == WEBM { DictationAudioMime::Webm } else { DictationAudioMime::Wav };
            DictationAudio { bytes, mime_type }
        }),
    }
}

fn completed(id: &str, text: &str, audio: Option<Vec<u8>>) -> DictationHistoryRecord {
    DictationHistoryRecord {
        id: id.into(),
        status: DictationHistoryStatus::Completed,
        text: text.into(),
        raw_text: Some(text.to_lowercase()),
        error: None,
        provider: DictationHistoryProvider::Openai,
        model_id: Some("gpt-4o-transcribe".into()),
        duration_seconds: 3.0,
        outcome: Some(DictationHistoryOutcome::Pasted),
        audio: audio.map(|bytes| DictationAudio { bytes, mime_type: DictationAudioMime::Wav }),
    }
}

/// ts: the default policy keeps a failure's recording and a success's text only
#[test]
fn default_policy_keeps_failures_recording_and_success_text_only() {
    let h = Harness::default();
    h.store.record(failed("f1", Some(default_wav()))).unwrap();
    h.advance(1_000);
    h.store.record(completed("c1", "Hello world", Some(default_wav()))).unwrap();
    let items = h.store.list().unwrap();
    let summary: Vec<_> =
        items.iter().map(|i| (i.id.as_str(), i.status, i.audio.as_ref().map(|a| a.mime_type.as_str()))).collect();
    assert_eq!(
        summary,
        vec![
            ("c1", DictationHistoryStatus::Completed, None),
            ("f1", DictationHistoryStatus::Failed, Some("audio/wav")),
        ]
    );
    assert_eq!(items.iter().find(|i| i.id == "c1").unwrap().raw_text.as_deref(), Some("hello world"));
    assert_eq!(h.audio_files(), vec!["f1.wav"]);
    assert_eq!(h.store.read_audio("f1").unwrap().unwrap().bytes, default_wav());
}

/// ts: entries are listed newest first
#[test]
fn entries_are_listed_newest_first() {
    let h = Harness::default();
    h.store.record(completed("first", "hello world", None)).unwrap();
    h.advance(1_000);
    h.store.record(completed("second", "hello world", None)).unwrap();
    h.advance(1_000);
    h.store.record(failed("third", Some(default_wav()))).unwrap();
    let ids: Vec<_> = h.store.list().unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, vec!["third", "second", "first"]);
}

/// ts: files are private: the folder is 0700 and the index and recordings 0600
#[test]
#[cfg(unix)]
fn files_are_private_folder_0700_index_and_recordings_0600() {
    use std::os::unix::fs::PermissionsExt;
    let h = Harness::default();
    h.store.record(failed("f1", Some(default_wav()))).unwrap();
    assert_eq!(fs::metadata(&h.directory).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(h.directory.join("audio")).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(h.directory.join("index.json")).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(h.directory.join("audio/f1.wav")).unwrap().permissions().mode() & 0o777, 0o600);
}

/// ts: the index is replaced atomically and leaves no staging files behind
#[test]
fn index_is_replaced_atomically_and_leaves_no_staging_files_behind() {
    let h = Harness::default();
    h.store.record(failed("f1", Some(default_wav()))).unwrap();
    h.store.record(completed("c1", "hello world", None)).unwrap();
    let tmps: Vec<_> = fs::read_dir(&h.directory)
        .unwrap()
        .filter_map(|e| e.ok().and_then(|d| d.file_name().into_string().ok()))
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(tmps.is_empty());
    let index: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(h.directory.join("index.json")).unwrap()).unwrap();
    assert_eq!(index["entries"].as_array().unwrap().len(), 2);
}

/// ts: unstarred entries expire after the retention window; starred ones never do
#[test]
fn unstarred_entries_expire_after_retention_window_starred_ones_never_do() {
    let h = Harness::new(
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::OneDay,
            audio: DictationHistoryAudioPolicy::Failed,
        },
        PruneLimits::default(),
        None,
    );
    h.store.record(failed("old", Some(default_wav()))).unwrap();
    h.store.record(failed("kept", Some(default_wav()))).unwrap();
    h.store.set_starred("kept", true).unwrap();
    h.advance(DAY + 1);
    h.store.record(completed("fresh", "hello world", None)).unwrap();
    let mut ids: Vec<_> = h.store.list().unwrap().into_iter().map(|i| i.id).collect();
    ids.sort();
    assert_eq!(ids, vec!["fresh", "kept"]);
    assert_eq!(h.audio_files(), vec!["kept.wav"]);
}

/// ts: a window that lapsed while Aiden was closed is applied when the store opens
#[test]
fn window_that_lapsed_while_aiden_was_closed_is_applied_when_store_opens() {
    let dir = tempfile::Builder::new().prefix("dictation-history-").tempdir().unwrap();
    let first = Harness::new(
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
        },
        PruneLimits::default(),
        Some(dir.path().to_path_buf()),
    );
    first.store.record(failed("stale", Some(default_wav()))).unwrap();
    let reopened = DictationHistoryStore::new(DictationHistoryStoreDeps {
        directory: first.directory.clone(),
        now: Arc::new(|| 1_000 * DAY + 8 * DAY),
        policy: Arc::new(|| DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
        }),
        on_change: None,
        limits: PruneLimits::default(),
    });
    assert!(reopened.list().unwrap().is_empty());
    assert_eq!(fs::read_dir(first.directory.join("audio")).unwrap().count(), 0);
}

/// ts: shortening the window prunes at once when settings change
#[test]
fn shortening_window_prunes_at_once_when_settings_change() {
    let h = Harness::new(
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::ThirtyDays,
            audio: DictationHistoryAudioPolicy::Failed,
        },
        PruneLimits::default(),
        None,
    );
    h.store.record(completed("ten-days-old", "hello", None)).unwrap();
    h.advance(10 * DAY);
    h.store.record(completed("today", "hello", None)).unwrap();
    h.set_policy(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    h.store.prune().unwrap();
    let ids: Vec<_> = h.store.list().unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, vec!["today"]);
}

/// ts: turning History off deletes every entry and recording, starred included, and records nothing
#[test]
fn turning_history_off_deletes_every_entry_and_recording_and_records_nothing() {
    let h = Harness::default();
    h.store.record(failed("f1", Some(default_wav()))).unwrap();
    h.store.set_starred("f1", true).unwrap();
    h.set_policy(DictationHistoryPolicy {
        retention: DictationHistoryRetention::Off,
        audio: DictationHistoryAudioPolicy::Failed,
    });
    h.store.prune().unwrap();
    assert!(!Path::new(&h.directory).exists());
    assert!(!h.store.record(failed("f2", Some(default_wav()))).unwrap());
    assert!(h.store.list().unwrap().is_empty());
    assert!(!Path::new(&h.directory).exists());
}

/// ts: audio set to None keeps no recordings at all, starred included
#[test]
fn audio_set_to_none_keeps_no_recordings_at_all_starred_included() {
    let h = Harness::new(
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::All,
        },
        PruneLimits::default(),
        None,
    );
    h.store.record(completed("c1", "hi", Some(default_wav()))).unwrap();
    h.store.record(failed("f1", Some(default_wav()))).unwrap();
    h.store.set_starred("f1", true).unwrap();
    assert_eq!(h.audio_files(), vec!["c1.wav", "f1.wav"]);
    h.set_policy(DictationHistoryPolicy {
        retention: DictationHistoryRetention::SevenDays,
        audio: DictationHistoryAudioPolicy::None,
    });
    h.store.prune().unwrap();
    assert!(h.audio_files().is_empty());
    let audios: Vec<_> = h.store.list().unwrap().into_iter().map(|i| i.audio).collect();
    assert_eq!(audios, vec![None, None]);
}

/// ts: the entry cap evicts the oldest unstarred entries first
#[test]
fn entry_cap_evicts_oldest_unstarred_entries_first() {
    let h = Harness::new(
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
        },
        PruneLimits { max_entries: 3, ..PruneLimits::default() },
        None,
    );
    for id in ["a", "b", "c"] {
        h.store.record(completed(id, "hi", None)).unwrap();
        h.advance(1_000);
    }
    h.store.set_starred("a", true).unwrap();
    h.store.record(completed("d", "hi", None)).unwrap();
    h.advance(1_000);
    h.store.record(completed("e", "hi", None)).unwrap();
    let ids: Vec<_> = h.store.list().unwrap().into_iter().map(|i| i.id).collect();
    assert_eq!(ids, vec!["e", "d", "a"]);
}

/// ts: the audio cap drops the oldest unstarred recordings first and keeps their text
#[test]
fn audio_cap_drops_oldest_unstarred_recordings_first_and_keeps_their_text() {
    let size = default_wav().len() as u64;
    let h = Harness::new(
        DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::Failed,
        },
        PruneLimits { max_audio_bytes: size * 2, ..PruneLimits::default() },
        None,
    );
    for id in ["a", "b", "c"] {
        h.store.record(failed(id, Some(default_wav()))).unwrap();
        h.advance(1_000);
    }
    assert_eq!(h.audio_files(), vec!["b.wav", "c.wav"]);
    h.store.set_starred("b", true).unwrap();
    h.store.record(failed("d", Some(default_wav()))).unwrap();
    assert_eq!(h.audio_files(), vec!["b.wav", "d.wav"]);
    assert_eq!(h.store.list().unwrap().len(), 4);
}

/// ts: a corrupt index is set aside and History starts fresh
#[test]
fn corrupt_index_is_set_aside_and_history_starts_fresh() {
    let h = Harness::default();
    fs::create_dir_all(h.directory.join("audio")).unwrap();
    fs::write(h.directory.join("index.json"), "{ not json").unwrap();
    fs::write(h.directory.join("audio/orphan.wav"), default_wav()).unwrap();
    assert!(h.store.list().unwrap().is_empty());
    let corrupt_count = fs::read_dir(&h.directory)
        .unwrap()
        .filter_map(|e| e.ok().and_then(|d| d.file_name().into_string().ok()))
        .filter(|n| n.starts_with("index.corrupt-"))
        .count();
    assert_eq!(corrupt_count, 1);
    assert!(h.audio_files().is_empty());
    h.store.record(failed("f1", Some(default_wav()))).unwrap();
    assert_eq!(h.store.list().unwrap().len(), 1);
}

/// ts: an index with invalid entries keeps the valid ones and drops a missing recording
#[test]
fn index_with_invalid_entries_keeps_valid_ones_and_drops_missing_recording() {
    let h = Harness::default();
    fs::create_dir_all(h.directory.join("audio")).unwrap();
    let payload = serde_json::json!({
        "version": 1,
        "entries": [
            { "id": "ok", "createdAt": 1_000 * DAY, "status": "completed", "text": "hi", "provider": "local", "durationSeconds": 1 },
            { "id": "../escape", "createdAt": 1_000 * DAY, "status": "completed", "text": "x", "provider": "local", "durationSeconds": 1 },
            { "id": "bad-status", "createdAt": 1_000 * DAY, "status": "weird", "text": "x", "provider": "local", "durationSeconds": 1 },
            {
                "id": "lost",
                "createdAt": 1_000 * DAY,
                "status": "failed",
                "text": "",
                "error": "x",
                "provider": "local",
                "durationSeconds": 1,
                "audio": { "file": "lost.wav", "mimeType": "audio/wav", "bytes": 10 },
            },
        ],
    });
    fs::write(h.directory.join("index.json"), payload.to_string()).unwrap();
    let items = h.store.list().unwrap();
    let mut ids: Vec<_> = items.iter().map(|i| i.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["lost", "ok"]);
    assert_eq!(items.iter().find(|i| i.id == "lost").unwrap().audio, None);
}

/// ts: concurrent writes are serialized and none is lost
#[test]
fn concurrent_writes_are_serialized_and_none_is_lost() {
    let h = Harness::default();
    let handles: Vec<_> = (0..20)
        .map(|i| {
            let store = Arc::clone(&h.store);
            std::thread::spawn(move || {
                store.record(completed(&format!("c{i}"), "hello", None)).unwrap();
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(h.store.list().unwrap().len(), 20);
}

/// ts: re-recording an entry keeps its time and star, and a success drops a failure's recording
#[test]
fn re_recording_entry_keeps_time_and_star_and_success_drops_failure_recording() {
    let h = Harness::default();
    h.store.record(failed("starred", Some(default_wav()))).unwrap();
    h.store.set_starred("starred", true).unwrap();
    h.store.record(completed("starred", "Kept", None)).unwrap();
    assert!(h.store.list().unwrap()[0].starred);
    h.store.delete("starred").unwrap();

    h.store.record(failed("x", Some(default_wav()))).unwrap();
    let created_at = h.store.list().unwrap()[0].created_at;
    h.advance(5_000);
    h.store.record(failed("x", None)).unwrap();
    assert_eq!(h.audio_files(), vec!["x.wav"]);
    h.store.record(completed("x", "Done", None)).unwrap();
    let item = &h.store.list().unwrap()[0];
    assert_eq!(item.created_at, created_at);
    assert_eq!(item.status, DictationHistoryStatus::Completed);
    assert_eq!(item.error, None);
    assert!(h.audio_files().is_empty());
}

/// ts: delete and clear remove entries and their recordings and announce the change
#[test]
fn delete_and_clear_remove_entries_and_recordings_and_announce_change() {
    let h = Harness::default();
    h.store.record(failed("a", Some(default_wav()))).unwrap();
    h.store.record(failed("b", Some(default_wav()))).unwrap();
    let before = h.changes();
    assert!(h.store.delete("a").unwrap());
    assert_eq!(h.audio_files(), vec!["b.wav"]);
    h.store.set_starred("b", true).unwrap();
    h.store.clear().unwrap();
    assert!(h.store.list().unwrap().is_empty());
    assert!(h.audio_files().is_empty());
    assert!(h.changes() >= before + 3);
}

/// ts: capture reports are validated: oversize, unknown containers and bad durations are dropped
#[test]
fn capture_reports_are_validated_oversize_unknown_containers_and_bad_durations_dropped() {
    assert_eq!(parse_dictation_capture(None, None, None), None);
    assert_eq!(parse_dictation_capture(Some(-1.0), None, None), None);
    assert_eq!(parse_dictation_capture(Some(f64::NAN), None, None), None);
    let wav_bytes = default_wav();
    let wav_report = parse_dictation_capture(Some(2.0), None, Some(&wav_bytes)).unwrap();
    assert_eq!(wav_report.audio.unwrap().mime_type, DictationAudioMime::Wav);
    assert_eq!(
        parse_dictation_capture(Some(2.0), None, Some(&WEBM)).unwrap().audio.unwrap().mime_type,
        DictationAudioMime::Webm
    );
    assert_eq!(parse_dictation_capture(Some(2.0), None, Some(&[1, 2, 3, 4])).unwrap().audio, None);
    let mut huge = vec![0u8; 64 * 1024 * 1024 + 1];
    huge[..WEBM.len()].copy_from_slice(&WEBM);
    let oversize = parse_dictation_capture(Some(2.0), None, Some(&huge)).unwrap();
    assert_eq!(oversize.audio, None);
    assert_eq!(oversize.duration_seconds, 2.0);
}

/// ts: a saved WAV decodes back to the samples the pill recorded
#[test]
fn saved_wav_decodes_back_to_samples_pill_recorded() {
    assert_eq!(pcm16_from_dictation_wav(&wav(&[5, -6, 7])).unwrap(), vec![5, -6, 7]);
    assert!(pcm16_from_dictation_wav(&WEBM).unwrap_err().contains("isn't a WAV"));
}

type CloudFn = Box<dyn FnMut(&str, &str, DictationHistoryProvider) -> Result<String, String>>;

struct FakeRetryDeps {
    voice: RetryVoice,
    audio: Option<DictationAudio>,
    calls: Vec<String>,
    updates: Vec<String>,
    clipboard: String,
    cloud_fn: Option<CloudFn>,
}

impl FakeRetryDeps {
    fn new(voice: RetryVoice, audio: Option<DictationAudio>, cloud_fn: Option<CloudFn>) -> Self {
        Self { voice, audio, calls: Vec::new(), updates: Vec::new(), clipboard: String::new(), cloud_fn }
    }
}

impl DictationHistoryRetryDeps for FakeRetryDeps {
    fn get_entry(&self, id: &str) -> Result<Option<DictationHistoryEntry>, String> {
        if id == "known" {
            Ok(Some(DictationHistoryEntry {
                id: id.into(),
                created_at: 0,
                status: DictationHistoryStatus::Failed,
                text: String::new(),
                raw_text: None,
                error: None,
                provider: DictationHistoryProvider::Local,
                model_id: None,
                duration_seconds: 1.0,
                starred: false,
                outcome: None,
                audio: None,
            }))
        } else {
            Ok(None)
        }
    }
    fn read_audio(&self, _id: &str) -> Result<Option<DictationAudio>, String> {
        Ok(self.audio.clone())
    }
    fn complete_retry(
        &mut self,
        id: &str,
        text: &str,
        raw_text: Option<&str>,
        provider: DictationHistoryProvider,
        model_id: Option<&str>,
    ) -> Result<(), String> {
        self.updates.push(format!(
            "complete:{id}:{text}:{}:{provider:?}:{}",
            raw_text.unwrap_or(""),
            model_id.unwrap_or("")
        ));
        Ok(())
    }
    fn fail_retry(&mut self, id: &str, error: &str) -> Result<(), String> {
        self.updates.push(format!("fail:{id}:{error}"));
        Ok(())
    }
    fn resolve_voice(&mut self) -> Result<RetryVoice, String> {
        Ok(self.voice.clone())
    }
    fn transcribe_local(&mut self, pcm: &[i16], model_id: &str) -> Result<String, String> {
        self.calls.push(format!("local:{model_id}:{}", pcm.len()));
        Ok("teh aiden app".into())
    }
    fn transcribe_cloud(
        &mut self,
        audio_base64: &str,
        mime_type: &str,
        provider: DictationHistoryProvider,
    ) -> Result<String, String> {
        if let Some(f) = self.cloud_fn.as_mut() {
            return f(audio_base64, mime_type, provider);
        }
        let pname = match provider {
            DictationHistoryProvider::Openai => "openai",
            DictationHistoryProvider::Gemini => "gemini",
            DictationHistoryProvider::Local => "local",
        };
        self.calls.push(format!("{pname}:{mime_type}"));
        Ok("teh aiden app".into())
    }
    fn apply_dictionary(&self, text: &str) -> String {
        text.replace("aiden", "Aiden")
    }
    fn write_clipboard(&mut self, text: &str) {
        self.clipboard = text.to_owned();
    }
    fn cloud_model_id(&self, _provider: DictationHistoryProvider) -> Option<String> {
        Some("gpt-4o-transcribe".into())
    }
}

/// ts: History retry re-transcribes on-device with the dictionary, copies, and completes the entry
#[test]
fn history_retry_re_transcribes_on_device_with_dictionary_copies_and_completes_entry() {
    let mut deps = FakeRetryDeps::new(
        RetryVoice::Local { model_id: "parakeet-v3".into() },
        Some(DictationAudio { bytes: default_wav(), mime_type: DictationAudioMime::Wav }),
        None,
    );
    assert_eq!(retry_dictation_history(&mut deps, "known", None).unwrap(), "teh Aiden app");
    assert_eq!(deps.calls, vec!["local:parakeet-v3:4"]);
    assert_eq!(deps.clipboard, "teh Aiden app");
    assert_eq!(deps.updates, vec!["complete:known:teh Aiden app:teh aiden app:Local:parakeet-v3"]);
}

/// ts: History retry sends WebM straight to OpenAI but needs a decoded WAV for on-device and Gemini
#[test]
fn history_retry_sends_webm_to_openai_but_needs_decoded_wav_for_local_and_gemini() {
    let mut openai = FakeRetryDeps::new(
        RetryVoice::Openai,
        Some(DictationAudio { bytes: WEBM.to_vec(), mime_type: DictationAudioMime::Webm }),
        None,
    );
    retry_dictation_history(&mut openai, "known", None).unwrap();
    assert_eq!(openai.calls, vec!["openai:audio/webm"]);

    let mut gemini = FakeRetryDeps::new(
        RetryVoice::Gemini,
        Some(DictationAudio { bytes: WEBM.to_vec(), mime_type: DictationAudioMime::Webm }),
        None,
    );
    assert_eq!(retry_dictation_history(&mut gemini, "known", None).unwrap_err(), NEEDS_DECODED_AUDIO_MESSAGE);
    assert_eq!(gemini.updates, vec![format!("fail:known:{NEEDS_DECODED_AUDIO_MESSAGE}")]);
    retry_dictation_history(&mut gemini, "known", Some(&default_wav())).unwrap();
    assert_eq!(gemini.calls, vec!["gemini:audio/wav"]);

    let mut local = FakeRetryDeps::new(
        RetryVoice::Local { model_id: "m".into() },
        Some(DictationAudio { bytes: WEBM.to_vec(), mime_type: DictationAudioMime::Webm }),
        None,
    );
    retry_dictation_history(&mut local, "known", Some(&wav(&[1, 2]))).unwrap();
    assert_eq!(local.calls, vec!["local:m:2"]);
}

/// ts: a long recording retried with cloud voice goes as pause-cut chunks, retrying a rate-limited one
#[test]
fn long_recording_retried_with_cloud_voice_goes_as_pause_cut_chunks() {
    let rate = 16_000usize;
    let mut samples = vec![8_000i16; 150 * rate];
    samples[70 * rate..71 * rate].fill(0);
    samples[130 * rate..131 * rate].fill(0);
    let decoded = encode_mono_int16_wav(&samples, rate as u32);

    let seconds = Arc::new(Mutex::new(Vec::new()));
    let rate_limited = Arc::new(Mutex::new(false));
    let secs_c = Arc::clone(&seconds);
    let rl_c = Arc::clone(&rate_limited);

    let mut deps = FakeRetryDeps::new(
        RetryVoice::Openai,
        Some(DictationAudio { bytes: WEBM.to_vec(), mime_type: DictationAudioMime::Webm }),
        Some(Box::new(move |b64, mime, provider| {
            assert_eq!(provider, DictationHistoryProvider::Openai);
            assert_eq!(mime, "audio/wav");
            let raw = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
            let length = (pcm16_from_dictation_wav(&raw).unwrap().len() as f64) / (rate as f64);
            let first = length < 75.0;
            let mut rl = rl_c.lock().unwrap();
            if first && !*rl {
                *rl = true;
                return Err("Transcription failed: 429 Too Many Requests".into());
            }
            secs_c.lock().unwrap().push(length.round() as u64);
            Ok(if first { "first part".into() } else { "second part".into() })
        })),
    );
    assert_eq!(retry_dictation_history(&mut deps, "known", Some(&decoded)).unwrap(), "first part second part");
    assert!(*rate_limited.lock().unwrap());
    let mut secs = seconds.lock().unwrap().clone();
    secs.sort_unstable();
    assert_eq!(secs, vec![70, 80]);
}

/// ts: History retry refuses unknown ids, missing recordings and unready providers without transcribing
#[test]
fn history_retry_refuses_unknown_ids_missing_recordings_and_unready_providers() {
    let mut no_audio = FakeRetryDeps::new(RetryVoice::Openai, None, None);
    assert!(retry_dictation_history(&mut no_audio, "known", None).unwrap_err().contains("no saved recording"));
    assert!(retry_dictation_history(&mut no_audio, "missing", None).unwrap_err().contains("no longer in History"));
    assert!(retry_dictation_history(&mut no_audio, "../bad", None).unwrap_err().contains("Invalid"));

    let mut needs_setup = FakeRetryDeps::new(
        RetryVoice::NeedsSetup("Set up voice.".into()),
        Some(DictationAudio { bytes: default_wav(), mime_type: DictationAudioMime::Wav }),
        None,
    );
    assert_eq!(retry_dictation_history(&mut needs_setup, "known", None).unwrap_err(), "Set up voice.");
    assert!(no_audio.calls.is_empty());
    assert!(needs_setup.calls.is_empty());
}
