//! Ports the blob storage tests of `main/services/{generative-ui,display-image}-artifact-store.test.ts`.
//!
//! Payloads live in `<name>-blobs/`, listed by `<name>-v2.json`; `<name>.json` is the older list an
//! older app can still read.
//!
//! port-of: main/services/generative-ui-artifact-store.test.ts

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use aiden_chats::chat_artifacts::{ChatImageArtifact, ChatImageAttachment};
use aiden_chats::display_image_store::{
    DisplayImageArtifactStore, DisplayImageAvailability, DisplayImageRecoveryChat, RecoveredDisplayImageMessage,
};
use aiden_chats::generative_ui_store::{
    ChatHtmlArtifact, GenerativeUiArtifactStore, GenerativeUiArtifactStoreOptions, RecoveryChat, RecoveryMessage,
    StageHtmlInput, StageOutcome, StoreAvailability, remapped_html_artifact_media_id,
};
use aiden_fs::sha256::sha256_hex;
use base64::Engine as _;
use serde_json::{Value, json};

const HTML: &str = "<p>hello</p>";
const PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn read_json(file: &Path) -> Value {
    serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
}

/// The stored JSON of an artifact.
fn stored(value: &aiden_json::Value) -> Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap()
}

/// The ids of the listed rows, whatever kind they are.
fn listed(file: &Path) -> Vec<String> {
    let id = |row: &Value| {
        let artifact = &row["artifact"];
        artifact.get("mediaId").unwrap_or(&artifact["attachment"]["id"]).as_str().unwrap().to_owned()
    };
    read_json(file)["records"].as_array().unwrap().iter().map(id).collect()
}

fn write_json(file: &Path, value: &Value) {
    fs::write(file, value.to_string()).unwrap();
}

fn blobs(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder).map(|entries| entries.map(|entry| entry.unwrap().path()).collect()).unwrap_or_default()
}

struct Html {
    dir: tempfile::TempDir,
}

impl Html {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn open(&self) -> GenerativeUiArtifactStore {
        let store = GenerativeUiArtifactStore::new(GenerativeUiArtifactStoreOptions::at(self.dir.path()));
        store.initialize().unwrap();
        store
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn older(&self) -> PathBuf {
        self.file("generative-ui-artifacts.json")
    }

    fn current(&self) -> PathBuf {
        self.file("generative-ui-artifacts-v2.json")
    }

    fn blobs(&self) -> Vec<PathBuf> {
        blobs(&self.file("generative-ui-artifacts-blobs"))
    }

