//! Alerts on paired phones while their app is closed (contract revision 76, `docs/push.md`).
//!
//! One push service per runtime hears this app's runs, Bot messages and Bots waiting for the
//! person. It sends nothing while the build names no relay or Remote Access is off.

use std::sync::{Arc, OnceLock};

use aiden_bot_runtime::bot_handoffs::BotHandoffs;
use aiden_bots::bot_store::BotStore;
use aiden_bots::delivery::funnel::BotDeliveryInput;
use aiden_remote_server::push::host::HostPush;
use aiden_remote_server::push::{PushRegistry, PushRoutes, PushService, PushServiceDeps};

use super::inbox_hints::ServedChats;
use super::{DesktopRemoteRuntime, lock};

/// Where the Bot delivery funnel sends what a phone should hear; silent until the Remote runtime
/// follows it.
#[derive(Clone, Default)]
pub struct BotPushSink(Arc<OnceLock<HostPush>>);

impl BotPushSink {
    /// The funnel's `push`.
    pub fn deliver(&self, input: &BotDeliveryInput) {
        if let Some(push) = self.0.get() {
            push.deliver(input);
        }
    }
}

/// What this app's Bots tell the push service.
#[derive(Clone)]
pub struct BotPushSources {
    /// The Bots' names.
    pub bots: Arc<BotStore>,
    /// Bots waiting for the person at this computer.
    pub handoffs: Arc<BotHandoffs>,
    /// The delivery funnel's messages.
    pub sink: BotPushSink,
}

/// The runtime's alerts and the routes phones register through.
pub(crate) struct DesktopPush {
    /// Its [`HostPush::while_served`] is what turns the alerts on and off.
    pub(crate) host: HostPush,
    pub(crate) routes: Arc<PushRoutes>,
}

impl DesktopRemoteRuntime {
    /// Built once per runtime and following this app from then on.
    pub(crate) fn push(
        self: &Arc<Self>,
        registry: Arc<dyn PushRegistry>,
        instance_id: &str,
        runtime: tokio::runtime::Handle,
    ) -> &DesktopPush {
        let mut created = false;
        let push = self.push.get_or_init(|| {
            created = true;
            let clock = Arc::clone(&self.deps.clock);
            let service = PushService::new(PushServiceDeps {
                registry,
                sender: Arc::clone(&self.deps.push_sender),
                random: Arc::clone(&self.deps.random),
                now: Arc::new(move || clock.now_ms()),
                instance_id: instance_id.to_owned(),
            });
            let bots = self.deps.bot_push.as_ref().map(|sources| Arc::clone(&sources.bots));
            let name = Arc::new(move |bot_id: &str| Some(bots.as_ref()?.get(bot_id).ok()??.name));
            let chats = Arc::new(ServedChats(Arc::downgrade(self)));
            let host = HostPush::new(service.clone(), chats, name, instance_id, runtime);
            DesktopPush { host, routes: PushRoutes::new(service) }
        });
        if created {
            if let Some(journal) = self.deps.run_records.journal() {
                lock(&self.host_feed_hooks).push(push.host.follow_runs(journal));
            }
            if let Some(sources) = &self.deps.bot_push {
                sources.sink.0.set(push.host.clone()).ok();
                let (host, handoffs) = (push.host.clone(), Arc::downgrade(&sources.handoffs));
                let stop = sources.handoffs.on_change(move |bot_id| {
                    let waiting = handoffs.upgrade().map(|handoffs| handoffs.pending(Some(bot_id)));
                    let ids = waiting.into_iter().flatten().map(|wait| wait.wait_id).collect();
                    host.hand_off(bot_id, ids);
                });
                lock(&self.host_feed_hooks).push(Box::new(move || stop.call()));
            }
        }
        push
    }

