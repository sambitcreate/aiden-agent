//! port-of: main/services/chat-image-storage.test.ts

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aiden_chats::{
    AppendMeta, AttachmentRequest, AttachmentResponse, CHAT_IMAGES_DIRECTORY, ChatImageStore, ChatStore,
    ChatStoreOptions, FirstMessageChat, NewChat, chat_image_url, handle_chat_attachment_request, image_sha256,
    parse_chat_image_url, project_aiden_chat_export,
};
use aiden_core::Clock;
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

const DAY: u64 = 24 * 60 * 60 * 1_000;

const TEST_NOW_MS: i64 = 1_000_000;

fn touch_image_files(directory: &Path, ms: u64) {
    let root = directory.join(CHAT_IMAGES_DIRECTORY);
    let then = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
    for shard in fs::read_dir(&root).unwrap().flatten() {
        let name = shard.file_name().to_string_lossy().into_owned();
        if name.len() != 2 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        for file in fs::read_dir(shard.path()).unwrap().flatten() {
            fs::File::options()
                .write(true)
                .open(file.path())
                .unwrap()
                .set_times(fs::FileTimes::new().set_accessed(then).set_modified(then))
                .unwrap();
        }
    }
}

fn image_of(id: &str, data: &str) -> Value {
    let size = STANDARD.decode(data).unwrap().len();
    json!({ "id": id, "name": format!("{id}.png"), "mimeType": "image/png", "kind": "image", "size": size, "data": data })
}

fn options(images: Option<Arc<ChatImageStore>>, delay: Option<u64>, grace: Option<u64>) -> ChatStoreOptions {
    ChatStoreOptions { images, image_sweep_delay_ms: delay, image_sweep_grace_ms: grace, ..Default::default() }
}

/// ts: sweeping keeps referenced, recent and protected images and removes the rest
#[test]
fn sweeping_keeps_referenced_recent_and_protected_images_and_removes_the_rest() {
    let dir = Scratch::new("aiden-chat-images-");
    let images = ChatImageStore::new(dir.path(), None, None);
    let kept = images.put(b"kept").unwrap();
    let unused = images.put(b"unused").unwrap();
    let guarded = images.put(b"guarded").unwrap();
    touch_image_files(dir.path(), 1_000);
    let recent = images.put(b"recent").unwrap();
    let staging = dir
        .join(CHAT_IMAGES_DIRECTORY)
        .join(&unused[..2])
        .join(format!(".{unused}.00000000-0000-4000-8000-000000000000.tmp"));
    fs::write(&staging, "partial").unwrap();
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_000);
    fs::File::options().write(true).open(&staging).unwrap().set_times(fs::FileTimes::new().set_modified(old)).unwrap();

    let protected = guarded.clone();
    let result = images
        .sweep(
            &[kept.clone()].into_iter().collect(),
            &aiden_chats::images::ChatImageSweepOptions {
                grace_ms: DAY,
                is_protected: Some(Arc::new(move |sha: &str| sha == protected)),
            },
        )
        .unwrap();

    assert_eq!(result.removed, 1);
    let mut expected = vec![kept, guarded, recent];
    expected.sort();
    assert_eq!(image_files(dir.path()), expected);
}

/// ts: a saved chat keeps image references on disk and still returns the bytes to the app
#[test]
fn a_saved_chat_keeps_image_references_on_disk_and_still_returns_the_bytes_to_the_app() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    let sha = image_sha256(&png_bytes());

    let on_disk = fs::read_to_string(dir.join(&format!("{chat_id}.json"))).unwrap();
    assert!(!on_disk.contains(PNG), "the chat file carries no image bytes");
    assert_eq!(image_files(dir.path()), std::slice::from_ref(&sha));

    let loaded =
        messages(&store.get(&chat_id).unwrap().unwrap())[0].get("attachments").unwrap().as_array().unwrap()[0].clone();
    assert_eq!(loaded, image("photo"));

    let reference = first_attachment(&store.get_with_image_references(&chat_id).unwrap().unwrap());
    assert_eq!(reference.get("data"), None);
    assert_eq!(reference.get("sha256").and_then(Value::as_str), Some(sha.as_str()));
    assert_eq!(
        [reference.get("width").and_then(Value::as_f64), reference.get("height").and_then(Value::as_f64)],
        [Some(1.0), Some(1.0)]
    );

    // A chat read with its bytes still reaches the window as a link.
    let hydrated = store.get(&chat_id).unwrap().unwrap();
    let projected = first_attachment(&store.renderer_chat(&hydrated));
    assert_eq!(projected.get("data"), None);
    assert_eq!(projected.get("url").and_then(Value::as_str), Some(chat_image_url(&chat_id, &sha).as_str()));
    assert_eq!(
        [projected.get("width").and_then(Value::as_f64), projected.get("height").and_then(Value::as_f64)],
        [Some(1.0), Some(1.0)]
    );
}