    fn blob(&self, html: &str) -> PathBuf {
        self.file("generative-ui-artifacts-blobs").join(format!("{}.html", sha256_hex(html.as_bytes())))
    }
}

fn visual(media_id: &str, html: &str) -> ChatHtmlArtifact {
    ChatHtmlArtifact {
        id: media_id.to_owned(),
        title: "Chart".to_owned(),
        mime_type: "text/html".to_owned(),
        size: html.len() as u64,
        media_id: media_id.to_owned(),
    }
}

fn stage(store: &GenerativeUiArtifactStore, chat_id: &str, media_id: &str, html: &str) -> StageOutcome {
    let artifact = visual(media_id, html);
    store.stage(StageHtmlInput { chat_id, generation_id: "generation-1", model: None, artifact, html }).unwrap()
}

/// A row of the older list. `body` is its HTML, or its hash when an interim app wrote it.
fn older_html_row(chat_id: &str, media_id: &str, html: &str, body: (&str, &str), committed: bool) -> Value {
    let mut row = json!({
        "version": 1, "chatId": chat_id, "generationId": "generation-1",
        "artifact": stored(&visual(media_id, html).to_value()), "committed": committed, "stagedAt": 100
    });
    row[body.0] = json!(body.1);
    row
}

/// ts: HTML payloads live in content-addressed blobs shared across copies, cleaned on delete, with legacy inline compatibility
#[test]
fn html_lives_in_blobs_that_copies_share_and_the_older_list_keeps_its_format() {
    let root = Html::new();
    let legacy = json!({
        "version": 1, "revision": 1,
        "records": [older_html_row("chat-legacy", "media-legacy", HTML, ("html", HTML), true)]
    });
    write_json(&root.older(), &legacy);
    let store = root.open();
    assert_eq!(store.html_for("chat-legacy", "media-legacy").unwrap().as_deref(), Some(HTML));

    let large = format!("<!doctype html><html><body>{}</body></html>", "<div>visual</div>".repeat(4_000));
    assert_eq!(stage(&store, "chat-1", "media-large", &large), StageOutcome::Inserted);
    store.commit("chat-1", &["media-large"]).unwrap();
    assert_eq!(root.blobs(), [root.blob(&large)]);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&root.blob(&large)), mode(&root.current())), (0o600, 0o600));
    let row = &read_json(&root.current())["records"][0];
    assert_eq!((row["version"].clone(), row["htmlHash"].clone()), (json!(2), json!(sha256_hex(large.as_bytes()))));
    assert!(row.get("html").is_none());

    // A copy of an older visual goes to the current list.
    let copy = store.duplicate_selected("chat-legacy", "chat-legacy-copy", &["media-legacy"]).unwrap();
    assert_eq!(store.html_for("chat-legacy-copy", &copy[0].media_id).unwrap().as_deref(), Some(HTML));
    store.delete_chat("chat-legacy-copy").unwrap();
    assert_eq!(read_json(&root.older()), legacy);

    // Two chats share one file until the last of them is deleted.
    let copy = store.duplicate_selected("chat-1", "chat-2", &["media-large"]).unwrap();
    store.delete_chat("chat-1").unwrap();
    assert_eq!(root.blobs(), [root.blob(&large)]);
    assert_eq!(root.open().html_for("chat-2", &copy[0].media_id).unwrap(), Some(large));
    store.delete_chat("chat-2").unwrap();
    store.delete_chat("chat-legacy").unwrap();
    assert!(root.blobs().is_empty());
    assert!(listed(&root.older()).is_empty());
}

#[test]
fn a_redrawn_visual_replaces_its_html_in_whichever_list_has_it() {
    let root = Html::new();
    let staged = older_html_row("chat-1", "media-old", HTML, ("html", HTML), false);
    write_json(&root.older(), &json!({ "version": 1, "revision": 1, "records": [staged] }));
    let store = root.open();
    let redrawn = "<p>redrawn</p>";
    assert_eq!(stage(&store, "chat-1", "media-old", redrawn), StageOutcome::Replaced);
    assert_eq!(listed(&root.older()), ["media-old"]);
    assert!(root.blobs().is_empty());
    assert_eq!(store.html_for("chat-1", "media-old").unwrap().as_deref(), Some(redrawn));

    stage(&store, "chat-1", "media-new", HTML);
    assert_eq!(stage(&store, "chat-1", "media-new", redrawn), StageOutcome::Replaced);
    assert_eq!(root.blobs(), [root.blob(redrawn)]);

    store.commit("chat-1", &["media-old", "media-new"]).unwrap();
    assert!(!store.has_pending("chat-1").unwrap());
    let artifact = visual("media-old", HTML);
    let reused = StageHtmlInput { chat_id: "chat-2", generation_id: "g", model: None, artifact, html: HTML };
    assert_eq!(store.stage(reused).unwrap_err().to_string(), "Generative UI artifact identity was reused.");
    assert_eq!(root.blobs(), [root.blob(redrawn)]);
}

