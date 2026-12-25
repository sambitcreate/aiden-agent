//! port-of: main/services/push/push-service.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::json;
use aiden_remote_crypto::{OsRandom, open_push_preview};
use aiden_remote_host::HostResult;
use aiden_remote_host::host_runs::{HostRunState, HostRunSummary};
use aiden_remote_host::state::{PushDevice, StoredPush};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_proto::push::PushRegistration;
use aiden_remote_server::push::contract::PushAlertKind;
use aiden_remote_server::push::events::{AlertBot, PushEvent, event_for_bot_routine};
use aiden_remote_server::push::{
    PushChats, PushOutcome, PushRegistry, PushSender, PushService, PushServiceDeps, RelaySendRequest,
};
use base64::Engine as _;
use tokio::sync::Notify;

use super::events::summary;

const EVERY_GRANT: [&str; 6] = ["push:alerts", "chat:read", "runs:observe", "bot:read", "bot:issues", "schedule:read"];

fn device(id: &str, platform: &str, key: [u8; 32], grants: &[&str], show_text: bool) -> PushDevice {
    let mut push = json!({
        "platform": platform,
        "token": if platform == "ios" { "a".repeat(64) } else { "fcm-token-1234567890".to_owned() },
        "previewKey": base64::engine::general_purpose::STANDARD.encode(key),
        "preferences": {
            "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
            "scheduledTasks": true, "showMessageText": show_text
        }
    });
    if platform == "ios" {
        push.as_object_mut().unwrap().insert("apnsEnvironment", "production".into());
    }
    PushDevice {
        device_id: id.to_owned(),
        capabilities: grants.iter().map(|grant| Capability::parse(grant).unwrap()).collect(),
        push: StoredPush {
            registration: PushRegistration::parse(&push).unwrap(),
            updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
        },
    }
}

pub(super) fn phone(id: &str) -> PushDevice {
    device(id, "ios", [3; 32], &EVERY_GRANT, true)
}

/// The paired phones, and the token each clear named.
pub(super) struct Phones(Mutex<Vec<PushDevice>>, Mutex<Vec<Option<String>>>);

impl Phones {
    pub(super) fn of(phones: Vec<PushDevice>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(phones), Mutex::default()))
    }
}

impl PushRegistry for Phones {
    fn list_push_devices(&self) -> BoxFut<'_, HostResult<Vec<PushDevice>>> {
        Box::pin(async { Ok(self.0.lock().unwrap().clone()) })
    }

    fn set_device_push<'a>(&'a self, _: &'a str, _: PushRegistration) -> BoxFut<'a, HostResult<StoredPush>> {
        unreachable!("the service never registers")
    }

    fn clear_device_push<'a>(&'a self, id: &'a str, expected: Option<&'a str>) -> BoxFut<'a, HostResult<bool>> {
        Box::pin(async move {
            self.1.lock().unwrap().push(expected.map(str::to_owned));
            let mut phones = self.0.lock().unwrap();
            let before = phones.len();
            phones.retain(|phone| {
                phone.device_id != id || expected.is_some_and(|token| phone.push.registration.token != token)
            });
            Ok(phones.len() < before)
        })
    }
}

/// What reached the relay. A request to `held.0` announces itself on `held.1` and answers `gone`
/// after `held.2`.
#[derive(Default)]
struct Relay {
    sent: Mutex<Vec<RelaySendRequest>>,
    gone: bool,
    held: Option<(String, Notify, Notify)>,
}

impl PushSender for Relay {
    fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome> {
        Box::pin(async move {
            let token = request.token().to_owned();
            self.sent.lock().unwrap().push(request);
            if let Some((held, started, release)) = &self.held
                && *held == token
            {
                started.notify_one();
                release.notified().await;
                return PushOutcome::Gone;
            }
            if self.gone { PushOutcome::Gone } else { PushOutcome::Sent }
        })
    }
}

impl Relay {
    fn kinds(&self) -> Vec<&'static str> {
        self.sent.lock().unwrap().iter().map(RelaySendRequest::kind).collect()
    }
}

struct Host {
    phones: Arc<Phones>,
    relay: Arc<Relay>,
    service: PushService,
}

fn host(phones: Vec<PushDevice>, relay: Relay) -> Host {
    let phones = Phones::of(phones);
    let relay = Arc::new(relay);
    let service = PushService::new(PushServiceDeps {
        registry: phones.clone(),
        sender: relay.clone(),
        random: Arc::new(OsRandom),
        now: Arc::new(|| 1_795_327_700_000),
        instance_id: "mac-1".to_owned(),
    });
    Host { phones, relay, service }
}