/// ts: an exported chat carries its images inline and leaves out one whose file is gone
#[test]
fn an_exported_chat_carries_its_images_inline_and_leaves_out_one_whose_file_is_gone() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Second",
                     "attachments": [image_of("lost", &STANDARD.encode(b"lost"))] }),
            AppendMeta::default(),
        )
        .unwrap();
    let lost = image_sha256(b"lost");
    fs::remove_dir_all(dir.join(CHAT_IMAGES_DIRECTORY).join(&lost[..2])).unwrap();

    let exported = project_aiden_chat_export(&store.get(&chat_id).unwrap().unwrap()).unwrap();
    let messages = exported.get("chat").unwrap().get("messages").unwrap().as_array().unwrap();
    assert_eq!(messages[0].get("attachments").unwrap().as_array().unwrap()[0], image("photo"));
    assert_eq!(messages[1].get("attachments"), None);
}

/// ts: a copied chat shares its source's image file
#[test]
fn a_copied_chat_shares_its_sources_image_file() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    store.append_message(&chat_id, &json!({ "role": "assistant", "content": "Nice." }), AppendMeta::default()).unwrap();
    let copy = store.copy_visible_history(&chat_id, "default", None).unwrap();
    let sha = image_sha256(&png_bytes());

    assert_eq!(image_files(dir.path()), std::slice::from_ref(&sha));
    let attachment = first_attachment(&copy);
    assert_eq!(attachment.get("data"), None);
    assert_eq!(attachment.get("sha256").and_then(Value::as_str), Some(sha.as_str()));
    assert_eq!(
        [attachment.get("width").and_then(Value::as_f64), attachment.get("height").and_then(Value::as_f64)],
        [Some(1.0), Some(1.0)]
    );
    assert_eq!(first_attachment(&store.get(&id(&copy)).unwrap().unwrap()), image("photo"));
}

/// ts: images of a deleted chat are swept while images another chat still uses stay
#[test]
fn images_of_a_deleted_chat_are_swept_while_images_another_chat_still_uses_stay() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    let other = id(&store.create(NewChat::default()).unwrap());
    let mut other_bytes = png_bytes();
    let last = other_bytes.len() - 1;
    other_bytes[last] ^= 1;
    store
        .append_message(
            &other,
            &json!({ "role": "user", "content": "Keep",
                     "attachments": [image("photo"), image_of("second", &STANDARD.encode(&other_bytes))] }),
            AppendMeta::default(),
        )
        .unwrap();
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Only here",
                     "attachments": [image_of("third", &STANDARD.encode(b"only-here"))] }),
            AppendMeta::default(),
        )
        .unwrap();
    store.remove(&other).unwrap();
    touch_image_files(dir.path(), 1_000);

    // This process wrote those images within the day, so they are kept.
    assert_eq!(store.sweep_unused_images(false).unwrap().removed, 0);

    // After a restart, the sweep the deletion asked for removes only the image
    // no remaining chat names.
    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.sweep_unused_images(true).unwrap().removed, 1);
    let mut expected = vec![image_sha256(&png_bytes()), image_sha256(b"only-here")];
    expected.sort();
    assert_eq!(image_files(dir.path()), expected);
    let messages = messages(&restarted.get(&chat_id).unwrap().unwrap());
    assert_eq!(
        messages.last().unwrap().get("attachments").unwrap().as_array().unwrap()[0].get("data").and_then(Value::as_str),
        Some(STANDARD.encode(b"only-here").as_str())
    );

    // Nothing was deleted since, so the next start reads no chats at all.
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Orphan",
                     "attachments": [image_of("orphan", &STANDARD.encode(b"orphan"))] }),
            AppendMeta::default(),
        )
        .unwrap();
    store.clear_messages(&chat_id).unwrap();
    touch_image_files(dir.path(), 1_000);
    let quiet = crate::support::store(dir.path());
    assert_eq!(quiet.sweep_unused_images(true).unwrap().removed, 3);
    assert_eq!(quiet.sweep_unused_images(true).unwrap().removed, 0);
}

