//! rust-only: what a host tells its push service, over the real run journal and service.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bots::delivery::funnel::BotDeliveryInput;
use aiden_bots::delivery::log::BotDeliveryClass;
use aiden_json::json;
use aiden_remote_crypto::{OsRandom, open_push_preview};
use aiden_remote_host::HostResult;
use aiden_remote_host::host_runs::{HostRunOptions, HostRunOrigin, HostRunRegistry};
use aiden_remote_host::inbox_hints::{InboxHintChatSource, InboxHintChats};
use aiden_remote_host::util::BoxFut;
use aiden_remote_server::push::host::HostPush;
use aiden_remote_server::push::{PushOutcome, PushSender, PushService, PushServiceDeps, RelaySendRequest};

use super::service::{Phones, phone};

struct Listed;

impl InboxHintChatSource for Listed {
    fn host_feed_chats(&self) -> BoxFut<'_, HostResult<InboxHintChats>> {
        let chats = vec![json!({ "id": "chat-1", "title": "Build fix" })];
        Box::pin(async { Ok((chats, HashSet::from(["chat-bot".to_owned()]))) })
    }
}

#[derive(Default)]
struct Relay {
    off: AtomicBool,
    sent: Mutex<Vec<(String, String)>>,
}

impl PushSender for Relay {
    fn is_configured(&self) -> bool {
        !self.off.load(Ordering::SeqCst)
    }

    fn send(&self, request: RelaySendRequest) -> BoxFut<'_, PushOutcome> {
        let body = request.to_value();
        let sealed = body.get("sealed").and_then(|sealed| sealed.as_str()).unwrap();
        let preview = open_push_preview(&[3; 32], request.kind(), sealed).unwrap();
        self.sent.lock().unwrap().push((preview.title, preview.body));
        Box::pin(async { PushOutcome::Sent })
    }
}

impl Relay {
    async fn next(&self, count: usize) -> Vec<(String, String)> {
        let filled = async {
            while self.sent.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), filled).await.expect("an alert");
        std::mem::take(&mut *self.sent.lock().unwrap())
    }
}

fn host(relay: &Arc<Relay>) -> HostPush {
    let mut listening = phone("dev");
    listening.capabilities.push(aiden_remote_proto::Capability::parse("bot:handoffs").unwrap());
    let service = PushService::new(PushServiceDeps {
        registry: Phones::of(vec![listening]),
        sender: relay.clone(),
        random: Arc::new(OsRandom),
        now: Arc::new(|| 1_795_327_700_000),
        instance_id: "mac-1".to_owned(),
    });
    let names = Arc::new(|id: &str| (id == "bot:scout").then(|| "Scout".to_owned()));
    HostPush::new(service, Arc::new(Listed), names, "mac-1", tokio::runtime::Handle::current())
}

fn message(bot_id: &str, class: BotDeliveryClass, key: &str) -> BotDeliveryInput {
    BotDeliveryInput {
        bot_id: bot_id.to_owned(),
        class,
        required_capability: None,
        dedupe_key: key.to_owned(),
        title: "Morning Roundup".to_owned(),
        body: "Two urgent emails.".to_owned(),
        status: "succeeded".to_owned(),
        routine_task: None,
        request_id: None,
        chat_id: None,
        quiet: None,
        publication: None,
    }
}

fn pair(title: &str, body: &str) -> (String, String) {
    (title.to_owned(), body.to_owned())
}

/// rust-only: a run of a listed chat alerts by its title and a Bot's own chat never does
#[tokio::test]
async fn a_run_of_a_listed_chat_alerts_by_its_title_and_a_bots_own_chat_never_does() {
    let relay = Arc::new(Relay::default());
    let push = host(&relay);
    let journal = Arc::new(HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 1_000.0))));
    let stop = push.follow_runs(&journal);
    for (run, chat) in [("run-bot", "chat-bot"), ("run-gone", "chat-gone"), ("run-1", "chat-1")] {
        journal.begin(run, chat, HostRunOrigin::Renderer);
        journal.publish(run, "chat:done", &json!({}));
    }
    let told = relay.next(1).await;
    assert_eq!(told.iter().map(|(title, _)| title.as_str()).collect::<Vec<_>>(), ["Build fix"]);

    stop();
    journal.begin("run-2", "chat-1", HostRunOrigin::Renderer);
    journal.publish("run-2", "chat:done", &json!({}));
    push.hand_off("bot:scout", vec!["w-1".to_owned()]);
    assert_eq!(relay.next(1).await, [pair("Scout", "A Bot needs you")]);
}

/// rust-only: Bot messages reach the phone while peer replies heads-ups and deleted Bots do not
#[tokio::test]
async fn bot_messages_reach_the_phone_while_peer_replies_heads_ups_and_deleted_bots_do_not() {
    let relay = Arc::new(Relay::default());
    let push = host(&relay);
    relay.off.store(true, Ordering::SeqCst);
    push.deliver(&message("bot:scout", BotDeliveryClass::Issue, "off"));
    relay.off.store(false, Ordering::SeqCst);
    push.deliver(&message("bot:scout", BotDeliveryClass::PeerResult, "peer"));
    push.deliver(&message("bot:deleted", BotDeliveryClass::Issue, "deleted"));
    push.deliver(&BotDeliveryInput { quiet: Some(true), ..message("bot:scout", BotDeliveryClass::Issue, "quiet") });
    push.deliver(&message("bot:scout", BotDeliveryClass::Issue, "asked"));
    assert_eq!(relay.next(1).await, [pair("Scout", "Two urgent emails.")]);
    let failed = message("bot:scout", BotDeliveryClass::RoutineResult, "failed");
    push.deliver(&BotDeliveryInput { status: "failed".to_owned(), ..failed });
    assert_eq!(relay.next(1).await, [pair("Scout", "I couldn't finish this routine.")]);
}
