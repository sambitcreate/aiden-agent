//! port-of: main/services/chat-image-storage.test.ts

use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_chats::{
    AppendMeta, CHAT_IMAGES_DIRECTORY, ChatImageStore, ChatStore, ChatStoreOptions, NewChat, image_sha256,
};
use aiden_fs::DurableIo;
use aiden_json::{Value, json};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::support::{Scratch, id, messages, store};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn png_bytes() -> Vec<u8> {
    STANDARD.decode(PNG).unwrap()
}

fn image(id: &str) -> Value {
    json!({ "id": id, "name": format!("{id}.png"), "mimeType": "image/png", "kind": "image", "size": png_bytes().len(), "data": PNG })
}

fn image_files(directory: &Path) -> Vec<String> {
    let root = directory.join(CHAT_IMAGES_DIRECTORY);
    let mut names = Vec::new();
    for shard in fs::read_dir(&root).into_iter().flatten().flatten() {
        let shard_name = shard.file_name().to_string_lossy().into_owned();
        if shard_name.len() != 2 || !shard_name.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        for name in fs::read_dir(shard.path()).unwrap().flatten() {
            names.push(name.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    names
}

fn chat_with_image(directory: &Path) -> (Arc<ChatStore>, String) {
    let store = store(directory);
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Look", "attachments": [image("photo")] }),
            AppendMeta::default(),
        )
        .unwrap();
    (store, chat_id)
}

fn first_attachment(chat: &aiden_json::Object) -> Value {
    messages(chat)[0].get("attachments").unwrap().as_array().unwrap()[0].clone()
}

/// ts: an image is stored once by its hash and read back only at its recorded size
#[test]
fn an_image_is_stored_once_by_its_hash_and_read_back_only_at_its_recorded_size() {
    let dir = Scratch::new("aiden-chat-images-");
    let images = ChatImageStore::new(dir.path(), None, None);
    let bytes = png_bytes();
    let len = bytes.len() as u64;
    let sha = images.put(&bytes).unwrap();
    assert_eq!(sha, image_sha256(&bytes));
    assert_eq!(images.put(&bytes).unwrap(), sha);
    assert_eq!(image_files(dir.path()), std::slice::from_ref(&sha));
    assert_eq!(images.read(&sha, len).unwrap(), Some(bytes.clone()));
    assert_eq!(images.read(&sha, len + 1).unwrap(), None);
    assert_eq!(images.read(&"0".repeat(64), 10).unwrap(), None);
    assert!(images.read("../escape", 10).unwrap_err().to_string().contains("Invalid image hash"));

    // A damaged file under the hash is replaced by the next put of the real bytes.
    fs::write(images.path(&sha).unwrap(), "torn").unwrap();
    assert_eq!(images.read(&sha, len).unwrap(), None);
    images.put(&bytes).unwrap();
    assert_eq!(images.read(&sha, len).unwrap(), Some(bytes));
}

/// ts: an older chat with inline images moves them out the next time it is saved
#[test]
fn an_older_chat_with_inline_images_moves_them_out_the_next_time_it_is_saved() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    let file = dir.join(&format!("{chat_id}.json"));
    // Rewrite the chat the way earlier versions stored it: bytes inline, no hash.
    let mut legacy = aiden_json::parse(&fs::read_to_string(&file).unwrap()).unwrap();
    let first = &mut legacy.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap()[0];
    first.as_object_mut().unwrap().insert("attachments", json!([image("photo")]));
    fs::write(&file, aiden_json::to_string(&legacy)).unwrap();
    fs::remove_dir_all(dir.join(CHAT_IMAGES_DIRECTORY)).unwrap();

    let reopened = crate::support::store(dir.path());
    assert_eq!(
        first_attachment(&reopened.get(&chat_id).unwrap().unwrap()).get("data").and_then(Value::as_str),
        Some(PNG)
    );
    assert!(fs::read_to_string(&file).unwrap().contains(PNG), "reading alone does not rewrite the chat");

    reopened.rename(&chat_id, "Renamed", None).unwrap();
    assert!(!fs::read_to_string(&file).unwrap().contains(PNG));
    assert_eq!(image_files(dir.path()), [image_sha256(&png_bytes())]);
    assert_eq!(first_attachment(&store.get(&chat_id).unwrap().unwrap()).get("data").and_then(Value::as_str), Some(PNG));
}

/// ts: a chat whose image file is missing still loads, with that image's bytes absent
#[test]
fn a_chat_whose_image_file_is_missing_still_loads_with_that_images_bytes_absent() {
    let dir = Scratch::new("aiden-chat-images-");
    let (_store, chat_id) = chat_with_image(dir.path());
    fs::remove_dir_all(dir.join(CHAT_IMAGES_DIRECTORY)).unwrap();

    let reports = Arc::new(AtomicUsize::new(0));
    let counter = reports.clone();
    let reopened = ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            on_image_unavailable: Some(Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            })),
            ..Default::default()
        },
    );
    let chat = reopened.get(&chat_id).unwrap().unwrap();
    let message = &messages(&chat)[0];
    assert_eq!(message.get("content").and_then(Value::as_str), Some("Look"));
    assert_eq!(message.get("attachments").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(first_attachment(&chat).get("data"), None);
    reopened.get(&chat_id).unwrap();
    assert_eq!(reports.load(Ordering::SeqCst), 1, "reported once per missing file");
}

/// Blocks the first shard sync until released; counts later ones.
struct GatedShard {
    shard: String,
    syncs: AtomicUsize,
    reached: Mutex<Option<mpsc::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl DurableIo for GatedShard {
    fn sync_file(&self, _: &Path) -> io::Result<()> {
        Ok(())
    }
    fn sync_directory(&self, directory: &Path) -> io::Result<()> {
        if directory.file_name().is_some_and(|n| n.to_string_lossy() == self.shard)
            && self.syncs.fetch_add(1, Ordering::SeqCst) == 0
        {
            if let Some(reached) = self.reached.lock().unwrap().take() {
                reached.send(()).unwrap();
            }
            self.release.lock().unwrap().recv().unwrap();
        }
        Ok(())
    }
}

/// ts: a put of bytes another put is still syncing waits until the file is durable
#[test]
fn a_put_of_bytes_another_put_is_still_syncing_waits_until_the_file_is_durable() {
    let dir = Scratch::new("aiden-chat-images-");
    let bytes = png_bytes();
    let (reached_tx, reached_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let io = Arc::new(GatedShard {
        shard: image_sha256(&bytes)[..2].to_owned(),
        syncs: AtomicUsize::new(0),
        reached: Mutex::new(Some(reached_tx)),
        release: Mutex::new(release_rx),
    });
    let images = ChatImageStore::new(dir.path(), Some(io), None);
    let second_done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let first = s.spawn(|| images.put(&bytes).unwrap());
        reached_rx.recv().unwrap(); // the file is visible, its directory entry not yet durable
        let second = s.spawn(|| {
            images.put(&bytes).unwrap();
            second_done.store(true, Ordering::SeqCst);
        });
        for _ in 0..20 {
            std::thread::yield_now();
        }
        assert!(!second_done.load(Ordering::SeqCst), "the second put waits for the first one's sync");
        release_tx.send(()).unwrap();
        first.join().unwrap();
        second.join().unwrap();
    });
    assert!(second_done.load(Ordering::SeqCst));
}