/// ts: concurrent deleteChat and stage with identical HTML content never deletes the newly committed blob, and missing blobs fail recovery cleanly
#[test]
fn a_missing_or_changed_html_file_is_never_shown_copied_or_recovered() {
    let root = Html::new();
    let store = root.open();
    stage(&store, "chat-1", "media-healthy", HTML);
    let broken = "<section>broken</section>";
    stage(&store, "chat-1", "media-broken", broken);
    store.commit("chat-1", &["media-healthy", "media-broken"]).unwrap();
    fs::write(root.blob(broken), "<section>tamper</section>").unwrap();
    assert_eq!(store.html_for("chat-1", "media-broken").unwrap(), None);
    let ids = ["media-healthy", "media-broken"];
    for copy in [GenerativeUiArtifactStore::duplicate_selected, GenerativeUiArtifactStore::prepare_selected_copy] {
        let error = copy(&store, "chat-1", "chat-2", &ids).unwrap_err().to_string();
        assert_eq!(error, "Some HTML artifacts could not be copied.");
        let copied = remapped_html_artifact_media_id("chat-2", "media-healthy");
        assert_eq!(store.artifact_for("chat-2", &copied).unwrap(), None);
        fs::remove_file(root.blob(broken)).ok();
    }

    let lost = "<p>lost</p>";
    stage(&store, "chat-3", "media-lost", lost);
    fs::remove_file(root.blob(lost)).unwrap();
    assert!(store.pending().unwrap().is_empty());
    let message = |html_artifacts| RecoveryMessage { role: "assistant".to_owned(), html_artifacts };
    let expected = "Recovered HTML artifact media-lost for chat chat-3 is missing or unreadable.";
    for messages in [vec![], vec![message(vec![visual("media-lost", lost)])]] {
        let chat = RecoveryChat { id: "chat-3".to_owned(), messages };
        let error = store.recover(&[chat], |_| panic!("nothing can be recovered")).unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(store.has_pending("chat-3").unwrap());
    }
}

/// ts: initialize migrates intermediate mixed v1 HTML index rows into v2 idempotently
#[test]
fn html_rows_an_interim_app_put_in_the_older_list_move_to_the_current_one() {
    let root = Html::new();
    let external = "<main>external</main>";
    let hash = sha256_hex(external.as_bytes());
    let inline_row = older_html_row("chat-1", "media-inline", HTML, ("html", HTML), true);
    let external_row = older_html_row("chat-1", "media-external", external, ("htmlHash", &hash), true);
    let mixed = json!({ "version": 1, "revision": 4, "records": [inline_row, external_row] });
    fs::create_dir(root.blob(external).parent().unwrap()).unwrap();
    fs::write(root.blob(external), external).unwrap();
    write_json(&root.older(), &mixed);
    for _ in 0..2 {
        let store = root.open();
        assert_eq!(store.availability().unwrap(), StoreAvailability::Available);
        assert_eq!(store.html_for("chat-1", "media-inline").unwrap().as_deref(), Some(HTML));
        assert_eq!(store.html_for("chat-1", "media-external").unwrap().as_deref(), Some(external));
        assert_eq!(listed(&root.older()), ["media-inline"]);
        assert_eq!(listed(&root.current()), ["media-external"]);
    }

    // The same id for another chat's visual: nothing is moved, and the store stays closed.
    let mut conflict = mixed.clone();
    conflict["records"][1]["chatId"] = json!("chat-2");
    write_json(&root.older(), &conflict);
    let reason = "Generative UI artifact staging has an unsupported shape.".to_owned();
    assert_eq!(root.open().availability().unwrap(), StoreAvailability::Unavailable { reason });
    assert_eq!(read_json(&root.older()), conflict);
    assert_eq!(listed(&root.current()), ["media-external"]);
}

#[test]
fn a_damaged_current_list_or_a_linked_blob_folder_closes_the_html_store() {
    let root = Html::new();
    stage(&root.open(), "chat-1", "media-1", HTML);
    let folder = root.blob(HTML).parent().unwrap().to_owned();
    fs::rename(&folder, root.file("elsewhere")).unwrap();
    std::os::unix::fs::symlink(root.file("elsewhere"), &folder).unwrap();
    let store = root.open();
    assert_eq!(store.html_for("chat-1", "media-1").unwrap(), None);
    let artifact = visual("media-2", HTML);
    let input = StageHtmlInput { chat_id: "chat-1", generation_id: "g", model: None, artifact, html: HTML };
    assert_eq!(store.stage(input).unwrap_err().to_string(), "Generative UI artifact blob directory is invalid.");
    store.delete_chat("chat-1").unwrap();
    assert_eq!(blobs(&root.file("elsewhere")).len(), 1, "a linked folder is not swept");

    fs::write(root.current(), "{").unwrap();
    let store = root.open();
    let reason = "Generative UI artifact staging is unreadable.".to_owned();
    assert_eq!(store.availability().unwrap(), StoreAvailability::Unavailable { reason });
    assert!(store.delete_chat("chat-1").is_err());
    assert_eq!(fs::read_to_string(root.current()).unwrap(), "{");
}