    /// Forgets a revoked phone's Live Activities; its registration goes with its state record.
    pub(super) fn revoke_push_device(&self, device_id: &str) {
        if let Some(push) = self.push.get() {
            push.host.service().revoke_device(device_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener};
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use aiden_bot_runtime::bot_handoffs::BotHandoffRequest;
    use aiden_bot_runtime::contracts::{BotHandoffKind, BotHandoffSource};
    use aiden_bots::delivery::log::BotDeliveryClass;
    use aiden_bots::types::{BotCreateInput, BotUpdateInput, default_bot_interruptions};
    use aiden_chats::store::NewChat;
    use aiden_core::{EnvSnapshot, Platform};
    use aiden_json::{Value, json};
    use aiden_remote_crypto::open_push_preview;
    use aiden_remote_host::state::{DeviceType, IssueDeviceInput};
    use aiden_remote_host::util::BoxFut;
    use aiden_remote_proto::Capability;
    use aiden_remote_server::push::{PushOutcome, PushSender, RelaySendRequest};
    use aiden_remote_server::run_records::RunRecordOrigin;
    use base64::Engine as _;

    use super::*;
    use crate::app::App;
    use crate::launch::{bootstrap, launch_env, test_profile};

    /// Stands in for the relay: what each alert says, opened with the phone's key.
    struct Relay(Sender<(String, String)>);

    impl PushSender for Relay {
        fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome> {
            let body = request.to_value();
            let sealed = body.get("sealed").and_then(Value::as_str).expect("a sealed preview");
            let preview = open_push_preview(&[7; 32], request.kind(), sealed).expect("sealed for this phone");
            drop(self.0.send((preview.title, preview.body)));
            Box::pin(async { PushOutcome::Sent })
        }
    }

    fn message(bot_id: &str, key: &str, body: &str) -> BotDeliveryInput {
        BotDeliveryInput {
            bot_id: bot_id.to_owned(),
            class: BotDeliveryClass::Issue,
            required_capability: None,
            dedupe_key: key.to_owned(),
            title: "Needs you".to_owned(),
            body: body.to_owned(),
            status: "info".to_owned(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        }
    }

    fn handoff(bot_id: &str) -> BotHandoffRequest {
        BotHandoffRequest {
            bot_id: bot_id.to_owned(),
            wait_id: "wait-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            kind: BotHandoffKind::Action,
            action: "Approve the release".to_owned(),
            why: None,
            open: None,
            origin: None,
            target: None,
            source: BotHandoffSource::Tool,
            rule: None,
            browser_target: None,
            signal: None,
        }
    }

    fn next(alerts: &Receiver<(String, String)>) -> (String, String) {
        alerts.recv_timeout(Duration::from_secs(10)).expect("an alert")
    }

    fn said(body: &str) -> (String, String) {
        ("Scout".to_owned(), body.to_owned())
    }

    /// The app over the profile in `dir`, started, and what its phones hear.
    fn launch(dir: &Path) -> (App, Receiver<(String, String)>) {
        let paths = test_profile(dir);
        std::fs::create_dir_all(paths.user_data.join("chats")).expect("chats dir");
        bootstrap(&paths).expect("bootstrap profile");
        let env = EnvSnapshot::from_pairs([("AIDEN_REMOTE_LOOPBACK_ONLY", "1")]);
        let mut app = App::new(paths, launch_env(&env, Platform::MacOs, (1280.0, 800.0)));
        let (relay, alerts) = channel();
        app.services.remote.set_push_sender_for_test(Arc::new(Relay(relay)));
        app.start(Arc::new(|| {}));
        (app, alerts)
    }

    fn background(app: &App) -> &tokio::runtime::Runtime {
        &app.services.background.as_ref().expect("the app started").runtime
    }

    /// Saves a port pair as this computer's. Every app tries the same default pair first, so another
    /// test process could take that one while Remote Access is off here. The pair lies below the ports
    /// the system hands out: the other tests here ask for those all the time and would get this one.
    fn save_a_port_of_its_own(app: &App) -> u16 {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let free = |port: u32| TcpListener::bind((Ipv4Addr::LOCALHOST, u16::try_from(port).ok()?)).ok();
        let first = std::process::id() % 5_000;
        let port = std::iter::repeat_with(|| 10_000 + (first + NEXT.fetch_add(1, Ordering::Relaxed)) % 5_000 * 2)
            .take(1_000)
            .find(|port| free(*port).is_some() && free(port + 1).is_some())
            .expect("a free port pair");
        let runtime = background(app);
        let registry = app.services.remote.mcp_parts(runtime).expect("the state registry").registry;
        runtime.block_on(registry.commit_lan_port(i64::from(port))).expect("saved");
        u16::try_from(port).expect("a port")
    }

    /// A phone pairs, then takes the grants an alert needs, then registers for alerts.
    fn register(app: &App, port: u16, name: &str) -> String {
        let runtime = background(app);
        let registry = app.services.remote.mcp_parts(runtime).expect("the state registry").registry;
        let phone = runtime
            .block_on(registry.issue_device(IssueDeviceInput {
                name: name.to_owned(),
                device_type: Some(DeviceType::Iphone),
                client_version: "1.0".to_owned(),
                capabilities: Some(vec![Capability::ChatRead, Capability::BotRead]),
                accepts_bot_capabilities: true,
                ..IssueDeviceInput::default()
            }))
            .expect("a paired phone");
        let accepts = ["push:alerts", "runs:observe", "bot:issues", "bot:handoffs"];
        let id = phone.device.id;
        let upgraded = runtime.block_on(registry.upgrade_device_capabilities(&id, &accepts)).expect("saved");
        assert!(upgraded.is_some(), "the phone takes the grants");
        let registration = json!({
            "platform": "ios", "apnsEnvironment": "production", "token": "a".repeat(64),
            "previewKey": base64::engine::general_purpose::STANDARD.encode([7; 32]),
            "preferences": {
                "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
                "scheduledTasks": true, "showMessageText": true
            }
        });
        let answer = Command::new("curl")
            .args(["-s", "-k", "--max-time", "30", "-X", "PUT", "-H", "aiden-protocol-version: 1"])
            .args(["-H", "content-type: application/json", "-H", "idempotency-key: push-register-0001"])
            .arg("-H")
            .arg(format!("authorization: Bearer {}", phone.credential))
            .args(["--data-binary", &aiden_json::to_string(&registration)])
            .arg(format!("https://127.0.0.1:{port}/api/aiden/v1/device/push"))
            .output()
            .expect("curl runs");
        let answer = String::from_utf8_lossy(&answer.stdout).into_owned();
        let enabled = aiden_json::parse(&answer).ok().and_then(|body| body.get("enabled").and_then(Value::as_bool));
        assert_eq!(enabled, Some(true), "{answer}");
        id
    }

    /// A Bot without quiet hours: a new one keeps quiet from 22:00 to 07:00, and these tests run at
    /// any time of day.
    fn create_bot(app: &App) -> String {
        let bots = &app.services.bots.runtime.bot_store;
        let input = BotCreateInput::new("Scout", "Watch the release.");
        let bot = bots.create(&input).expect("a Bot");
        let mut awake = default_bot_interruptions();
        awake.quiet_hours.enabled = false;
        let update = BotUpdateInput::identity(&bot.id, bot.revision, &input);
        bots.update(&BotUpdateInput { interruptions: Some(awake), ..update }).expect("quiet hours off").id
    }

    fn deliver(app: &App, bot: &str, key: &str, body: &str) {
        let funnel = &app.services.bots.runtime.services.delivery_funnel;
        funnel.deliver(&message(bot, key, body)).expect("delivered");
    }

    // rust-only: main's desktop host is wired in `aiden-remote-service-main.ts`, which has no test.
    #[test]
    fn a_registered_phone_hears_runs_and_bots_until_remote_access_is_off_or_it_is_revoked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (app, alerts) = launch(dir.path());
        let next = || next(&alerts);
        let (runtime, remote) = (background(&app), &app.services.remote);
        let port = save_a_port_of_its_own(&app);
        remote.set_enabled(runtime, true).expect("Remote Access on");
        let phone = register(&app, port, "Test phone");
        assert!(alerts.try_recv().is_err(), "starting the app and registering a phone send nothing");

        // A run of a chat, by its title.
        let chat = NewChat { title: Some("Build fix".into()), ..NewChat::default() };
        let chat = app.services.chats.create(chat).expect("a chat");
        let chat_id = chat.get("id").and_then(Value::as_str).expect("a chat id").to_owned();
        let run = |id: &str| {
            app.services.run_records.begin(id, &chat_id, RunRecordOrigin::Renderer);
            app.services.run_records.publish(id, "chat:done", &json!({}));
        };
        run("run-1");
        assert_eq!(next().0, "Build fix");

        // A Bot's message, also while its chat is in front here, and a step only a person can do.
        let bots = &app.services.bots.runtime;
        let bot = create_bot(&app);
        deliver(&app, &bot, "issue:1", "Sign in again.");
        assert_eq!(next(), said("Sign in again."));
        bots.services.set_window_focused(true);
        bots.services.set_chat_in_front(Some(&bot));
        bots.services.clear_recorded_banners();
        deliver(&app, &bot, "issue:2", "Still waiting.");
        assert!(bots.services.recorded_banners().is_empty());
        assert_eq!(next(), said("Still waiting."));
        let waiting = bots.handoffs.request(handoff(&bot));
        assert_eq!(next(), said("A Bot needs you"));
        drop(waiting);

        // Off: nothing leaves this computer. On again: the next change does, and only that one.
        remote.set_enabled(runtime, false).expect("Remote Access off");
        run("run-2");
        remote.set_enabled(runtime, true).expect("Remote Access on again");
        deliver(&app, &bot, "issue:3", "Back.");
        assert_eq!(next(), said("Back."));

        // A phone that is no longer paired hears nothing more; the other one does.
        register(&app, port, "New phone");
        remote.revoke_device(runtime, &phone).expect("revoked");
        deliver(&app, &bot, "issue:4", "One phone.");
        assert_eq!(next(), said("One phone."));

        // Quitting ends it.
        remote.stop_and_settle(runtime.handle());
        run("run-3");
        assert_eq!(alerts.recv_timeout(Duration::from_millis(200)).ok(), None);
    }

    // rust-only: as above. The Remote services are also built with Remote Access off: at each launch
    // for the outside apps' server, and for the Settings page.
    #[test]
    fn a_registered_phone_hears_nothing_after_a_relaunch_or_a_failed_start_with_remote_access_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (app, _) = launch(dir.path());
        let port = save_a_port_of_its_own(&app);
        app.services.remote.set_enabled(background(&app), true).expect("Remote Access on");
        register(&app, port, "Test phone");
        let bot = create_bot(&app);
        app.services.remote.set_enabled(background(&app), false).expect("Remote Access off");
        drop(app);

        let (app, alerts) = launch(dir.path());
        let (runtime, remote) = (background(&app), &app.services.remote);
        remote.refresh(runtime);
        deliver(&app, &bot, "issue:1", "Off since the last launch.");
        drop(app.services.bots.runtime.handoffs.request(handoff(&bot)));

        // A program that was just starting may hold the closed port a moment longer.
        let tries = std::iter::repeat_with(|| {
            runtime.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
            TcpListener::bind((Ipv4Addr::LOCALHOST, port)).ok()
        });
        let taken = tries.take(1_000).flatten().next().expect("the saved port is free");
        remote.set_enabled(runtime, true).expect_err("the port is taken");
        deliver(&app, &bot, "issue:2", "Not turned on.");
        drop(taken);

        remote.set_enabled(runtime, true).expect("Remote Access on");
        deliver(&app, &bot, "issue:3", "On.");
        assert_eq!(next(&alerts), said("On."));
        assert_eq!(alerts.recv_timeout(Duration::from_millis(200)).ok(), None);
    }
}
