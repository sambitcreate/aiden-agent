//! port-of: main/services/bot-share-image-tool.test.ts

use std::fs;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aiden_bots::managed_workspace::BotManagedWorkspaceIncarnation;
use aiden_bots::share_image_tool::{BotShareImageToolOptions, bot_share_image_tool};
use aiden_core::{Clock as _, SystemClock};
use aiden_json::json;
use aiden_tools::foreground::{FOREGROUND_STALLED, ForegroundReadOperations, ReadScope};
use aiden_tools::seam::{ToolCall, ToolError, ToolResult, ToolSpec};
use aiden_tools::share_image::ShareImageFn;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tempfile::tempdir;

fn sample_png() -> Vec<u8> {
    BASE64
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==")
        .unwrap()
}

fn home_tool(home: &std::path::Path, share: ShareImageFn) -> ToolSpec {
    home_tool_with(home, share, ReadScope::default())
}

fn home_tool_with(home: &std::path::Path, share: ShareImageFn, reads: ReadScope) -> ToolSpec {
    let meta = fs::metadata(home).unwrap();
    bot_share_image_tool(BotShareImageToolOptions {
        workspace_root: home.to_owned(),
        expected_workspace_identity: Some(BotManagedWorkspaceIncarnation {
            device: meta.dev().to_string(),
            inode: meta.ino().to_string(),
        }),
        share,
        reads,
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

/// Rust-only: v0.75 (#1171), a picture that does not open ends with a message, holds up only its own
/// Bot, and is never shared late
#[test]
fn a_picture_that_never_opens_ends_with_a_message_and_holds_up_only_its_own_bot() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("inside.png"), sample_png()).unwrap();
    let pool = ForegroundReadOperations::new(4);
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = {
        let gate = Arc::clone(&gate);
        move || drop(gate.1.wait_while(gate.0.lock().unwrap(), |open| !*open).unwrap())
    };
    let scope = |bot: &str| ReadScope { pool: Some(pool.clone()), ..ReadScope::owned_by(bot) };
    let stuck =
        ReadScope { timeout: Some(Duration::from_secs(1)), before_read: Some(Arc::new(held)), ..scope("bot:a") };
    let never: ShareImageFn = Arc::new(|_, _| panic!("a picture that came too late must not be shared"));
    let error = run(&home_tool_with(&home, never.clone(), stuck), "inside.png").unwrap_err();
    assert_eq!(error.message, "Timed out reading image after 1 seconds; the file did not open in time.");
    let again = run(&home_tool_with(&home, never, scope("bot:a")), "inside.png").unwrap_err();
    assert_eq!(again.message, FOREGROUND_STALLED);

    let shares = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&shares);
    let share: ShareImageFn = Arc::new(move |_, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    run(&home_tool_with(&home, share.clone(), scope("bot:b")), "inside.png").unwrap();
    assert_eq!(shares.load(Ordering::SeqCst), 1);

    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    let clock = SystemClock::new();
    let end = clock.monotonic() + Duration::from_secs(20);
    while pool.active() > 0 {
        assert!(clock.monotonic() < end, "the stuck read ends");
        std::thread::yield_now();
    }
    run(&home_tool_with(&home, share, scope("bot:a")), "inside.png").unwrap();
    assert_eq!(shares.load(Ordering::SeqCst), 2);
}