/// ts: a delete that fails after the chat file is gone still leaves its images to a later sweep
#[test]
fn a_delete_that_fails_after_the_chat_file_is_gone_still_leaves_its_images_to_a_later_sweep() {
    let dir = Scratch::new("aiden-chat-images-");
    let failing = Arc::new(AtomicBool::new(false));
    let flag = failing.clone();
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            io: Some(Arc::new(crate::support::Hooks {
                sync_directory: Some(Box::new(move |_| {
                    if flag.load(Ordering::SeqCst) {
                        return Err(io::Error::new(io::ErrorKind::StorageFull, "No space left"));
                    }
                    Ok(())
                })),
                ..Default::default()
            })),
            ..Default::default()
        },
    ));
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Look", "attachments": [image("photo")] }),
            AppendMeta::default(),
        )
        .unwrap();

    failing.store(true, Ordering::SeqCst);
    assert!(store.remove(&chat_id).is_err());
    failing.store(false, Ordering::SeqCst);
    assert!(!dir.join(&format!("{chat_id}.json")).exists());

    touch_image_files(dir.path(), 1_000);
    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.sweep_unused_images(true).unwrap().removed, 1);
    assert!(image_files(dir.path()).is_empty());
}

/// ts: a sweep that overlaps a delete does not use up the deleted chat's cleanup
#[test]
fn a_sweep_that_overlaps_a_delete_does_not_use_up_the_deleted_chats_cleanup() {
    let dir = Scratch::new("aiden-chat-images-");
    let store = crate::support::store(dir.path());
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Look", "attachments": [image("photo")] }),
            AppendMeta::default(),
        )
        .unwrap();
    touch_image_files(dir.path(), 1_000);

    // The sweep runs while the delete has started but the chat still names its image.
    let overlapping = Arc::new(Mutex::new(None::<usize>));
    let recorded = overlapping.clone();
    let directory = dir.path().to_path_buf();
    store
        .remove_if(
            &chat_id,
            Some(&|_| {
                let other = crate::support::store(&directory);
                *recorded.lock().unwrap() = Some(other.sweep_unused_images(true).unwrap().removed);
                Ok(())
            }),
        )
        .unwrap();
    assert_eq!(*overlapping.lock().unwrap(), Some(0));
    assert_eq!(image_files(dir.path()), [image_sha256(&png_bytes())]);

    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.sweep_unused_images(true).unwrap().removed, 1);
    assert!(image_files(dir.path()).is_empty());
}

/// ts: a staging file left by an interrupted write is cleaned up once it is old enough
#[test]
fn a_staging_file_left_by_an_interrupted_write_is_cleaned_up_once_it_is_old_enough() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    let sha = image_sha256(&png_bytes());
    store.clear_messages(&chat_id).unwrap();
    touch_image_files(dir.path(), 1_000);
    let staging = dir
        .join(CHAT_IMAGES_DIRECTORY)
        .join(&sha[..2])
        .join(format!(".{sha}.{}.tmp", "00000000-0000-4000-8000-000000000001"));
    fs::write(&staging, png_bytes()).unwrap();

    // The unused image goes; the staging file is too young, so the cleanup
    // request stays for a later pass.
    let restarted = crate::support::store(dir.path());
    assert_eq!(restarted.sweep_unused_images(true).unwrap().removed, 1);
    assert_eq!(image_files(dir.path()), [staging.file_name().unwrap().to_string_lossy().into_owned()]);

    touch_image_files(dir.path(), 1_000);
    crate::support::store(dir.path()).sweep_unused_images(true).unwrap();
    assert!(image_files(dir.path()).is_empty());
}

