//! What the desktop tells paired phones changed (`GET /inbox/events`, contract revision 74).
//!
//! TS taps `onBroadcast` and the chat, config and run stores (`aiden-remote-service-main.ts`).
//! This app has no broadcast bus, so the stores and the window's event queue report to one
//! [`RemoteChanges`], which the Remote runtime follows once it serves phones. A hint carries only
//! a domain name; the phone re-reads what it shows.

use std::sync::{Arc, OnceLock, Weak};

use aiden_config::StoreHooks;
use aiden_json::Value;
use aiden_remote_host::HostResult;
use aiden_remote_host::inbox_hints::{InboxHintChatSource, InboxHintChats, InboxHintService, InboxHints};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::seamless_sync::InboxHintDomain;

use super::{DesktopRemoteRuntime, lock};
use crate::app::{AppEvent, UiEvent};
use crate::bots::inventory_changes::BotInventoryChanges;
use crate::providers::codex::CodexUiEvent;
use crate::providers::{Event as ProviderEvent, ProviderReply};
use crate::schedule_runtime::ScheduleUiEvent;

/// Something a paired device may be showing changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteChange {
    /// A chat's metadata, activity, read marker or triage.
    Chats,
    /// A workspace or its artifacts.
    Workspaces,
    /// The configured providers, their sign-ins or the model new chats use.
    Models,
    Schedules,
    KeepAwake,
    /// A Bot, its attention, its memory or its computer.
    Bots,
}

type Listener = Box<dyn Fn(RemoteChange) + Send + Sync>;

/// Where the app's stores report changes; silent until the Remote runtime follows it.
#[derive(Clone, Default)]
pub struct RemoteChanges {
    listener: Arc<OnceLock<Listener>>,
    /// Where the same stores report what running Bot replies were checked against.
    pub bot_inventory: BotInventoryChanges,
}

impl RemoteChanges {
    /// Reports `change`.
    pub fn note(&self, change: RemoteChange) {
        if let Some(listener) = self.listener.get() {
            listener(change);
        }
    }

    /// Hears every later change; the first follower wins.
    fn follow(&self, listener: impl Fn(RemoteChange) + Send + Sync + 'static) {
        self.listener.set(Box::new(listener)).ok();
    }

    /// A chat store's `onChange`, whatever snapshot it passes.
    pub fn chat_listener<T: ?Sized>(&self) -> Arc<dyn Fn(&T) + Send + Sync> {
        let changes = self.clone();
        Arc::new(move |_| changes.note(RemoteChange::Chats))
    }

    /// `hooks` with every saved workspace and provider reported, whichever part of the app saved
    /// it, and `config.json` edited outside the app (`app:config-externally-changed`).
    pub fn store_hooks(&self, hooks: StoreHooks) -> StoreHooks {
        let report = |key: &'static str, change: RemoteChange| {
            let changes = self.clone();
            Arc::new(move |previous: Option<&Value>, next: &Value| {
                if previous.is_none_or(|previous| previous.get(key) != next.get(key)) {
                    changes.note(change);
                }
                Ok(())
            })
        };
        let providers = report("providers", RemoteChange::Models);
        self.bot_inventory.store_hooks(StoreHooks {
            before_portable_external_cache_commit: Some(providers.clone()),
            after_portable_write_publish: Some(providers),
            after_local_write_publish: Some(report("workspaces", RemoteChange::Workspaces)),
            ..hooks
        })
    }

    /// Reports the change an event of the window's queue announces.
    pub fn note_event(&self, event: &UiEvent) {
        let change = match event {
            UiEvent::App(AppEvent::WorkspacesChanged) => RemoteChange::Workspaces,
            UiEvent::App(AppEvent::KeepAwakeChanged) => RemoteChange::KeepAwake,
            UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::Changed)) => RemoteChange::Schedules,
            UiEvent::App(AppEvent::RemoteChatChanged { .. }) => RemoteChange::Chats,
            UiEvent::App(AppEvent::AppControlChanged { control, .. }) if control == "models.newChat" => {
                RemoteChange::Models
            }
            UiEvent::Providers(event) if changes_models(event) => RemoteChange::Models,
            _ => return,
        };
        self.note(change);
    }
}

