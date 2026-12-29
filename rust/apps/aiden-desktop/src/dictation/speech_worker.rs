//! What the desktop does around the speech worker: its log, and deleting a model it may hold
//! (`main/services/local-speech.ts`).

use std::sync::{Arc, Mutex, PoisonError};

use aiden_analytics::diagnostic_contract::Level;
use aiden_analytics::diagnostic_journal::{Journal, LegacyValue};
use aiden_json::Value;
use aiden_voice::local_speech::downloads::SpeechModelManager;
use aiden_voice_native::NativeSpeechHost;

use super::{IdleUnload, LocalVoice};

impl LocalVoice {
    /// Writes worker crashes, and why an engine cannot start, to the app's log
    /// (`warn("worker crashed", …)`). Never a transcript.
    pub(super) fn log_to(&self, journal: &Arc<Journal>) {
        fn warn(journal: &Journal, message: &str, details: &Value) {
            // The worker's own words, and what the system said of it.
            let details = aiden_shared::redaction::redact_diagnostic_text(&aiden_json::to_string(details));
            eprintln!("[local-speech] {message} {details}");
            let values = [LegacyValue::Text(message.to_owned()), LegacyValue::Text(details)];
            journal.write_legacy(Level::Warn, "local-speech", &values, false);
        }
        let crashes = Arc::clone(journal);
        self.host.on_crash(move |attempt, stderr| {
            let details = aiden_json::json!({ "attempt": attempt, "stderr": stderr.join("\n") });
            warn(&crashes, "worker crashed", &details);
        });
        let unavailable = Arc::clone(journal);
        self.host.on_engine_unavailable(move |reason| {
            warn(&unavailable, "engine unavailable", &aiden_json::json!({ "reason": reason }));
        });
    }

    /// `deleteLocalSpeechModel` off the UI thread: the worker holding the model is released (and
    /// has exited) before its files go, and no speech request runs in between. The result waits for
    /// [`Self::take_finished_deletes`].
    pub fn start_delete(&self, model_id: &str) -> bool {
        let mut jobs = self.deletes.lock().unwrap_or_else(PoisonError::into_inner);
        if !jobs.running.insert(model_id.to_owned()) {
            return false;
        }
        drop(jobs);
        let (host, manager, jobs, id) =
            (Arc::clone(&self.host), self.models(), Arc::clone(&self.deletes), model_id.to_owned());
        let idle = Arc::clone(&self.idle);
        std::thread::spawn(move || {
            let result = delete_local_speech_model(&host, &idle, &manager, &id);
            let mut jobs = jobs.lock().unwrap_or_else(PoisonError::into_inner);
            jobs.running.remove(&id);
            jobs.finished.push((id, result));
        });
        true
    }

    /// Model ids deleting now.
    pub fn deleting(&self) -> Vec<String> {
        self.deletes.lock().unwrap_or_else(PoisonError::into_inner).running.iter().cloned().collect()
    }

    /// Deletes that finished since the last call, with their results.
    pub fn take_finished_deletes(&self) -> Vec<(String, Result<(), String>)> {
        std::mem::take(&mut self.deletes.lock().unwrap_or_else(PoisonError::into_inner).finished)
    }
}

/// `deleteLocalSpeechModel`: releases `model_id` and removes its files while the speech lane is
/// held, so a queued warm-up or live preview cannot load it in between. Waits for the request in
/// progress, so never on the UI thread.
pub(crate) fn delete_local_speech_model(
    host: &NativeSpeechHost,
    idle: &Mutex<IdleUnload>,
    manager: &SpeechModelManager,
    model_id: &str,
) -> Result<(), String> {
    host.with_model_released(model_id, || {
        if host.held_model_id().is_none() {
            let mut state = idle.lock().unwrap_or_else(PoisonError::into_inner);
            if state.unloader.in_flight() == 0 {
                state.unloader.forget();
            }
        }
        manager.delete_model(model_id)
    })
    .map_err(|stopped| stopped.to_string())?
}

#[cfg(all(test, unix))]
mod delete_tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use aiden_voice_native::SpeechWorkerCommand;

    use super::*;

    const WORKER: &str = r#"import json, sys
for raw in iter(sys.stdin.readline, ""):
    frame = json.loads(raw).get("frame") or json.loads(raw)
    print(json.dumps({"version": frame["version"], "kind": "result", "requestId": frame["requestId"], "loadMs": 1}), flush=True)
"#;

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..20_000 {
            if done() {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(1));
        }
        panic!("waited too long: {what}");
    }

    /// local-speech.ts:308-318: a preload that comes while the files are going waits for them, so
    /// it cannot load a model that is half deleted.
    #[test]
    fn a_warm_up_waits_until_a_deleted_models_files_are_gone() {
        let temp = tempfile::tempdir().unwrap();
        let worker = temp.path().join("worker.py");
        std::fs::write(&worker, WORKER).unwrap();
        let command =
            SpeechWorkerCommand { program: PathBuf::from("python3"), args: vec!["-u".into(), worker.into_os_string()] };
        let voice = LocalVoice::with_command(temp.path(), command, PathBuf::new());
        let id = voice.catalog[0].id.clone();
        let spec = aiden_voice::local_speech::catalog::speech_model(&id).unwrap();
        // Enough files that deleting them takes far longer than a warm-up.
        let folder = voice.models_root.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        for index in 0..10_000 {
            std::fs::write(folder.join(index.to_string()), b"").unwrap();
        }
        let path = folder.to_string_lossy().into_owned();
        voice.host.warm(spec, &path, None).unwrap();

        assert!(voice.start_delete(&id));
        wait_until("the delete releases the model", || voice.host.held_model_id().is_none());
        voice.host.warm(spec, &path, None).unwrap();
        assert!(!folder.exists(), "nothing was loaded before the delete was done");
        wait_until("the delete ends", || !voice.deleting().contains(&id));
        assert_eq!(voice.take_finished_deletes(), [(id, Ok(()))]);
        voice.host.release();
    }
}
