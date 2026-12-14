//! Per-chat scratch working directories for folderless ACP turns (`main/services/acp/scratch-directory.ts`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub type PrepareErrorCallback = Arc<dyn Fn(&std::io::Error) + Send + Sync>;

pub struct AcpScratchDirectories {
    root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    temp_root: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    on_prepare_error: Option<PrepareErrorCallback>,
    fallbacks: Mutex<HashMap<String, PathBuf>>,
}

fn safe_name(chat_id: &str) -> String {
    let sanitized: String = chat_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .take(80)
        .collect();
    if sanitized.is_empty() { "chat".to_owned() } else { sanitized }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn create_private_mkdtemp(parent: &Path) -> std::io::Result<PathBuf> {
    if !parent.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "temp root missing"));
    }
    for _ in 0..32 {
        let candidate = parent.join(format!("aiden-acp-scratch-{}", &Uuid::new_v4().simple().to_string()[..12]));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    drop(std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o700)));
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "failed to create scratch fallback"))
}

impl AcpScratchDirectories {
    pub fn new(
        root: impl Fn() -> PathBuf + Send + Sync + 'static,
        temp_root: Option<Arc<dyn Fn() -> PathBuf + Send + Sync>>,
        on_prepare_error: Option<PrepareErrorCallback>,
    ) -> Self {
        Self {
            root: Arc::new(root),
            temp_root: temp_root.unwrap_or_else(|| Arc::new(std::env::temp_dir)),
            on_prepare_error,
            fallbacks: Mutex::new(HashMap::new()),
        }
    }

    pub fn directory_for(&self, chat_id: &str) -> PathBuf {
        let directory = (self.root)().join(safe_name(chat_id));
        match create_private_dir(&directory) {
            Ok(()) => directory,
            Err(err) => {
                if let Some(cb) = &self.on_prepare_error {
                    cb(&err);
                }
                let mut fallbacks = self.fallbacks.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = fallbacks.get(chat_id) {
                    return existing.clone();
                }
                let parent = (self.temp_root)();
                let created = create_private_mkdtemp(&parent).unwrap_or(parent);
                fallbacks.insert(chat_id.to_owned(), created.clone());
                created
            }
        }
    }

    pub fn forget(&self, chat_id: &str) {
        let fallback = self.fallbacks.lock().unwrap_or_else(|e| e.into_inner()).remove(chat_id);
        let mut dirs = vec![(self.root)().join(safe_name(chat_id))];
        if let Some(fb) = fallback {
            let shared_temp = (self.temp_root)();
            if fb != shared_temp {
                dirs.push(fb);
            }
        }
        for dir in dirs {
            drop(std::fs::remove_dir_all(dir));
        }
    }
}
