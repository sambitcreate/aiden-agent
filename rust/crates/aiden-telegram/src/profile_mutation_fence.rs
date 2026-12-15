//! Serializes profile reset/delete against Bot binding and synchronously
//! invalidates an in-flight binding as soon as a destructive mutation begins.
//! Port of `main/services/telegram/telegram-profile-mutation-fence.ts`.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Mutex as AsyncMutex;

/// Error message when a Telegram profile changes while a Bot binding is in flight.
pub const TELEGRAM_PROFILE_CHANGED_MESSAGE: &str =
    "The Telegram profile changed before the Bot connection finished. Try again.";

/// Admission handle passed to a binding operation running inside [`TelegramProfileMutationFence`].
#[derive(Clone)]
pub struct TelegramProfileMutationAdmission {
    profile: String,
    incarnation: u64,
    counter: Arc<AtomicU64>,
}

impl TelegramProfileMutationAdmission {
    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn incarnation(&self) -> u64 {
        self.incarnation
    }

    /// Assert that no destructive mutation has started on this profile since admission.
    pub fn assert_current(&self) -> Result<(), String> {
        if self.counter.load(Ordering::SeqCst) != self.incarnation {
            return Err(TELEGRAM_PROFILE_CHANGED_MESSAGE.to_owned());
        }
        Ok(())
    }
}

struct ProfileLane {
    lock: Arc<AsyncMutex<()>>,
    incarnation: Arc<AtomicU64>,
}

/// Per-profile serialization fence between bindings and destructive profile mutations.
#[derive(Default)]
pub struct TelegramProfileMutationFence {
    lanes: Mutex<HashMap<String, Arc<ProfileLane>>>,
}

impl TelegramProfileMutationFence {
    pub fn new() -> Self {
        Self::default()
    }

    fn lane(&self, profile: &str) -> Arc<ProfileLane> {
        let mut guard = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(profile.to_owned())
            .or_insert_with(|| {
                Arc::new(ProfileLane { lock: Arc::new(AsyncMutex::new(())), incarnation: Arc::new(AtomicU64::new(0)) })
            })
            .clone()
    }

    /// Run a Bot binding action serialized on `profile`, checking incarnation before and after.
    pub async fn run_binding<T, F, Fut>(&self, profile: &str, action: F) -> Result<T, String>
    where
        F: FnOnce(TelegramProfileMutationAdmission) -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let lane = self.lane(profile);
        let _guard = lane.lock.lock().await;
        let incarnation = lane.incarnation.load(Ordering::SeqCst);
        let admission = TelegramProfileMutationAdmission {
            profile: profile.to_owned(),
            incarnation,
            counter: Arc::clone(&lane.incarnation),
        };
        admission.assert_current()?;
        let result = action(admission.clone()).await?;
        admission.assert_current()?;
        Ok(result)
    }

    /// Synchronously invalidate any in-flight binding on `profile`, then run a destructive
    /// mutation (`reset`/`delete`) serialized behind the current lane holder.
    pub fn run_destructive<T, F, Fut>(&self, profile: &str, action: F) -> impl Future<Output = T> + use<T, F, Fut>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        let lane = self.lane(profile);
        // Invalidate synchronously BEFORE waiting for the serialized lane so an active
        // binding cannot commit after reset/delete has been requested.
        lane.incarnation.fetch_add(1, Ordering::SeqCst);
        async move {
            let _guard = lane.lock.lock().await;
            action().await
        }
    }
}

/// Process-wide Telegram profile mutation fence.
pub fn telegram_profile_mutation_fence() -> &'static TelegramProfileMutationFence {
    static INSTANCE: OnceLock<TelegramProfileMutationFence> = OnceLock::new();
    INSTANCE.get_or_init(TelegramProfileMutationFence::new)
}