/// The chats phones may hear about.
struct Chats(Option<&'static str>);

impl PushChats for Chats {
    fn visible_title<'a>(&'a self, _: &'a str) -> BoxFut<'a, Option<String>> {
        Box::pin(async { self.0.map(str::to_owned) })
    }
}

async fn change(host: &Host, run: &HostRunSummary, title: Option<&'static str>) {
    host.service.note_run_change(run, false, Arc::new(Chats(title)), &|_| None).await;
}

fn run(id: &str, state: HostRunState, sequence: f64) -> HostRunSummary {
    HostRunSummary { run_id: id.to_owned(), state, last_sequence: sequence, ..summary() }
}

fn routine(id: &str, body: &str) -> PushEvent {
    let bot = AlertBot { id: "bot-cos", name: "Chief of Staff", instance_id: "mac-1" };
    event_for_bot_routine(bot, id, "Morning Roundup", body, false)
}

/// ts: seals per device with its own key and pairing tag, and respects grants and preferences
#[tokio::test]
async fn seals_per_device_with_its_own_key_and_pairing_tag_and_respects_grants_and_preferences() {
    let phones = vec![
        device("dev-a", "ios", [1; 32], &EVERY_GRANT, true),
        device("dev-b", "android", [2; 32], &EVERY_GRANT, false),
        // Without bot:read and chat:read it hears nothing about Bots.
        device("dev-c", "ios", [3; 32], &["push:alerts"], true),
    ];
    let host = host(phones, Relay::default());
    let event = routine("run-1", "2 urgent emails waiting.");
    host.service.notify(event.clone()).await;
    host.service.notify(event).await;

    let sent = host.relay.sent.lock().unwrap();
    let alerts: Vec<_> = sent
        .iter()
        .map(|request| {
            let body = request.to_value();
            let text = |key: &str| body.get(key).and_then(|value| value.as_str()).unwrap().to_owned();
            assert_eq!(text("kind"), "scheduled_run");
            (text("platform"), text("pairing"), text("sealed"))
        })
        .collect();
    let [(ios, ios_pairing, ios_sealed), (android, android_pairing, android_sealed)] = alerts.as_slice() else {
        panic!("{sent:?}")
    };
    assert_eq!((&**ios, &**android), ("ios", "android"));
    assert_ne!(ios_pairing, android_pairing);
    let body = |key: [u8; 32], sealed: &str| open_push_preview(&key, "scheduled_run", sealed).map(|p| p.body);
    assert_eq!(body([1; 32], ios_sealed).as_deref(), Some("2 urgent emails waiting."));
    assert_eq!(body([2; 32], ios_sealed), None);
    assert_eq!(body([2; 32], android_sealed).as_deref(), Some("Scheduled task finished"));
}

/// ts: forgets a token the relay reports as gone
#[tokio::test]
async fn forgets_a_token_the_relay_reports_as_gone() {
    let host = host(vec![phone("dev-gone")], Relay { gone: true, ..Relay::default() });
    host.service.notify(routine("r-1", "Update")).await;
    assert_eq!(*host.phones.0.lock().unwrap(), []);
    host.service.notify(routine("r-2", "Update")).await;
    assert_eq!(host.relay.kinds().len(), 1);
}

/// ts: pushes live activity update and end, and skips duplicate completion alert for the live activity device
#[tokio::test]
async fn pushes_live_activity_update_and_end_and_skips_the_duplicate_completion_alert() {
    let host = host(vec![phone("dev-ios")], Relay::default());
    host.service.register_live_activity("dev-ios", "run-42", &"b".repeat(64));
    change(&host, &run("run-42", HostRunState::Working, 1.0), Some("Build fix")).await;
    assert!(host.relay.kinds().is_empty());
    let mut waiting = run("run-42", HostRunState::NeedsApproval, 2.0);
    waiting.pending_approval_ids = vec!["ap-1".to_owned()];
    change(&host, &waiting, Some("Build fix")).await;
    assert_eq!(host.relay.kinds(), ["live_activity", "approval"]);

    host.relay.sent.lock().unwrap().clear();
    change(&host, &run("run-42", HostRunState::Done, 3.0), Some("Build fix")).await;
    let sent = host.relay.sent.lock().unwrap();
    let [RelaySendRequest::LiveActivity { update, .. }] = sent.as_slice() else { panic!("{sent:?}") };
    assert!(update.end);
    assert_eq!(update.alert_kind, Some(PushAlertKind::Completed));
}

/// ts: noteRunChange enforces chatAllowed isolation and requires runs:observe for Live Activity pushes
#[tokio::test]
async fn hidden_chats_push_nothing_and_live_activities_need_run_observation() {
    let without_observe = device("dev-no-observe", "ios", [3; 32], &["push:alerts", "chat:read"], true);
    let host = host(vec![without_observe, phone("dev-full")], Relay::default());
    change(&host, &run("run-hidden", HostRunState::Done, 1.0), None).await;
    assert!(host.relay.kinds().is_empty());

    host.service.register_live_activity("dev-no-observe", "run-obs", &"c".repeat(64));
    host.service.register_live_activity("dev-full", "run-obs", &"d".repeat(64));
    change(&host, &run("run-obs", HostRunState::Done, 1.0), Some("Visible chat")).await;
    let sent = host.relay.sent.lock().unwrap();
    let live: Vec<_> = sent.iter().filter(|request| request.kind() == "live_activity").map(|r| r.token()).collect();
    assert_eq!(live, ["d".repeat(64)]);
}

/// ts: stale 410 from an old token does not clear a newer registration or revoke its Live Activity
#[tokio::test]
async fn a_stale_410_from_an_old_token_does_not_clear_a_newer_registration_or_its_live_activity() {
    let held = Some(("a".repeat(64), Notify::new(), Notify::new()));
    let host = host(vec![phone("dev-rotate")], Relay { held, ..Relay::default() });
    host.service.register_live_activity("dev-rotate", "run-keep", &"f".repeat(64));
    let service = host.service.clone();
    let sending = tokio::spawn(async move { service.notify(routine("r-stale", "Update")).await });
    let (_, started, release) = host.relay.held.as_ref().unwrap();
    started.notified().await;
    "b".repeat(64).clone_into(&mut host.phones.0.lock().unwrap()[0].push.registration.token);
    release.notify_one();
    sending.await.unwrap();

    assert_eq!(*host.phones.1.lock().unwrap(), [Some("a".repeat(64))]);
    assert_eq!(host.phones.0.lock().unwrap()[0].push.registration.token, "b".repeat(64));
    change(&host, &run("run-keep", HostRunState::Done, 2.0), Some("Chat")).await;
    assert!(host.relay.sent.lock().unwrap().iter().any(|request| request.token() == "f".repeat(64)));
}

/// Holds the first question about a chat until released.
struct SlowChats(AtomicUsize, Notify);

impl PushChats for SlowChats {
    fn visible_title<'a>(&'a self, _: &'a str) -> BoxFut<'a, Option<String>> {
        Box::pin(async {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                self.1.notified().await;
            }
            Some("Seq chat".to_owned())
        })
    }
}