/// ts: storing bytes that are already on disk renews them, so a sweep keeps them
#[test]
fn storing_bytes_that_are_already_on_disk_renews_them_so_a_sweep_keeps_them() {
    let dir = Scratch::new("aiden-chat-images-");
    let images = ChatImageStore::new(dir.path(), None, None);
    let sha = images.put(&png_bytes()).unwrap();
    touch_image_files(dir.path(), 1_000);
    images.put(&png_bytes()).unwrap();
    let result = images
        .sweep(&HashSet::new(), &aiden_chats::images::ChatImageSweepOptions { grace_ms: DAY, is_protected: None })
        .unwrap();
    assert_eq!((result.removed, result.deferred), (0, 1));
    let next = result.next_due_in_ms.unwrap();
    assert!(next > DAY - 60_000 && next <= DAY, "due again about a day from now");
    assert_eq!(image_files(dir.path()), [sha]);
}

/// A shard-sync seam that fails on demand.
struct FlakyShard {
    shard: String,
    fail: AtomicBool,
    synced: Mutex<Vec<String>>,
}

impl DurableIo for FlakyShard {
    fn sync_file(&self, target: &Path) -> io::Result<()> {
        self.synced.lock().unwrap().push(format!("file {}", target.file_name().unwrap().to_string_lossy()));
        Ok(())
    }
    fn sync_directory(&self, directory: &Path) -> io::Result<()> {
        if directory.file_name().is_some_and(|n| n.to_string_lossy() == self.shard) {
            if self.fail.swap(false, Ordering::SeqCst) {
                return Err(io::Error::other("I/O error"));
            }
            self.synced.lock().unwrap().push("shard".to_owned());
        }
        Ok(())
    }
}

/// ts: a put after a failed sync syncs the existing file again before it succeeds
#[test]
fn a_put_after_a_failed_sync_syncs_the_existing_file_again_before_it_succeeds() {
    let dir = Scratch::new("aiden-chat-images-");
    let sha = image_sha256(&png_bytes());
    let io = Arc::new(FlakyShard { shard: sha[..2].to_owned(), fail: AtomicBool::new(true), synced: Mutex::default() });
    let images = ChatImageStore::new(dir.path(), Some(io.clone()), None);

    assert!(images.put(&png_bytes()).is_err());
    assert_eq!(image_files(dir.path()), vec![sha.clone()], "the file was published before the sync failed");
    io.synced.lock().unwrap().clear();
    assert_eq!(images.put(&png_bytes()).unwrap(), sha);
    assert_eq!(*io.synced.lock().unwrap(), [format!("file {sha}"), "shard".to_owned()]);

    // Once durable, reusing the bytes in this process syncs nothing more.
    io.synced.lock().unwrap().clear();
    images.put(&png_bytes()).unwrap();
    assert!(io.synced.lock().unwrap().is_empty());

    // A swept image written again starts over: its new file is synced again after another
    // failed sync, not trusted from before.
    images
        .sweep(&HashSet::new(), &aiden_chats::images::ChatImageSweepOptions { grace_ms: 0, is_protected: None })
        .unwrap();
    assert!(image_files(dir.path()).is_empty());
    io.fail.store(true, Ordering::SeqCst);
    assert!(images.put(&png_bytes()).is_err());
    io.synced.lock().unwrap().clear();
    assert_eq!(images.put(&png_bytes()).unwrap(), sha);
    assert_eq!(*io.synced.lock().unwrap(), [format!("file {sha}"), "shard".to_owned()]);
}

