//! port-of: main/services/chat-image-actions.test.ts

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_chats::chat_image_actions::{ChatImageActionDeps, ChatImageActions, grapheme_slices, safe_image_file_stem};
use aiden_json::{Object, Value, json};
use base64::Engine as _;

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

struct Harness {
    dir: PathBuf,
    _dir: tempfile::TempDir,
    actions: ChatImageActions,
    clipboard: Arc<Mutex<Vec<Vec<u8>>>>,
    revealed: Arc<Mutex<Vec<String>>>,
}

fn png_bytes() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PNG).unwrap()
}

fn attachment_messages() -> Value {
    json!({
        "messages": [
            { "id": "m1", "role": "user", "content": "",
              "attachments": [{ "id": "doc", "name": "notes.txt", "mimeType": "text/plain", "kind": "text", "size": 2, "text": "hi" }] },
            { "id": "m2", "role": "assistant", "content": "",
              "attachments": [{ "id": "img", "name": "../Generated image.png", "mimeType": "image/png", "kind": "image", "size": 68, "data": PNG }] },
        ],
    })
}

fn setup() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let clipboard = Arc::new(Mutex::new(Vec::new()));
    let revealed = Arc::new(Mutex::new(Vec::new()));
    let actions = ChatImageActions::new(ChatImageActionDeps {
        get_chat: Arc::new(|id: &str| Ok(if id == "chat-1" { Some(attachment_messages()) } else { None })),
        read_image: None,
        downloads_dir: {
            let root = root.clone();
            Arc::new(move || root.clone())
        },
        write_clipboard_image: {
            let clipboard = clipboard.clone();
            Arc::new(move |bytes: &[u8]| {
                clipboard.lock().unwrap().push(bytes.to_vec());
                Ok(())
            })
        },
        show_item_in_folder: {
            let revealed = revealed.clone();
            Arc::new(move |file: &str| revealed.lock().unwrap().push(file.to_owned()))
        },
    });
    Harness { dir: root, _dir: dir, actions, clipboard, revealed }
}

fn image_ref(chat_id: &str, attachment_id: &str) -> Value {
    json!({ "chatId": chat_id, "attachmentId": attachment_id })
}

