//! rust-only: main has one history store for the app (`dictation-history.ts`). Here the page, a
//! finished dictation, a retry and a chat's search each open their own over the same folder.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_voice::history::{
    DictationHistoryAudioPolicy, DictationHistoryPolicy, DictationHistoryProvider, DictationHistoryRetention,
    DictationHistoryStatus,
};
use aiden_voice::history_store::{
    DictationAudio, DictationAudioMime, DictationHistoryRecord, DictationHistoryStore, DictationHistoryStoreDeps,
    PruneLimits,
};
use aiden_voice::wav_audio::encode_mono_int16_wav;

const NOW: u64 = 1_700_000_000_000;

fn store_with_clock(directory: &Path, now: impl Fn() -> u64 + Send + Sync + 'static) -> DictationHistoryStore {
    DictationHistoryStore::new(DictationHistoryStoreDeps {
        directory: directory.to_owned(),
        now: Arc::new(now),
        policy: Arc::new(|| DictationHistoryPolicy {
            retention: DictationHistoryRetention::SevenDays,
            audio: DictationHistoryAudioPolicy::All,
        }),
        on_change: None,
        limits: PruneLimits::default(),
    })
}

fn store(directory: &Path) -> DictationHistoryStore {
    store_with_clock(directory, || NOW)
}

fn dictation(id: &str) -> DictationHistoryRecord {
    DictationHistoryRecord {
        id: id.to_owned(),
        status: DictationHistoryStatus::Completed,
        text: format!("{id} words"),
        raw_text: None,
        error: None,
        provider: DictationHistoryProvider::Local,
        model_id: None,
        duration_seconds: 1.0,
        outcome: None,
        audio: Some(DictationAudio {
            bytes: encode_mono_int16_wav(&[1, -2, 3, -4], 16_000),
            mime_type: DictationAudioMime::Wav,
        }),
    }
}

/// A store over `directory` that starts `other` on another thread at its `look`th look at the clock,
/// in the middle of an operation, and gives it time to get in between. Answers when `other` ended.
fn interrupted(
    directory: &Path,
    look: usize,
    other: impl FnOnce() + Send + 'static,
) -> (DictationHistoryStore, Receiver<()>) {
    let (done, ended) = channel();
    let other = Mutex::new(Some(other));
    let looks = AtomicUsize::new(0);
    let store = store_with_clock(directory, move || {
        if looks.fetch_add(1, Ordering::SeqCst) + 1 == look
            && let Some(other) = other.lock().unwrap().take()
        {
            let (between, passed) = channel();
            let done = done.clone();
            std::thread::spawn(move || {
                other();
                drop(between.send(()));
                drop(done.send(()));
            });
            drop(passed.recv_timeout(Duration::from_millis(300)));
        }
        NOW
    });
    (store, ended)
}

fn assert_kept(directory: &Path, ids: &[&str]) {
    let store = store(directory);
    let mut saved: Vec<String> = store.list().unwrap().into_iter().map(|item| item.id).collect();
    saved.sort();
    assert_eq!(saved, ids);
    for id in ids {
        assert!(store.read_audio(id).unwrap().is_some(), "{id}'s recording");
    }
}

#[test]
fn a_dictation_saved_while_another_store_reads_the_history_is_kept_with_its_recording() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("dictation-history");
    store(&directory).record(dictation("earlier")).unwrap();

    let saving = store(&directory);
    let (reading, saved) = interrupted(&directory, 1, move || {
        saving.record(dictation("new")).unwrap();
    });
    reading.list().unwrap();
    saved.recv_timeout(Duration::from_secs(20)).expect("the dictation was saved");
    assert_kept(&directory, &["earlier", "new"]);
}

#[test]
fn a_recording_whose_dictation_is_still_being_saved_is_not_taken_for_a_leftover() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("dictation-history");
    let searching = store(&directory);
    // Its first look is when it opens the folder, its second once it wrote the recording.
    let (saving, searched) = interrupted(&directory, 2, move || {
        searching.list().unwrap();
    });
    saving.record(dictation("new")).unwrap();
    searched.recv_timeout(Duration::from_secs(20)).expect("the search ended");
    assert_kept(&directory, &["new"]);
}

#[test]
fn a_store_that_stayed_open_does_not_write_back_what_it_read_earlier() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("dictation-history");
    let retrying = store(&directory);
    retrying.record(dictation("retried")).unwrap();
    store(&directory).record(dictation("meanwhile")).unwrap();
    retrying.complete_retry("retried", "better words", None, DictationHistoryProvider::Local, None).unwrap();
    assert_kept(&directory, &["meanwhile", "retried"]);
    assert_eq!(retrying.get("retried").unwrap().unwrap().text, "better words");
}
