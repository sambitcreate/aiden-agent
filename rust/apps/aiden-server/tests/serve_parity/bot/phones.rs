//! What a paired phone may do with the Bots of `aiden serve`, asked over HTTPS as the phone does
//! (`createCliRemoteBots`, packages/cli/src/remote-bots.ts:135-330).

use std::path::PathBuf;
use std::sync::Arc;

use aiden_remote_proto::Capability;
use aiden_server::serve_parity::state::atomic_json;
use aiden_server::serve_startup::CliRemote;
use base64::Engine as _;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::bot::setup::{Ticked, bot_folder, managed_home, tick};
use crate::serve_parity::bots_and_subagents::open_live_bots;
use crate::serve_parity::support::{
    HttpsSseStream, https_remote_request, make_solid_png_1x1, start_https_remote, temp_dir,
};

pub struct Phone {
    pub remote: Arc<CliRemote>,
    port: u16,
    ca: PathBuf,
    credential: String,
}

impl Phone {
    pub async fn pair(host: &Host) -> Self {
        let remote = start_https_remote(&host.dir, Arc::clone(&host.daemon), Some(Arc::clone(&host.bots))).await;
        let grants = vec![
            Capability::ServerRead,
            Capability::BotRead,
            Capability::BotWrite,
            Capability::ApprovalRespond,
            Capability::ChatRead,
            Capability::ChatWrite,
            Capability::FilesRead,
            Capability::FilesWrite,
        ];
        let (_, credential) = remote.issue_device("Phone", Some(grants), true, false).await.unwrap();
        Self::on(remote, credential).await
    }

    pub async fn on(remote: impl Into<Arc<CliRemote>>, credential: String) -> Self {
        let remote = remote.into();
        Self { port: remote.port().await, ca: remote.ca_cert_path(), remote, credential }
    }

    pub async fn ask(&self, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
        let credential = Some(self.credential.as_str());
        let (status, answer, _) =
            https_remote_request(self.port, &self.ca, path, method, credential, body.as_ref(), headers).await;
        (status, answer)
    }

    pub async fn get(&self, path: &str) -> Value {
        let (status, answer) = self.ask("GET", path, None, &[]).await;
        assert_eq!(status, 200, "{path}: {answer}");
        answer
    }

    /// Asks for something to be done once, however often `key` is sent.
    pub async fn post(&self, path: &str, key: &str, body: Value) -> (u16, Value) {
        self.ask("POST", path, Some(body), &[("idempotency-key", key)]).await
    }

    /// Opens an event stream, after the event `last` it already had.
    pub async fn events(&self, path: &str, last: Option<&str>) -> HttpsSseStream {
        let events = HttpsSseStream::open_after(self.port, &self.ca, path, &self.credential, last).await.unwrap();
        assert_eq!(events.status, 200, "{path}");
        events
    }

    /// Says what else it understands, and returns what it was given.
    pub async fn accept(&self, accepts: &[&str]) -> Vec<String> {
        let (status, answer) = self.ask("POST", "/device/capabilities", Some(json!({ "accepts": accepts })), &[]).await;
        assert_eq!(status, 200, "{answer}");
        serde_json::from_value(answer["capabilities"].clone()).unwrap()
    }

    /// The Bots it lists, by name.
    pub async fn bots(&self) -> Vec<(String, Value)> {
        let list = self.get("/bots").await;
        let rows = list["bots"].as_array().unwrap().clone();
        rows.into_iter().map(|row| (row["name"].as_str().unwrap().to_owned(), row)).collect()
    }
}

