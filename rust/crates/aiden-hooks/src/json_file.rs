//! Profile-owned JSON document, read once and rewritten atomically
//! (`main/services/hooks/hook-json-file.ts`).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;

type SanitizeFn<T> = Arc<dyn Fn(&Value) -> Result<T, String> + Send + Sync>;

/// A small profile-owned JSON document with serialized atomic writes.
pub struct HookJsonFile<T> {
    file_path: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    sanitize: SanitizeFn<T>,
    empty: Arc<dyn Fn() -> T + Send + Sync>,
    read_failed: AtomicBool,
    write_lock: Mutex<()>,
}

impl<T: Serialize + Send + Sync + 'static> HookJsonFile<T> {
    pub fn new(
        file_path: impl Fn() -> PathBuf + Send + Sync + 'static,
        sanitize: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
        empty: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        Self {
            file_path: Arc::new(file_path),
            sanitize: Arc::new(sanitize),
            empty: Arc::new(empty),
            read_failed: AtomicBool::new(false),
            write_lock: Mutex::new(()),
        }
    }

    pub async fn read(&self) -> Result<T, String> {
        let file = (self.file_path)();
        let display = file.display().to_string();
        let text = match tokio::fs::read_to_string(&file).await {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.read_failed.store(false, Ordering::SeqCst);
                return Ok((self.empty)());
            }
            Err(err) => {
                self.read_failed.store(true, Ordering::SeqCst);
                return Err(format!("{display} could not be read ({err})"));
            }
        };
        let raw: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(err) => {
                self.read_failed.store(true, Ordering::SeqCst);
                return Err(format!("{display} is not valid JSON ({err}); fix or remove it"));
            }
        };
        match (self.sanitize)(&raw) {
            Ok(value) => {
                self.read_failed.store(false, Ordering::SeqCst);
                Ok(value)
            }
            Err(err) => {
                self.read_failed.store(true, Ordering::SeqCst);
                Err(format!("{display} is not a hooks file ({err}); fix or remove it"))
            }
        }
    }

    pub async fn write(&self, value: &T) -> Result<(), String> {
        let file = (self.file_path)();
        if self.read_failed.load(Ordering::SeqCst) {
            return Err(format!("{} could not be loaded, so it was not changed.", file.display()));
        }
        let mut text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
        text.push('\n');
        let _guard = self.write_lock.lock().await;
        tokio::task::spawn_blocking(move || {
            let opts = WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() };
            write_file_atomic(&file, text.as_bytes(), opts).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn flush(&self) {
        let _guard = self.write_lock.lock().await;
    }
}