/// ts: unused images still inside their grace are swept once it runs out, without another delete
#[test]
fn unused_images_still_inside_their_grace_are_swept_once_it_runs_out_without_another_delete() {
    let dir = Scratch::new("aiden-chat-images-");
    let clock = Arc::new(aiden_core::FakeClock::new(TEST_NOW_MS));
    let timers = Arc::new(crate::support::ManualTimer::default());
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            clock: Some(clock.clone()),
            image_sweep_delay_ms: Some(20),
            image_sweep_grace_ms: Some(300),
            image_timer: Some(timers.clone()),
            ..Default::default()
        },
    ));
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Look", "attachments": [image("photo")] }),
            AppendMeta::default(),
        )
        .unwrap();
    // The image's mtime sits on the fake clock, so the grace window is exact.
    touch_image_files(dir.path(), TEST_NOW_MS as u64);
    store.remove(&chat_id).unwrap();
    assert_eq!(image_files(dir.path()), [image_sha256(&png_bytes())]);
    let marker = dir.join(CHAT_IMAGES_DIRECTORY).join(".sweep-needed");
    assert!(marker.exists());

    // The delete's sweep runs while the file is still inside its grace: it stays and the next
    // check is due when the grace runs out, without another delete.
    assert_eq!(timers.live().len(), 1);
    timers.fire_first();
    assert_eq!(image_files(dir.path()), [image_sha256(&png_bytes())]);
    assert_eq!(timers.live(), [(2, 300)]);
    assert!(marker.exists());

    clock.set_now_ms(clock.now_ms() + 1_000);
    timers.fire_first();
    assert!(image_files(dir.path()).is_empty());
    assert!(!marker.exists());
    assert!(timers.live().is_empty());
}

/// ts: a sweep that cannot finish is tried again later, without another delete
#[test]
fn a_sweep_that_cannot_finish_is_tried_again_later_without_another_delete() {
    let dir = Scratch::new("aiden-chat-images-");
    let clock = Arc::new(aiden_core::FakeClock::new(TEST_NOW_MS));
    let timers = Arc::new(crate::support::ManualTimer::default());
    let store = Arc::new(ChatStore::new(
        dir.path(),
        ChatStoreOptions {
            clock: Some(clock),
            image_sweep_delay_ms: Some(20),
            image_sweep_grace_ms: Some(0),
            image_timer: Some(timers.clone()),
            ..Default::default()
        },
    ));
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    store
        .append_message(
            &chat_id,
            &json!({ "role": "user", "content": "Look", "attachments": [image("photo")] }),
            AppendMeta::default(),
        )
        .unwrap();
    store.remove(&chat_id).unwrap();
    // The scheduled sweep fails before it can look at any file: the chats folder is briefly
    // unavailable (a file stands where the folder should be).
    let saved = dir.path().with_extension("saved");
    fs::rename(dir.path(), &saved).unwrap();
    fs::write(dir.path(), "unavailable").unwrap();
    assert_eq!(timers.live().len(), 1);
    timers.fire_first();
    assert_eq!(timers.live().len(), 1, "a sweep that could not finish is retried");

    fs::remove_file(dir.path()).unwrap();
    fs::rename(&saved, dir.path()).unwrap();
    timers.fire_first();
    let marker = dir.join(CHAT_IMAGES_DIRECTORY).join(".sweep-needed");
    assert!(image_files(dir.path()).is_empty());
    assert!(!marker.exists());
    assert!(timers.live().is_empty());
}

/// ts: the window's image link serves the stored bytes and revalidates by hash
#[test]
fn the_windows_image_link_serves_the_stored_bytes_and_revalidates_by_hash() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    let sha = image_sha256(&png_bytes());
    let hydrated = store.get(&chat_id).unwrap().unwrap();
    let projected = first_attachment(&store.renderer_chat(&hydrated));
    assert_eq!(projected.get("data"), None, "the window receives a link instead of the bytes");
    let url = projected.get("url").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(parse_chat_image_url(&url), Some((chat_id.clone(), sha.clone())));

    let request = |method: &str, if_none_match: Option<&str>| AttachmentRequest {
        method: method.to_owned(),
        url: url.clone(),
        if_none_match: if_none_match.map(str::to_owned),
    };
    let response = handle_chat_attachment_request(&store, &request("GET", None));
    assert_eq!(response.status, 200);
    assert_eq!(header(&response, "content-type"), Some("image/png"));
    assert_eq!(header(&response, "etag"), Some(format!("\"{sha}\"").as_str()));
    assert_eq!(response.body, png_bytes());

    let revalidated = handle_chat_attachment_request(&store, &request("GET", Some(&format!("\"{sha}\""))));
    assert_eq!(revalidated.status, 304);
    assert!(revalidated.body.is_empty());

    let head = handle_chat_attachment_request(&store, &request("HEAD", None));
    assert_eq!(head.status, 200);
    assert_eq!(header(&head, "content-length"), Some(png_bytes().len().to_string().as_str()));
}

fn header<'a>(response: &'a AttachmentResponse, name: &str) -> Option<&'a str> {
    response.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

