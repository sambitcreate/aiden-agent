//! port-of: main/handlers/bot-files.test.ts

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_files::{
    BOT_FILES_LIST_CHANNEL, BOT_FILES_READ_CHANNEL, BOT_FILES_READ_IMAGE_CHANNEL, BOT_FILES_REVEAL_CHANNEL,
    BotFileHandlerPort, register_bot_file_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_json::json;
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

/// Real 1x1 PNG binary fixture (contains NUL and non-UTF-8 bytes).
const ONE_PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49,
    0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D,
    0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];
const ZIP_BYTES: &[u8] = &[0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0xff, 0x00, 0x08, 0x00];

struct LocalPort {
    home: PathBuf,
    revealed: Arc<Mutex<Vec<PathBuf>>>,
}

#[async_trait]
impl BotFileHandlerPort for LocalPort {
    async fn home_path(&self, bot_id: &str) -> IpcResult<PathBuf> {
        if bot_id != "bot:1" {
            return Err("This bot is no longer available.".to_owned());
        }
        Ok(self.home.clone())
    }

    async fn reveal(&self, file: &Path) -> IpcResult<()> {
        self.revealed.lock().unwrap().push(file.to_owned());
        Ok(())
    }
}

/// ts: bots:files lists, reads text/images, and reveals files in the Bot's own folder only
#[tokio::test]
async fn bot_files_lists_reads_and_reveals_in_bots_own_folder_only() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    fs::create_dir_all(home.join("lists")).unwrap();
    fs::create_dir_all(home.join("media")).unwrap();
    fs::create_dir_all(home.join("archives")).unwrap();
    fs::write(home.join("lists/groceries.md"), "eggs\nmilk\n").unwrap();
    fs::write(home.join("media/shot-1.png"), ONE_PIXEL_PNG).unwrap();
    fs::write(home.join("media/fake.png"), "not really a png\n").unwrap();
    fs::write(home.join("archives/bundle.zip"), ZIP_BYTES).unwrap();
    fs::write(root.join("secret.txt"), "outside the Bot folder").unwrap();
    fs::write(root.join("secret.png"), ONE_PIXEL_PNG).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("secret.png"), home.join("media/escape.png")).unwrap();

    let revealed = Arc::new(Mutex::new(Vec::new()));
    let mut registry = BotHandlerRegistry::new();
    register_bot_file_handlers(&mut registry, Arc::new(LocalPort { home: home.clone(), revealed: revealed.clone() }));

    let index = registry.invoke_live(BOT_FILES_LIST_CHANNEL, json!("bot:1")).await.unwrap();
    let entries = index.get("entries").unwrap().as_array().unwrap();
    assert!(entries.iter().any(|e| e.get("path").and_then(aiden_json::Value::as_str) == Some("lists/groceries.md")
        && e.get("kind").and_then(aiden_json::Value::as_str) == Some("file")));
    assert!(entries.iter().any(|e| e.get("path").and_then(aiden_json::Value::as_str) == Some("media/shot-1.png")
        && e.get("kind").and_then(aiden_json::Value::as_str) == Some("file")));
    assert!(!entries.iter().any(|e| e.get("path").unwrap().as_str().unwrap().contains("secret")));

    let doc = registry.invoke_live(BOT_FILES_READ_CHANNEL, json!(["bot:1", "lists/groceries.md"])).await.unwrap();
    assert_eq!(doc.get("path").unwrap(), &json!("lists/groceries.md"));
    assert_eq!(doc.get("content").unwrap(), &json!("eggs\nmilk\n"));

    let err = registry.invoke_live(BOT_FILES_READ_CHANNEL, json!(["bot:1", "media/shot-1.png"])).await.unwrap_err();
    assert!(err.contains("is binary"), "unexpected: {err}");

    let img = registry.invoke_live(BOT_FILES_READ_IMAGE_CHANNEL, json!(["bot:1", "media/shot-1.png"])).await.unwrap();
    assert_eq!(img.get("path").unwrap(), &json!("media/shot-1.png"));
    assert_eq!(img.get("mimeType").unwrap(), &json!("image/png"));
    assert_eq!(img.get("size").unwrap(), &json!(ONE_PIXEL_PNG.len()));
    let img_bytes: Vec<u8> =
        img.get("data").unwrap().as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as u8).collect();
    assert_eq!(img_bytes, ONE_PIXEL_PNG);

    assert!(
        registry
            .invoke_live(BOT_FILES_READ_IMAGE_CHANNEL, json!(["bot:1", "media/fake.png"]))
            .await
            .unwrap_err()
            .contains("not a supported image")
    );
    assert!(
        registry
            .invoke_live(BOT_FILES_READ_IMAGE_CHANNEL, json!(["bot:1", "archives/bundle.zip"]))
            .await
            .unwrap_err()
            .contains("not a supported image")
    );
    assert!(registry.invoke_live(BOT_FILES_READ_IMAGE_CHANNEL, json!(["bot:1", "../secret.png"])).await.is_err());
    #[cfg(unix)]
    assert!(registry.invoke_live(BOT_FILES_READ_IMAGE_CHANNEL, json!(["bot:1", "media/escape.png"])).await.is_err());

    registry.invoke_live(BOT_FILES_REVEAL_CHANNEL, json!(["bot:1", "media/shot-1.png"])).await.unwrap();
    registry.invoke_live(BOT_FILES_REVEAL_CHANNEL, json!(["bot:1", "archives/bundle.zip"])).await.unwrap();
    assert_eq!(
        *revealed.lock().unwrap(),
        vec![
            fs::canonicalize(home.join("media/shot-1.png")).unwrap(),
            fs::canonicalize(home.join("archives/bundle.zip")).unwrap()
        ]
    );
    assert!(registry.invoke_live(BOT_FILES_REVEAL_CHANNEL, json!(["bot:1", "../secret.txt"])).await.is_err());
    #[cfg(unix)]
    assert!(registry.invoke_live(BOT_FILES_REVEAL_CHANNEL, json!(["bot:1", "media/escape.png"])).await.is_err());
    assert!(
        registry
            .invoke_live(BOT_FILES_REVEAL_CHANNEL, json!(["bot:1", "lists"]))
            .await
            .unwrap_err()
            .contains("not a file")
    );

    assert!(registry.invoke_live(BOT_FILES_READ_CHANNEL, json!(["bot:1", "../secret.txt"])).await.is_err());
    assert!(
        registry
            .invoke_live(BOT_FILES_LIST_CHANNEL, json!("bot:gone"))
            .await
            .unwrap_err()
            .contains("no longer available")
    );
    assert!(
        registry.invoke_live(BOT_FILES_LIST_CHANNEL, json!("../bot")).await.unwrap_err().contains("Invalid bot id")
    );
    assert!(
        registry
            .invoke_live(BOT_FILES_READ_CHANNEL, json!(["bot:1", ""]))
            .await
            .unwrap_err()
            .contains("Invalid file path")
    );
}

/// rust-only: a folder that links to itself is listed as a link and never walked.
#[cfg(unix)]
#[tokio::test]
async fn a_linked_folder_is_listed_without_being_followed() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(home.join("notes")).unwrap();
    std::os::unix::fs::symlink(&home, home.join("notes/loop")).unwrap();
    let mut registry = BotHandlerRegistry::new();
    register_bot_file_handlers(&mut registry, Arc::new(LocalPort { home, revealed: Arc::default() }));
    let index = registry.invoke_live(BOT_FILES_LIST_CHANNEL, json!("bot:1")).await.unwrap();
    let text = |row: &aiden_json::Value, key: &str| row.get(key).and_then(|v| v.as_str()).unwrap().to_owned();
    let entries = index.get("entries").unwrap().as_array().unwrap();
    let rows: Vec<_> = entries.iter().map(|row| (text(row, "path"), text(row, "kind"))).collect();
    assert_eq!(
        rows,
        vec![("notes".to_owned(), "directory".to_owned()), ("notes/loop".to_owned(), "symlink".to_owned())]
    );
}