/// ts: noteRunChange serializes per run and rejects out-of-order stale lastSequence summaries
#[tokio::test]
async fn run_changes_are_handled_in_order_and_an_older_one_is_ignored() {
    let host = host(vec![phone("dev-seq")], Relay::default());
    let chats = Arc::new(SlowChats(AtomicUsize::new(0), Notify::new()));
    let mut stale = run("run-seq", HostRunState::NeedsApproval, 2.0);
    stale.pending_approval_ids = vec!["ap-old".to_owned()];
    let ended = run("run-seq", HostRunState::Done, 3.0);
    let ended = tokio::spawn(host.service.note_run_change(&ended, false, chats.clone(), &|_| None));
    let stale = tokio::spawn(host.service.note_run_change(&stale, false, chats.clone(), &|_| None));
    while chats.0.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    chats.1.notify_one();
    ended.await.unwrap();
    stale.await.unwrap();
    assert_eq!(host.relay.kinds(), ["completed"]);
}

/// rust-only: nothing is sent while remote access is off and live activities are forgotten
#[tokio::test]
async fn nothing_is_sent_while_remote_access_is_off_and_live_activities_are_forgotten() {
    let host = host(vec![phone("dev")], Relay::default());
    host.service.register_live_activity("dev", "run-1", &"b".repeat(64));
    host.service.suspend();
    change(&host, &run("run-1", HostRunState::Done, 1.0), Some("Chat")).await;
    host.service.notify(routine("r-1", "Update")).await;
    assert!(!host.service.send_test("dev").await);
    assert!(host.relay.kinds().is_empty());
    host.service.resume();
    change(&host, &run("run-1", HostRunState::Done, 2.0), Some("Chat")).await;
    assert_eq!(host.relay.kinds(), ["completed"], "the Live Activity went with the session");
}

/// rust-only: a phone's oldest live activity gives way past the limit and a revoked phone has none
#[tokio::test]
async fn a_phones_oldest_live_activity_gives_way_past_the_limit_and_a_revoked_phone_has_none() {
    use aiden_remote_server::push::service::MAX_LIVE_ACTIVITIES_PER_DEVICE as LIMIT;
    let host = host(vec![phone("dev")], Relay::default());
    for index in 0..=LIMIT {
        host.service.register_live_activity("dev", &format!("run-{index}"), &"b".repeat(64));
    }
    let live = |host: &Host| host.relay.kinds().into_iter().filter(|kind| *kind == "live_activity").count();
    change(&host, &run("run-0", HostRunState::Done, 1.0), Some("Chat")).await;
    assert_eq!(live(&host), 0);
    change(&host, &run("run-1", HostRunState::Done, 1.0), Some("Chat")).await;
    assert_eq!(live(&host), 1);
    host.service.revoke_device("dev");
    change(&host, &run("run-2", HostRunState::Done, 1.0), Some("Chat")).await;
    assert_eq!(live(&host), 1);
}