/// `deleteBot` and `sessionStates` (remote-bots.ts:166-181).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_sees_what_each_bot_does_and_deletes_one() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let eve = host.add_bot("Eve").await;
    let phone = Phone::pair(&host).await;
    host.script([Reply::Say("Hi."), Reply::Hold]);
    let _ = host.bots.send_durable(&host.bot_id, "Hello", None, None).await.unwrap();
    let working = {
        let (bots, bot_id) = (Arc::clone(&host.bots), host.bot_id.clone());
        tokio::spawn(async move { bots.send_durable(&bot_id, "Work", None, None).await })
    };
    host.wait_asked(2).await;
    let states: Vec<(String, Value)> =
        phone.bots().await.into_iter().map(|(name, row)| (name, row["sessionState"].clone())).collect();
    let state = |name: &str| states.iter().find(|row| row.0 == name).unwrap().1.clone();
    assert_eq!((state("Ada"), state("Eve")), (json!("running"), json!("idle")));

    let path = format!("/bots/{}", host.bot_id);
    let revision = phone.get(&path).await["revision"].as_str().unwrap().to_owned();
    let (status, refused) = phone.ask("DELETE", &path, None, &[("if-match", "older")]).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(phone.bots().await.len(), 2);

    let home = managed_home(&host.dir, &host.bot_id);
    let (status, answer) = phone.ask("DELETE", &path, None, &[("if-match", &revision)]).await;
    assert_eq!(status, 204, "{answer}");
    let ended = tokio::time::timeout(std::time::Duration::from_secs(10), working).await.expect("its turn ended");
    assert_eq!(ended.unwrap().unwrap()["status"], "dismissed");
    let left: Vec<String> = phone.bots().await.into_iter().map(|(name, _)| name).collect();
    assert_eq!(left, ["Eve"]);
    assert!(!home.exists() && !bot_folder(&host.dir, &host.bot_id).exists(), "its files are gone");
    assert!(host.bots.send_durable(&host.bot_id, "Hello", None, None).await.is_err());
    host.script([Reply::Say("Still here.")]);
    assert_eq!(host.bots.send_durable(&eve, "Hello", None, None).await.unwrap()["reply"], "Still here.");
    phone.remote.stop().await;
    host.close().await;
}

/// rust-only: main answers with no Bots at all when the conversation of one can't be read
/// (remote-bots.ts:168-181).
#[tokio::test(flavor = "multi_thread")]
async fn one_conversation_that_cannot_be_read_does_not_hide_the_other_bots() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let _ = host.add_bot("Eve").await;
    host.script([Reply::Say("Hi.")]);
    let _ = host.bots.send_durable(&host.bot_id, "Hello", None, None).await.unwrap();
    host.bots.stop().await;
    let folder = bot_folder(&host.dir, &host.bot_id);
    for leftover in ["session.sqlite-wal", "session.sqlite-shm"] {
        drop(std::fs::remove_file(folder.join(leftover)));
    }
    std::fs::write(folder.join("session.sqlite"), "not a conversation").unwrap();
    host.bots = open_live_bots(&host.dir, Arc::clone(&host.daemon)).await;
    let phone = Phone::pair(&host).await;
    let names: Vec<String> = phone.bots().await.into_iter().map(|(name, _)| name).collect();
    assert!(names.contains(&"Ada".to_owned()) && names.contains(&"Eve".to_owned()), "{names:?}");
    phone.remote.stop().await;
    host.close().await;
}

fn photo(color: [u8; 4]) -> Value {
    let [red, green, blue, alpha] = color;
    let png = make_solid_png_1x1(red, green, blue, alpha);
    json!({ "mimeType": "image/png", "data": base64::engine::general_purpose::STANDARD.encode(png) })
}

/// `idempotency` and `persistIdempotency` (remote-bots.ts:183-184): what a phone asked once is done once,
/// also when it asks again after the server restarted.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_a_phone_repeats_after_a_restart_is_carried_out_once() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let avatar = json!({ "version": 1, "shape": "wisp", "color": "lilac" });
    let catalog = phone.get("/bot-capabilities").await;
    let request = json!({
        "name": "Grace", "purpose": "Helps", "instructions": "Help", "avatar": avatar,
        "access": {
            "accessMode": "full", "catalogRevision": catalog["revision"], "confirmedForeground": true,
            "providerId": catalog["providers"][0]["id"], "modelId": catalog["providers"][0]["models"][0]["id"],
        },
    });
    let once = [("idempotency-key", "11111111-1111-4111-8111-111111111111")];
    let (status, made) = phone.ask("POST", "/bots", Some(request.clone()), &once).await;
    assert_eq!(status, 201, "{made}");

    let path = format!("/bots/{}/avatar", made["id"].as_str().unwrap());
    let revision = made["revision"].as_str().unwrap().to_owned();
    let put = [("idempotency-key", "22222222-2222-4222-8222-222222222222"), ("if-match", revision.as_str())];
    let (status, first) = phone.ask("PUT", &path, Some(photo([255, 0, 0, 255])), &put).await;
    assert_eq!(status, 200, "{first}");

    let credential = phone.credential.clone();
    phone.remote.stop().await;
    let remote = start_https_remote(&host.dir, Arc::clone(&host.daemon), Some(Arc::clone(&host.bots))).await;
    let phone = Phone::on(remote, credential).await;
    let (status, again) = phone.ask("POST", "/bots", Some(request.clone()), &once).await;
    assert_eq!((status, &again["id"]), (201, &made["id"]), "{again}");
    assert_eq!(phone.bots().await.iter().filter(|(name, _)| name == "Grace").count(), 1);
    let (status, again) = phone.ask("PUT", &path, Some(photo([255, 0, 0, 255])), &put).await;
    assert_eq!((status, &again), (200, &first));
    // The same key for something else is refused.
    let (status, other) = phone.ask("PUT", &path, Some(photo([0, 0, 255, 255])), &put).await;
    assert_eq!(status, 409, "{other}");

    let photo = first["assetRevision"].as_str().unwrap();
    let (status, gone) = phone.ask("DELETE", &path, None, &[("if-match", photo)]).await;
    assert_eq!((status, gone["avatar"].get("asset")), (200, None), "{gone}");
    phone.remote.stop().await;
    host.close().await;
}

