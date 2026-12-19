//! Ports the desktop half of main/services/subagents/background-subagent-main.ts
//! `subagentNotificationsMain`: a background helper that needs the person's input, failed or
//! timed out posts one OS notification while the window is not focused (deduplicated per run
//! revision and state; label and fixed state phrase only).
//!
//! A click follows the deep link (`/chat/<id>?subagentRunId=<run>`) to the helper in its chat. The
//! command-line backends (`crate::notifications::SystemNotifications`) do not report clicks, so
//! there the notification only names the helper and its state.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_subagents::notifications::{
    SubagentNotificationDependencies, SubagentNotificationErrorStage, SubagentNotificationPayload,
    SubagentNotificationService, SubagentOsNotification,
};
use aiden_subagents::wire::SubagentRunSnapshotV2;

use aiden_chats::ChatStore;
use aiden_shell_core::route::decode_uri_component;

use crate::app::{AppEvent, UiEvent, UiSender};
use crate::subagents_ui::SubagentsEvent;

/// The app's `subagentNotificationsMain`.
pub struct DesktopSubagentNotifications {
    service: SubagentNotificationService,
    shared: Arc<Shared>,
    chats: Arc<ChatStore>,
}

struct Shared {
    /// `BrowserWindow.getFocusedWindow() !== null` (the window starts focused).
    focused: AtomicBool,
    /// Off under tests (loopback redirect): the notification is recorded, never posted.
    system: AtomicBool,
    /// Every notification shown, newest last (title, body).
    shown: Mutex<Vec<(String, String)>>,
}

struct Deps {
    shared: Arc<Shared>,
    chats: Arc<ChatStore>,
    /// The window a clicked helper opens in.
    ui: Option<UiSender>,
}

/// The chat and run of a [`aiden_subagents::notifications::build_subagent_deep_link_path`] link.
fn linked_run(path: &str) -> Option<(String, String)> {
    let (chat, run) = path.strip_prefix("/chat/")?.split_once("?subagentRunId=")?;
    Some((decode_uri_component(chat)?, decode_uri_component(run)?))
}

struct Notification {
    shared: Arc<Shared>,
    payload: SubagentNotificationPayload,
    click: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl SubagentOsNotification for Notification {
    fn on_click(&self, handler: Box<dyn Fn() + Send + Sync>) {
        *self.click.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::from(handler));
    }

    fn show(&self) -> Result<(), String> {
        self.shared
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((self.payload.title.clone(), self.payload.body.clone()));
        if self.shared.system.load(Ordering::Acquire) {
            use aiden_remote_host::pairing_requests::{
                PairingRequestNotificationContent, PairingRequestNotifierSystem,
            };
            let system = crate::notifications::SystemNotifications::new();
            if system.is_supported() {
                let click = self.click.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let content = PairingRequestNotificationContent {
                    title: self.payload.title.clone(),
                    body: self.payload.body.clone(),
                };
                system
                    .notify(&content, click.unwrap_or_else(|| Arc::new(|| {})))
                    .map_err(|()| "Background subagent notification delivery failed.".to_owned())?;
            }
        }
        Ok(())
    }
}

impl SubagentNotificationDependencies for Deps {
    fn is_supported(&self) -> bool {
        true
    }

    fn is_app_focused(&self) -> bool {
        self.shared.focused.load(Ordering::Acquire)
    }

    fn chat_exists(&self, chat_id: String) -> Pin<Box<dyn Future<Output = Result<bool, String>> + Send>> {
        let exists = self.chats.get_meta(&chat_id).map(|meta| meta.is_some()).map_err(|error| error.to_string());
        Box::pin(async move { exists })
    }

    fn create(&self, payload: SubagentNotificationPayload) -> Result<Arc<dyn SubagentOsNotification>, String> {
        Ok(Arc::new(Notification { shared: Arc::clone(&self.shared), payload, click: Mutex::new(None) }))
    }