/// `providers:auth:done`, `providers:auth:status-changed` and `providers:harness:changed`.
fn changes_models(event: &ProviderEvent) -> bool {
    match event {
        ProviderEvent::HarnessChanged(_)
        | ProviderEvent::Codex(CodexUiEvent::StatusChanged { .. } | CodexUiEvent::Done { .. }) => true,
        ProviderEvent::Request { reply, .. } => matches!(
            **reply,
            ProviderReply::Provider(Ok(_))
                | ProviderReply::KeyStored { .. }
                | ProviderReply::Removed(Ok(()))
                | ProviderReply::CodexLogout(Ok(()))
        ),
        _ => false,
    }
}

/// The chats this host lists, once its API is served.
pub(super) struct ServedChats(pub(super) Weak<DesktopRemoteRuntime>);

impl InboxHintChatSource for ServedChats {
    fn host_feed_chats(&self) -> BoxFut<'_, HostResult<InboxHintChats>> {
        Box::pin(async move {
            let chats = self
                .0
                .upgrade()
                .and_then(|runtime| lock(&runtime.served).as_ref().and_then(|served| served.chats.clone()));
            chats.map_or_else(|| Ok(InboxHintChats::default()), |chats| chats.host_feed_chats())
        })
    }
}

impl DesktopRemoteRuntime {
    /// `inboxHints`, built once per runtime and following every change from then on.
    pub fn inbox_hints(self: &Arc<Self>, runtime: tokio::runtime::Handle) -> Arc<InboxHintService> {
        let mut created = false;
        let hints = self.inbox_hints.get_or_init(|| {
            created = true;
            InboxHints::start(Arc::new(ServedChats(Arc::downgrade(self))), runtime)
        });
        if created {
            let follower = Arc::downgrade(self);
            self.deps.changes.follow(move |change| {
                if let Some(runtime) = follower.upgrade() {
                    runtime.note_change(change);
                }
            });
            let mut hooks = lock(&self.host_feed_hooks);
            let indexed = hints.clone();
            let index = self.deps.chats.on_index_changed(move || indexed.note_chats_changed());
            hooks.push(Box::new(move || drop(index)));
            if let Some(journal) = self.deps.run_records.journal() {
                let noted = hints.clone();
                hooks.push(journal.on_change(Arc::new(move |summary, removed| {
                    noted.note_run_changed(&summary.chat_id, removed);
                })));
            }
        }
        Arc::clone(hints.service())
    }

    /// Refreshes the paired computers' feed and hints the paired phones.
    pub(super) fn note_change(&self, change: RemoteChange) {
        if let Some(feed) = self.host_feed.get()
            && matches!(change, RemoteChange::Chats | RemoteChange::Workspaces | RemoteChange::Bots)
        {
            feed.invalidate();
        }
        let Some(hints) = self.inbox_hints.get() else { return };
        match change {
            RemoteChange::Chats => hints.note_chats_changed(),
            RemoteChange::Workspaces => hints.notify(InboxHintDomain::Workspaces),
            RemoteChange::Models => hints.notify(InboxHintDomain::Models),
            RemoteChange::Schedules => hints.notify(InboxHintDomain::Schedules),
            RemoteChange::KeepAwake => hints.notify(InboxHintDomain::KeepAwake),
            RemoteChange::Bots => hints.notify_bots(),
        }
    }

    /// Ends every phone's hint stream; a phone may subscribe again (Remote Access turned off).
    pub fn disconnect_inbox_hints(&self) {
        if let Some(hints) = self.inbox_hints.get() {
            hints.service().disconnect_all();
        }
    }

    /// Ends every phone's hint stream for good (the app quits).
    pub fn close_inbox_hints(&self) {
        if let Some(hints) = self.inbox_hints.get() {
            hints.service().close();
        }
    }