#[test]
fn a_visual_keeps_its_height_when_copied_and_loses_it_with_its_chat() {
    let root = Html::new();
    let height = |chat: &str, media: &str, height: u32| json!({ "chatId": chat, "mediaId": media, "height": height });
    let heights = root.file("generative-ui-artifact-heights.json");
    let kept = height("chat-9", "media-9", 80);
    let rows = json!([height("chat-1", "media-1", 700), kept.clone(), { "chatId": "chat-1", "height": "tall" }]);
    write_json(&heights, &json!({ "version": 1, "heights": rows }));
    let store = root.open();
    stage(&store, "chat-1", "media-1", HTML);
    store.commit("chat-1", &["media-1"]).unwrap();
    let copy = store.duplicate_selected("chat-1", "chat-2", &["media-1"]).unwrap();
    store.delete_chat("chat-1").unwrap();
    let expected = json!({ "version": 1, "heights": [kept, height("chat-2", &copy[0].media_id, 700)] });
    assert_eq!(read_json(&heights), expected);

    fs::write(&heights, "{").unwrap();
    root.open().delete_chat("chat-2").unwrap();
}

struct Images {
    dir: tempfile::TempDir,
}

impl Images {
    fn new() -> Self {
        Self { dir: tempfile::tempdir().unwrap() }
    }

    fn open(&self) -> DisplayImageArtifactStore {
        let store = DisplayImageArtifactStore::at(self.dir.path());
        store.initialize().unwrap();
        store
    }

    fn older(&self) -> PathBuf {
        self.dir.path().join("display-image-artifacts.json")
    }

    fn current(&self) -> PathBuf {
        self.dir.path().join("display-image-artifacts-v2.json")
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("display-image-artifacts-blobs")
    }

    fn blob(&self) -> PathBuf {
        self.folder().join(format!("{}.bin", sha256_hex(&png())))
    }
}

fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PNG_BASE64).unwrap()
}

fn image(id: &str) -> ChatImageArtifact {
    ChatImageArtifact {
        attachment: ChatImageAttachment {
            id: id.to_owned(),
            name: format!("{id}.png"),
            mime_type: "image/png".to_owned(),
            size: png().len() as u64,
            data: PNG_BASE64.to_owned(),
        },
    }
}

/// A row of the older list, as an interim app wrote it when `external`.
fn older_image_row(chat_id: &str, id: &str, external: bool) -> Value {
    let mut row = json!({
        "version": 1, "chatId": chat_id, "generationId": "generation-1", "artifact": stored(&image(id).to_value()),
        "pixels": 1, "stagedAt": 10
    });
    if external {
        row["artifact"]["attachment"].as_object_mut().unwrap().remove("data");
        row["dataHash"] = json!(sha256_hex(&png()));
    }
    row
}

#[test]
fn staged_images_live_in_blobs_and_the_older_list_keeps_its_format() {
    let root = Images::new();
    let legacy = json!({ "version": 1, "revision": 1, "records": [older_image_row("chat-old", "image-old", false)] });
    write_json(&root.older(), &legacy);
    let store = root.open();
    let mut long_name = image("image-new");
    long_name.attachment.name = format!("{}.png", "a".repeat(508));
    assert_eq!(store.stage("chat-1", "generation-1", None, &long_name, 1).unwrap(), "inserted");
    assert_eq!(store.stage("chat-1", "generation-1", None, &long_name, 1).unwrap(), "existing");
    assert_eq!(store.stage("chat-old", "generation-1", None, &image("image-old"), 1).unwrap(), "existing");
    let error = store.stage("chat-2", "generation-1", None, &image("image-old"), 1).unwrap_err();
    assert_eq!(error.to_string(), "Display-image artifact identity was reused.");
    assert_eq!(read_json(&root.older()), legacy);
    let row = &read_json(&root.current())["records"][0];
    assert_eq!((row["version"].clone(), row["dataHash"].clone()), (json!(2), json!(sha256_hex(&png()))));
    assert!(row["artifact"]["attachment"].get("data").is_none());
    assert_eq!(fs::read(root.blob()).unwrap(), png());
    assert_eq!(fs::metadata(root.blob()).unwrap().permissions().mode() & 0o777, 0o600);

    let store = root.open();
    let pending = store.pending().unwrap();
    assert_eq!(pending.iter().map(|staged| &staged.artifact).collect::<Vec<_>>(), [&image("image-old"), &long_name]);
    // Another chat's identical image keeps the shared file.
    store.stage("chat-2", "generation-1", None, &image("image-2"), 1).unwrap();
    store.remove("chat-1", &["image-new".to_owned()]).unwrap();
    assert_eq!(blobs(&root.folder()), [root.blob()]);
    store.delete_chat("chat-2").unwrap();
    store.delete_chat("chat-old").unwrap();
    assert!(blobs(&root.folder()).is_empty());
    assert!(listed(&root.older()).is_empty());
}