/// ts: an image link only works for an image the chat still lists
#[test]
fn an_image_link_only_works_for_an_image_the_chat_still_lists() {
    let dir = Scratch::new("aiden-chat-images-");
    let (store, chat_id) = chat_with_image(dir.path());
    let other = id(&store.create(NewChat::default()).unwrap());
    let sha = image_sha256(&png_bytes());
    let base = "aiden-attachment://image";
    let request = |method: &str, url: String| AttachmentRequest { method: method.to_owned(), url, if_none_match: None };
    let statuses: Vec<u16> = [
        format!("{base}/{other}/{sha}"),
        format!("{base}/{chat_id}/{}", "0".repeat(64)),
        format!("{base}/missing-chat/{sha}"),
        format!("{base}/{chat_id}/{sha}?x=1"),
        format!("{base}/{chat_id}/..%2F{sha}"),
        format!("aiden-attachment://other/{chat_id}/{sha}"),
    ]
    .into_iter()
    .map(|url| handle_chat_attachment_request(&store, &request("GET", url)).status)
    .collect();
    assert_eq!(statuses, [404, 404, 404, 404, 404, 404]);
    assert_eq!(handle_chat_attachment_request(&store, &request("POST", format!("{base}/{chat_id}/{sha}"))).status, 405);
}