    /// Ends a device's host-side subscriptions without cancelling any work of this computer.
    pub(super) fn end_device_subscriptions(&self, device_id: &str) {
        if let Some(runs) = self.host_runs_service.get() {
            runs.revoke_device(device_id);
        }
        if let Some(progress) = self.chat_progress.get() {
            progress.revoke_device(device_id);
        }
        if let Some(feed) = self.host_feed.get() {
            feed.revoke_device(device_id);
        }
        if let Some(hints) = self.inbox_hints.get() {
            hints.service().revoke_device(device_id);
        }
        self.revoke_push_device(device_id);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::json;
    use aiden_provider_prefs::types::Provider;
    use aiden_remote_host::inbox_hints::InboxHintCursor;
    use aiden_remote_host::streams::service::Pull;
    use aiden_remote_proto::Capability;

    use super::*;
    use crate::app::App;
    use crate::launch::{bootstrap, launch_env, test_profile};

    /// The domains of the next hint frame.
    async fn next_domains(feed: &mut InboxHintCursor) -> Vec<String> {
        loop {
            match feed.pull() {
                Pull::Frames(frames) => {
                    let data = frames[0].lines().find_map(|line| line.strip_prefix("data: ")).expect("data line");
                    let event = aiden_json::parse(data).expect("hint JSON");
                    let domains = event.get("domains").and_then(Value::as_array).cloned().unwrap_or_default();
                    return domains.iter().filter_map(|domain| domain.as_str().map(str::to_owned)).collect();
                }
                Pull::Wait => {
                    let open = tokio::time::timeout(Duration::from_secs(10), feed.changed()).await.expect("a hint");
                    assert!(open, "the feed closed");
                }
                _ => panic!("the feed closed"),
            }
        }
    }

    // rust-only: this app's stores and events stand in for main's `onBroadcast` tap.
    #[test]
    fn a_change_made_in_the_app_reaches_a_subscribed_phone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = test_profile(dir.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
        bootstrap(&paths).expect("bootstrap profile");
        let mut app = App::new(paths, launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0)));
        app.start(Arc::new(|| {}));
        let remote = app.services.remote.runtime_for_test().expect("attached remote runtime");
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio");
        runtime.block_on(async {
            let service = remote.inbox_hints(tokio::runtime::Handle::current());
            let grants =
                [Capability::ChatRead, Capability::WorkspaceRead, Capability::ScheduleRead, Capability::BotRead];
            let mut feed = service.open("phone", &grants, || Ok(()), Arc::new(|| {})).expect("subscribe");
            assert!(next_domains(&mut feed).await.is_empty(), "`ready` names no domain");

            let workspace = json!({
                "id": "ws-hint", "name": "Hint", "folderPath": dir.path().to_string_lossy().as_ref(), "permission": "ask",
                "createdAt": 1.0, "updatedAt": 1.0,
            });
            app.services.stores.save_workspace(&workspace, None).expect("save workspace");
            assert_eq!(next_domains(&mut feed).await, ["workspaces"]);

            let provider = Provider {
                id: "hint-provider".to_owned(),
                kind: "openai".to_owned(),
                label: "Hint".to_owned(),
                base_url: "http://127.0.0.1:1/v1".to_owned(),
                models: vec!["hint-model".to_owned()],
                ..Provider::default()
            };
            crate::providers::save_provider(&app.services.stores, &provider).expect("save provider");
            assert_eq!(next_domains(&mut feed).await, ["models"]);

            app.services.remote_changes.note_event(&UiEvent::App(AppEvent::KeepAwakeChanged));
            app.services
                .remote_changes
                .note_event(&UiEvent::App(AppEvent::Scheduled(ScheduleUiEvent::Changed)));
            let mut both = next_domains(&mut feed).await;
            both.sort();
            assert_eq!(both, ["keep_awake", "schedules"]);

            // Turning Remote Access off drops the stream; quitting refuses the next one.
            remote.disconnect_inbox_hints();
            assert!(feed.is_closed());
            assert!(service.open("phone", &grants, || Ok(()), Arc::new(|| {})).is_ok());
            remote.close_inbox_hints();
            assert!(service.open("phone", &grants, || Ok(()), Arc::new(|| {})).is_err());
        });
    }
}