fn assert_error(result: Result<impl std::fmt::Debug, String>, needle: &str) {
    match result {
        Ok(value) => panic!("expected an error containing {needle:?}, got {value:?}"),
        Err(error) => assert!(error.contains(needle), "error {error:?} does not contain {needle:?}"),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// ts: saving writes the stored bytes to Downloads under a fresh, safe name and never overwrites
#[test]
fn saving_writes_the_stored_bytes_to_downloads_under_a_fresh_safe_name_and_never_overwrites() {
    let h = setup();
    std::fs::write(h.dir.join("Generated image.png"), "keep me").unwrap();
    let first = h.actions.save_to_downloads(&image_ref("chat-1", "img")).unwrap();
    let second = h.actions.save_to_downloads(&image_ref("chat-1", "img")).unwrap();
    assert_eq!(vec![file_name(&first), file_name(&second)], vec!["Generated image (1).png", "Generated image (2).png"]);
    assert_eq!(first.parent(), Some(h.dir.as_path()));
    assert_eq!(std::fs::read_to_string(h.dir.join("Generated image.png")).unwrap(), "keep me");
    assert_eq!(std::fs::read(&first).unwrap(), png_bytes());
    h.actions.show_saved(&Value::from(first.to_string_lossy().as_ref())).unwrap();
    assert_eq!(*h.revealed.lock().unwrap(), vec![first.to_string_lossy().into_owned()]);
    assert_error(
        h.actions.show_saved(&Value::from(h.dir.join("Generated image.png").to_string_lossy().as_ref())),
        "isn't available",
    );
}

/// ts: only an image stored in that chat can be saved or copied
#[test]
fn only_an_image_stored_in_that_chat_can_be_saved_or_copied() {
    let h = setup();
    for input in [
        json!({ "chatId": "chat-1", "attachmentId": "missing" }),
        json!({ "chatId": "chat-1", "attachmentId": "doc" }),
        json!({ "chatId": "other", "attachmentId": "img" }),
        json!({ "chatId": "chat-1", "attachmentId": "img", "path": "/etc/passwd" }),
        json!({ "chatId": "chat-1" }),
        Value::from("img"),
    ] {
        assert!(h.actions.save_to_downloads(&input).is_err());
        assert!(h.actions.copy(&input).is_err());
        assert!(h.actions.data(&input).is_err());
    }
    assert_eq!(std::fs::read_dir(&h.dir).unwrap().count(), 0);
    assert!(h.clipboard.lock().unwrap().is_empty());
    assert!(h.actions.copy(&image_ref("chat-1", "img")).unwrap());
    assert_eq!(*h.clipboard.lock().unwrap(), vec![png_bytes()]);
    assert_eq!(h.actions.data(&image_ref("chat-1", "img")).unwrap(), PNG);
}

/// ts: an image kept as a file is read from that file alone
#[test]
fn an_image_kept_as_a_file_is_read_from_that_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let reads = Arc::new(Mutex::new(Vec::new()));
    let sha256 = "c".repeat(64);
    let expected_hash = sha256.clone();
    let actions = ChatImageActions::new(ChatImageActionDeps {
        get_chat: Arc::new(|_id: &str| {
            Ok(Some(json!({
                "messages": [{
                    "id": "m1", "role": "assistant", "content": "", "createdAt": 1,
                    "attachments": [
                        { "id": "img", "name": "Chart.png", "mimeType": "image/png", "kind": "image", "size": 68, "sha256": "c".repeat(64) },
                        { "id": "gone", "name": "Gone.png", "mimeType": "image/png", "kind": "image", "size": 68, "sha256": "d".repeat(64) },
                    ],
                }],
            })))
        }),
        read_image: Some({
            let reads = reads.clone();
            Arc::new(move |hash: &str, size: u64| {
                reads.lock().unwrap().push(hash.to_owned());
                Ok(if hash == expected_hash && size == 68 { Some(png_bytes()) } else { None })
            })
        }),
        downloads_dir: Arc::new(move || root.clone()),
        write_clipboard_image: Arc::new(|_bytes: &[u8]| Ok(())),
        show_item_in_folder: Arc::new(|_file: &str| {}),
    });
    assert_eq!(actions.data(&image_ref("chat-1", "img")).unwrap(), PNG);
    let saved = actions.save_to_downloads(&image_ref("chat-1", "img")).unwrap();
    assert_eq!(std::fs::read(&saved).unwrap(), png_bytes());
    assert_error(actions.data(&image_ref("chat-1", "gone")), "isn't saved");
    assert_eq!(*reads.lock().unwrap(), vec![sha256.clone(), sha256, "d".repeat(64)]);
}

/// ts: file names lose separators, control characters and leading dots
#[test]
fn file_names_lose_separators_control_characters_and_leading_dots() {
    assert_eq!(safe_image_file_stem("../../etc/passwd.png"), "etc passwd");
    assert_eq!(safe_image_file_stem(".hidden\u{0000}name.jpg"), "hidden name");
    assert_eq!(safe_image_file_stem("..."), "Image");
    assert_eq!(safe_image_file_stem(&"x".repeat(400)).chars().count(), 120);
}

/// ts: long names in 3- and 4-byte characters fit the 255-byte file name limit and are cut between characters
#[test]
fn long_names_in_3_and_4_byte_characters_fit_the_255_byte_file_name_limit_and_are_cut_between_characters() {
    let zwj = char::from_u32(0x200d).unwrap();
    let acute = char::from_u32(0x0301).unwrap();
    for name in
        ["写真".repeat(100), "\u{1f305}".repeat(100), format!("👩🏽{zwj}🚀").repeat(40), format!("e{acute}").repeat(200)]
    {
        let stem = safe_image_file_stem(&format!("{name}.png"));
        assert!(format!("{stem} (999).heic").len() <= 255, "{} bytes", format!("{stem} (999).heic").len());
        assert!(!stem.is_empty() && name.starts_with(&stem), "a prefix of the original name");
        let kept = grapheme_slices(&stem);
        let original = grapheme_slices(&name);
        assert_eq!(kept, original[..kept.len()].to_vec());
    }
}

/// ts: bidi overrides, isolates and C1 controls cannot disguise a saved file's name
#[test]
fn bidi_overrides_isolates_and_c1_controls_cannot_disguise_a_saved_file_name() {
    assert_eq!(safe_image_file_stem("photo\u{202e}gnp.exe"), "photo gnp");
    assert_eq!(safe_image_file_stem("a\u{2066}b\u{2069}c\u{200f}d\u{0085}e\u{009b}f.png"), "a b c d e f");
    assert_eq!(safe_image_file_stem("\u{202d}\u{202c}.png"), "Image");
}

/// rust-only: a PDF of a message is saved as an image is: a safe name, never over another file, and
/// Show in Finder knows it
#[test]
fn a_pdf_is_saved_under_a_fresh_safe_name_and_can_be_shown() {
    let harness = setup();
    let save = |name: &str| harness.actions.save_pdf_to_downloads(name, b"%PDF-1.7").unwrap();
    let names: Vec<String> =
        ["../Plan.pdf", "Plan.PDF", "notes", "..", "a\u{202e}fdp.exe"].map(|name| file_name(&save(name))).to_vec();
    assert_eq!(names, ["Plan.pdf", "Plan (1).pdf", "notes.pdf", "Document.pdf", "a fdp.pdf"]);
    let saved = save("Plan.pdf");
    assert_eq!(std::fs::read(&saved).unwrap(), b"%PDF-1.7");
    assert_eq!(harness.actions.show_saved(&Value::from(saved.display().to_string())), Ok(true));
}

/// ts: a saved image keeps the extension of its stored type
#[test]
fn a_saved_image_keeps_the_extension_of_its_stored_type() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let types = [
        ("image/png", "png"),
        ("image/jpeg", "jpg"),
        ("image/gif", "gif"),
        ("image/webp", "webp"),
        ("image/bmp", "bmp"),
        ("image/heic", "heic"),
        ("image/heif", "heif"),
    ];
    let attachments: Vec<Value> = types
        .iter()
        .enumerate()
        .map(|(index, (mime_type, _))| {
            let mut object = Object::new();
            object.insert("id".to_owned(), Value::from(format!("img-{index}")));
            object.insert("name".to_owned(), Value::from(format!("Picture {index}.png")));
            object.insert("mimeType".to_owned(), Value::from(*mime_type));
            object.insert("kind".to_owned(), Value::from("image"));
            object.insert("size".to_owned(), Value::from(68.0));
            object.insert("data".to_owned(), Value::from(PNG));
            Value::Object(object)
        })
        .collect();
    let chat = json!({ "messages": [{ "id": "m", "role": "assistant", "content": "", "createdAt": 1, "attachments": attachments }] });
    let actions = ChatImageActions::new(ChatImageActionDeps {
        get_chat: Arc::new(move |_id: &str| Ok(Some(chat.clone()))),
        read_image: None,
        downloads_dir: Arc::new(move || root.clone()),
        write_clipboard_image: Arc::new(|_bytes: &[u8]| Ok(())),
        show_item_in_folder: Arc::new(|_file: &str| {}),
    });
    let mut saved = Vec::new();
    for index in 0..types.len() {
        let path = actions.save_to_downloads(&image_ref("c", &format!("img-{index}"))).unwrap();
        saved.push(file_name(&path));
    }
    let expected: Vec<String> =
        types.iter().enumerate().map(|(index, (_, extension))| format!("Picture {index}.{extension}")).collect();
    assert_eq!(saved, expected);
}
