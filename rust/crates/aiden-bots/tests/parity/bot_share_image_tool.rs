//! port-of: main/services/bot-share-image-tool.test.ts

use std::fs;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiden_bots::managed_workspace::BotManagedWorkspaceIncarnation;
use aiden_bots::share_image_tool::{BotShareImageFn, BotShareImageToolOptions, bot_share_image_tool};
use aiden_json::json;
use aiden_tools::seam::{ToolCall, ToolError, ToolResult, ToolSpec};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tempfile::tempdir;

fn sample_png() -> Vec<u8> {
    BASE64
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==")
        .unwrap()
}

fn home_tool(home: &std::path::Path, share: BotShareImageFn) -> ToolSpec {
    let meta = fs::metadata(home).unwrap();
    bot_share_image_tool(BotShareImageToolOptions {
        workspace_root: home.to_owned(),
        expected_workspace_identity: Some(BotManagedWorkspaceIncarnation {
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
        }),
        share,
    })
}

fn run(tool: &ToolSpec, path: &str) -> Result<ToolResult, ToolError> {
    tool.call(&ToolCall::new("call-1", json!({ "path": path })), None)
}

/// ts: Bot share_image is pinned to the exact managed home
#[test]
fn bot_share_image_is_pinned_to_the_exact_managed_home() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let outside = dir.path().join("outside");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&outside).unwrap();
    let png = sample_png();
    fs::write(home.join("inside.png"), &png).unwrap();
    fs::write(outside.join("outside.png"), &png).unwrap();

    let shares = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&shares);
    let tool = home_tool(
        &home,
        Arc::new(move |image, call| {
            assert_eq!((image.name.as_str(), image.mime_type, call), ("inside.png", "image/png", "call-1"));
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );

    let shared = run(&tool, "inside.png").unwrap();
    assert_eq!(
        shared.first_text(),
        Some(format!(r#"{{"shared":true,"name":"inside.png","size":{}}}"#, png.len()).as_str())
    );
    assert_eq!(shares.load(Ordering::SeqCst), 1);

    let err1 = run(&tool, &outside.join("outside.png").to_string_lossy()).unwrap_err();
    assert!(err1.to_string().contains("must come from this Bot's folder"));

    symlink(outside.join("outside.png"), home.join("linked.png")).unwrap();
    let err2 = run(&tool, "linked.png").unwrap_err();
    assert!(err2.to_string().contains("must come from this Bot's folder"));
    assert_eq!(shares.load(Ordering::SeqCst), 1);
}

/// ts: Bot share_image rejects a managed-home replacement
#[test]
fn bot_share_image_rejects_a_managed_home_replacement() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir(&home).unwrap();
    let tool = home_tool(&home, Arc::new(|_, _| panic!("replacement image must not be shared")));

    fs::rename(&home, dir.path().join("previous")).unwrap();
    fs::create_dir(&home).unwrap();
    fs::write(home.join("replacement.png"), sample_png()).unwrap();
    let err = run(&tool, "replacement.png").unwrap_err();
    assert!(err.to_string().contains("authorized image folder changed"));
}

/// Rust-only: a Bot can share only a complete PNG or JPEG of at most 8 MB, never any other file it can read
#[test]
fn only_complete_images_within_the_size_limit_are_shared() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir(&home).unwrap();
    let png = sample_png();
    fs::write(home.join("notes.png"), "a secret note").unwrap();
    fs::write(home.join("cut.png"), &png[..png.len() - 4]).unwrap();
    let mut huge = png.clone();
    huge.resize(8 * 1024 * 1024 + 1, 0);
    fs::write(home.join("huge.png"), huge).unwrap();
    let tool = home_tool(&home, Arc::new(|_, _| panic!("nothing here may be shared")));

    assert!(run(&tool, "notes.png").unwrap_err().message.contains("Only complete PNG and JPEG"));
    assert!(run(&tool, "cut.png").unwrap_err().message.contains("Only complete PNG and JPEG"));
    assert!(run(&tool, "huge.png").unwrap_err().message.contains("no larger than 8 MB"));
    assert!(run(&tool, "missing.png").is_err());
    assert!(run(&tool, "  ").unwrap_err().message.contains("image path is required"));
}
