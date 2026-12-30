//! The links a test keeps, in memory.

use super::*;

pub(super) struct MemoryLinkStorage {
    pub(super) saved: Mutex<Value>,
    pub(super) saves: AtomicUsize,
}

impl MemoryLinkStorage {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self { saved: Mutex::new(Value::Null), saves: AtomicUsize::new(0) })
    }
}

#[async_trait]
impl ChatLinkStorage for MemoryLinkStorage {
    async fn load(&self) -> Result<Value, String> {
        Ok(self.saved.lock().unwrap().clone())
    }

    async fn save(&self, document: ChatLinkDocument) -> Result<(), String> {
        self.saves.fetch_add(1, Ordering::SeqCst);
        *self.saved.lock().unwrap() = document.to_value();
        Ok(())
    }
}