/// `inbox` and `resolveProviderModel` (remote-bots.ts:190-296).
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_opens_a_bot_chat_with_an_offered_model_and_finds_it_in_its_list() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let path = format!("/bots/{}/chats", host.bot_id);
    let key = |n: u32| format!("33333333-3333-4333-8333-{n:012}");
    let unknown = json!({ "providerId": "provider_unknown", "modelId": "model_unknown" });
    let (status, refused) = phone.ask("POST", &path, Some(unknown), &[("idempotency-key", &key(1))]).await;
    assert!(status == 403 || status == 409, "{status}: {refused}");
    assert_eq!(phone.get("/bot-conversations").await["conversations"], json!([]));

    let catalog = phone.get(&format!("/bot-capabilities?botId={}", host.bot_id)).await;
    let provider = &catalog["providers"][0];
    let offered = json!({ "providerId": provider["id"], "modelId": provider["models"][0]["id"] });
    let (status, chat) = phone.ask("POST", &path, Some(offered), &[("idempotency-key", &key(2))]).await;
    assert_eq!(status, 201, "{chat}");
    let listed = phone.get("/bot-conversations?limit=10").await;
    let rows = listed["conversations"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{listed}");
    assert_eq!((&rows[0]["chatId"], &rows[0]["botId"]), (&chat["id"], &json!(host.bot_id)), "{listed}");
    let other = phone.get("/bot-conversations?query=nothing-like-it").await;
    assert_eq!(other["conversations"], json!([]));
    phone.remote.stop().await;
    host.close().await;
}

/// `botFiles` (remote-bots.ts:297-302): a phone reads and writes only what the Bot itself may.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reads_and_writes_the_files_of_a_bot_only_while_the_bot_may() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let key = [("idempotency-key", "44444444-4444-4444-8444-444444444444")];
    let (status, chat) = phone.ask("POST", &format!("/bots/{}/chats", host.bot_id), Some(json!({})), &key).await;
    assert_eq!(status, 201, "{chat}");
    let files = format!("/bot-conversations/{}/files", chat["id"].as_str().unwrap());
    let plan = managed_home(&host.dir, &host.bot_id).join("plan.txt");
    std::fs::write(&plan, "Paint the shed.").unwrap();

    let listed = phone.get(&files).await;
    let entry = listed["entries"].as_array().unwrap().iter().find(|entry| entry["displayPath"] == "plan.txt");
    let file = format!("{files}/{}", entry.unwrap_or_else(|| panic!("{listed}"))["id"].as_str().unwrap());
    let read = phone.get(&file).await;
    assert_eq!(read["content"], "Paint the shed.");
    let change = json!({ "content": "Paint the fence.", "expectedVersion": read["version"] });
    let (status, saved) = phone.ask("PUT", &file, Some(change), &[]).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(std::fs::read_to_string(&plan).unwrap(), "Paint the fence.");

    // What an earlier version of this server limited holds here too, and so does a change of access.
    let grants = host.dir.join("authority").join("bot-grants.json");
    atomic_json(&grants, &json!({ (host.bot_id.clone()): { "accessMode": "custom" } })).unwrap();
    let (status, refused) = phone.ask("GET", &files, None, &[]).await;
    assert_eq!(status, 409, "{refused}");
    let (status, refused) = phone.ask("GET", &file, None, &[]).await;
    assert_eq!(status, 409, "{refused}");
    tick(&host.bots, &host.bot_id, &Ticked::default()).await;
    let _ = phone.get(&files).await;
    let revision = phone.get(&format!("/bots/{}", host.bot_id)).await["revision"].as_str().unwrap().to_owned();
    let (status, _) = phone.ask("DELETE", &format!("/bots/{}", host.bot_id), None, &[("if-match", &revision)]).await;
    assert_eq!(status, 204);
    let (status, _) = phone.ask("GET", &file, None, &[]).await;
    assert_eq!(status, 404);
    phone.remote.stop().await;
    host.close().await;
}