#[test]
fn a_lost_image_keeps_its_chat_blocked_until_the_chat_already_has_it() {
    let root = Images::new();
    let store = root.open();
    for chat_id in ["chat-1", "chat-2"] {
        store.stage(chat_id, "generation-1", None, &image(&format!("image-{chat_id}")), 1).unwrap();
    }
    let mut legacy = older_image_row("chat-3", "image-chat-3", false);
    legacy["stagedAt"] = json!(5);
    write_json(&root.older(), &json!({ "version": 1, "revision": 1, "records": [legacy] }));
    fs::remove_file(root.blob()).unwrap();
    let store = root.open();
    assert_eq!(store.pending().unwrap().len(), 1);
    assert_eq!(store.pending_chat_ids().unwrap(), ["chat-3", "chat-1", "chat-2"]);

    let has_image =
        aiden_json::json!({ "role": "assistant", "attachments": [image("image-chat-1").attachment.to_value()] });
    let chat = |id: &str, messages: Vec<aiden_json::Value>| DisplayImageRecoveryChat { id: id.to_owned(), messages };
    let chats = [chat("chat-2", vec![]), chat("chat-1", vec![has_image]), chat("chat-3", vec![])];
    let mut recovered: Vec<RecoveredDisplayImageMessage> = Vec::new();
    let error = store
        .recover(&chats, &mut |message| {
            recovered.push(message);
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "Recovered image artifact image-chat-2 for chat chat-2 is missing or unreadable.");
    assert_eq!(recovered.iter().map(|message| message.chat_id.as_str()).collect::<Vec<_>>(), ["chat-3"]);
    assert_eq!(store.pending_chat_ids().unwrap(), ["chat-2"]);
}

#[test]
fn image_rows_an_interim_app_put_in_the_older_list_move_to_the_current_one() {
    let root = Images::new();
    fs::create_dir(root.folder()).unwrap();
    fs::write(root.blob(), png()).unwrap();
    let records = [older_image_row("chat-1", "image-inline", false), older_image_row("chat-1", "image-external", true)];
    write_json(&root.older(), &json!({ "version": 1, "revision": 2, "records": records }));
    let store = root.open();
    assert_eq!(store.availability().unwrap(), DisplayImageAvailability::Available);
    assert_eq!(store.quarantined_path().unwrap(), None);
    assert_eq!(store.pending().unwrap().len(), 2);
    assert_eq!(
        (listed(&root.older()), listed(&root.current())),
        (vec!["image-inline".to_owned()], vec!["image-external".to_owned()])
    );
}

#[test]
fn a_damaged_current_image_list_is_quarantined_without_touching_the_older_one() {
    let root = Images::new();
    let legacy = json!({ "version": 1, "revision": 1, "records": [older_image_row("chat-old", "image-old", false)] });
    write_json(&root.older(), &legacy);
    fs::write(root.current(), "{").unwrap();
    let store = root.open();
    assert_eq!(store.availability().unwrap(), DisplayImageAvailability::Available);
    let preserved = store.quarantined_path().unwrap().unwrap();
    assert!(preserved.starts_with(&format!("{}.invalid-", root.current().display())));
    assert_eq!(fs::read_to_string(preserved).unwrap(), "{");
    assert_eq!(store.pending().unwrap().len(), 1);
    assert_eq!(read_json(&root.older()), legacy);
}