/// ts: writes, metadata mutations and reference reads read zero stored image files while get and export still inline bytes
#[test]
fn writes_metadata_mutations_and_reference_reads_read_zero_stored_image_files_while_get_and_export_still_inline_bytes()
{
    let dir = Scratch::new("aiden-chat-images-");
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = reads.clone();
    let raw = Arc::new(ChatImageStore::new(dir.path(), None, None).with_read_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })));
    let store = Arc::new(ChatStore::new(dir.path(), options(Some(raw), None, None)));

    let first_sha = image_sha256(&png_bytes());
    let mut second_bytes = png_bytes();
    let last = second_bytes.len() - 1;
    second_bytes[last] ^= 1;
    let second_base64 = STANDARD.encode(&second_bytes);
    let second_sha = image_sha256(&second_bytes);

    let no_fence = || Ok(());
    let created = store
        .create_with_first_message(FirstMessageChat {
            id: "chat-img-ref-1".to_owned(),
            title: Some("New agent".to_owned()),
            workspace_id: "workspace-1".to_owned(),
            ephemeral: false,
            provider_id: None,
            model: None,
            thinking_level: None,
            turn_id: "turn-1".to_owned(),
            fingerprint: "fp-1".to_owned(),
            message: json!({ "id": "msg-first-1", "role": "user", "content": "Inspect this screenshot", "attachments": [image("first")] }),
            assert_current: &no_fence,
        })
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let created_attachment = first_attachment(&created);
    assert_eq!(created_attachment.get("data"), None);
    assert_eq!(created_attachment.get("sha256").and_then(Value::as_str), Some(first_sha.as_str()));
    assert_eq!(
        [
            created_attachment.get("width").and_then(Value::as_f64),
            created_attachment.get("height").and_then(Value::as_f64)
        ],
        [Some(1.0), Some(1.0)]
    );

    let appended = store
        .append_message(
            &id(&created),
            &json!({ "role": "user", "content": "Here is another screenshot",
                     "attachments": [image_of("grab-thumb_1", &second_base64)] }),
            AppendMeta::default(),
        )
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    let shas: Vec<_> = messages(&appended)
        .iter()
        .map(|m| {
            m.get("attachments").unwrap().as_array().unwrap()[0]
                .get("sha256")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(shas, [Some(first_sha.clone()), Some(second_sha.clone())]);
    assert!(
        messages(&appended).iter().all(|m| m.get("attachments").unwrap().as_array().unwrap()[0].get("data").is_none())
    );

    let chat_id = id(&created);
    let replied = store
        .append_message(
            &chat_id,
            &json!({ "role": "assistant", "content": "Checked both screenshots." }),
            AppendMeta::default(),
        )
        .unwrap();
    let model_updated =
        store.set_chat_model_selection(&chat_id, "anthropic", "claude-sonnet-4-5", None, Some(Some("high"))).unwrap();
    let auto_titled = store.replace_auto_title(&chat_id, "New agent", "Screenshot check", None).unwrap().unwrap();
    let renamed_if_unchanged =
        store.replace_title_if_unchanged(&chat_id, "Screenshot check", "Updated screenshot check").unwrap().unwrap();
    let renamed = store.rename(&chat_id, "Final title", None).unwrap();
    let copied = store.copy_visible_history(&chat_id, "default", None).unwrap();
    let referenced = store.get_with_image_references(&chat_id).unwrap().unwrap();

    assert_eq!(reads.load(Ordering::SeqCst), 0, "no write, mutation or reference read touches stored image files");

    for snapshot in [replied, model_updated, auto_titled, renamed_if_unchanged, renamed, copied, referenced.clone()] {
        let first = first_attachment(&snapshot);
        assert_eq!(first.get("data"), None);
        assert_eq!(first.get("sha256").and_then(Value::as_str), Some(first_sha.as_str()));
        assert_eq!(
            [first.get("width").and_then(Value::as_f64), first.get("height").and_then(Value::as_f64)],
            [Some(1.0), Some(1.0)]
        );
        let projected = first_attachment(&store.renderer_chat(&snapshot));
        assert_eq!(projected.get("data"), None);
        assert_eq!(
            projected.get("url").and_then(Value::as_str),
            Some(chat_image_url(snapshot.get("id").and_then(Value::as_str).unwrap(), &first_sha).as_str())
        );
        assert_eq!(
            [projected.get("width").and_then(Value::as_f64), projected.get("height").and_then(Value::as_f64)],
            [Some(1.0), Some(1.0)]
        );
    }

    // Legacy unsaved inline attachments keep their inline bytes, while hydrated and reference
    // reads project identical renderer links and dimensions.
    let mut legacy = created.clone();
    legacy.insert(
        "messages",
        json!([{ "id": "m-legacy", "role": "user", "content": "Legacy", "createdAt": 1, "attachments": [image("first")] }]),
    );
    let legacy_projected = first_attachment(&aiden_chats::chat_for_renderer(&legacy));
    assert_eq!(legacy_projected.get("data").and_then(Value::as_str), Some(PNG));
    assert_eq!(legacy_projected.get("url"), None);

    // Hydrated reads for exports and model turns still load inline base64 bytes.
    let hydrated = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    let hydrated_messages = messages(&hydrated);
    assert_eq!(
        hydrated_messages[0].get("attachments").unwrap().as_array().unwrap()[0].get("data").and_then(Value::as_str),
        Some(PNG)
    );
    assert_eq!(
        hydrated_messages[1].get("attachments").unwrap().as_array().unwrap()[0].get("data").and_then(Value::as_str),
        Some(second_base64.as_str())
    );
    assert_eq!(first_attachment(&store.renderer_chat(&hydrated)), first_attachment(&store.renderer_chat(&referenced)));
    let exported = project_aiden_chat_export(&hydrated).unwrap();
    assert_eq!(
        exported.get("chat").unwrap().get("messages").unwrap().as_array().unwrap()[0]
            .get("attachments")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .get("data")
            .and_then(Value::as_str),
        Some(PNG)
    );
}

/// Rust only: quitting drops the planned sweep (main's timer is unref'd), and the marker stays for
/// the next launch.
#[test]
fn stopping_the_sweeper_drops_the_planned_sweep_and_keeps_its_marker() {
    let dir = Scratch::new("aiden-chat-images-");
    let timers = Arc::new(crate::support::ManualTimer::default());
    let options =
        ChatStoreOptions { image_sweep_delay_ms: Some(20), image_timer: Some(timers.clone()), ..Default::default() };
    let store = ChatStore::new(dir.path(), options);
    let chat_id = id(&store.create(NewChat::default()).unwrap());
    let message = json!({ "role": "user", "content": "Look", "attachments": [image("photo")] });
    store.append_message(&chat_id, &message, AppendMeta::default()).unwrap();
    store.remove(&chat_id).unwrap();
    assert_eq!(timers.live().len(), 1);

    store.sweeper().stop();
    assert!(timers.live().is_empty());
    assert!(dir.join(CHAT_IMAGES_DIRECTORY).join(".sweep-needed").exists());
}