    fn open_path(&self, path: String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> {
        if let (Some(ui), Some((chat_id, run_id))) = (&self.ui, linked_run(&path)) {
            ui.send(UiEvent::App(AppEvent::Subagents(SubagentsEvent::OpenRun { chat_id, run_id })));
        }
        Box::pin(async { Ok(()) })
    }

    fn on_error(&self, stage: SubagentNotificationErrorStage, _error: &str) {
        let stage = match stage {
            SubagentNotificationErrorStage::Delivery => "delivery",
            SubagentNotificationErrorStage::Navigation => "navigation",
        };
        eprintln!("[subagents] Background subagent notification {stage} failed.");
    }
}

impl DesktopSubagentNotifications {
    /// A notifier over the app's chat store; system posting starts off.
    pub fn new(chats: Arc<ChatStore>) -> Self {
        let shared = Arc::new(Shared {
            focused: AtomicBool::new(true),
            system: AtomicBool::new(false),
            shown: Mutex::new(Vec::new()),
        });
        let deps = Arc::new(Deps { shared: Arc::clone(&shared), chats: Arc::clone(&chats), ui: None });
        Self { service: SubagentNotificationService::new(deps), shared, chats }
    }

    /// Opens a clicked helper in `ui`'s window.
    #[must_use]
    pub fn with_opener(mut self, ui: UiSender) -> Self {
        let deps = Deps { shared: Arc::clone(&self.shared), chats: Arc::clone(&self.chats), ui: Some(ui) };
        self.service = SubagentNotificationService::new(Arc::new(deps));
        self
    }

    /// Lets notifications reach the system (the real app; tests keep them recorded only).
    pub fn enable_system_notifications(&self) {
        self.shared.system.store(true, Ordering::Release);
    }

    /// The window gained or lost focus.
    pub fn set_window_focused(&self, focused: bool) {
        self.shared.focused.store(focused, Ordering::Release);
    }

    /// `subagentNotificationsMain.notify(snapshot)` for a background lifecycle snapshot.
    pub fn notify(&self, snapshot: &SubagentRunSnapshotV2) -> bool {
        self.service.notify(snapshot)
    }

    /// Every notification shown so far (title, body).
    pub fn shown(&self) -> Vec<(String, String)> {
        self.shared.shown.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_subagents::wire::{SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunStateV2};

    fn snapshot(execution: SubagentExecutionModeV2, state: SubagentRunStateV2, revision: u64) -> SubagentRunSnapshotV2 {
        serde_json::from_value(serde_json::json!({
            "version": 2, "runId": "run-bg-1", "groupId": "group-1", "generationId": "gen-1",
            "chatId": "chat-1", "workspaceId": "ws-1", "childId": "child-1", "depth": 1,
            "execution": execution, "context": SubagentContextModeV2::Fresh, "authorityRevision": 1,
            "role": SubagentRole::Scout, "label": "Audit auth middleware", "taskPreview": "Check auth",
            "state": state, "revision": revision, "startedAt": 1_000, "updatedAt": 2_000,
            "modelId": "model-1", "turns": 1, "tools": 0, "tokens": 0, "warnings": []
        }))
        .expect("snapshot")
    }

    /// The desktop notifier posts a background helper's attention state only while the window is
    /// away, once per run revision and state, and never for a foreground helper.
    #[test]
    fn notifies_background_attention_only_while_unfocused_and_once_per_revision() {
        let tmp = tempfile::tempdir().unwrap();
        let chats = Arc::new(ChatStore::new(tmp.path().join("chats"), Default::default()));
        let notifier = DesktopSubagentNotifications::new(chats);
        let attention = snapshot(SubagentExecutionModeV2::Background, SubagentRunStateV2::NeedsAttention, 3);

        assert!(!notifier.notify(&attention), "the focused window gets no OS notification");
        notifier.set_window_focused(false);
        assert!(notifier.notify(&attention));
        assert!(!notifier.notify(&attention), "the same revision and state notify once");
        assert!(!notifier.notify(&snapshot(SubagentExecutionModeV2::Foreground, SubagentRunStateV2::Failed, 4)));
        assert!(notifier.notify(&snapshot(SubagentExecutionModeV2::Background, SubagentRunStateV2::Failed, 4)));
        assert_eq!(
            notifier.shown(),
            vec![
                ("Audit auth middleware".to_owned(), "Needs your input".to_owned()),
                ("Audit auth middleware".to_owned(), "Stopped with an error".to_owned()),
            ]
        );
    }
}
