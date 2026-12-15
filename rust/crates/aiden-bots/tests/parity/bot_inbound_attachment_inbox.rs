//! port-of: main/services/bot-inbound-attachment-inbox.test.ts

use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_bots::inbound_attachment_inbox::{
    BotInboxHomeLease, BotInboxWriterRuntimePaths, BotInboxWriterTestControl, MAX_TELEGRAM_DOWNLOAD_BYTES,
    resolve_bot_inbox_writer_binary, write_bot_inbound_attachment,
};
use tempfile::tempdir;

fn make_lease_data(home: &Path) -> (String, String) {
    let meta = fs::metadata(home).unwrap();
    (meta.dev().to_string(), meta.ino().to_string())
}

fn revalidate_home(home: &Path, expected_dev: &str, expected_ino: &str) -> Result<(), String> {
    let canonical = fs::canonicalize(home).map_err(|e| e.to_string())?;
    let current = fs::metadata(home).map_err(|e| e.to_string())?;
    if canonical != home || current.dev().to_string() != expected_dev || current.ino().to_string() != expected_ino {
        return Err("managed home changed".to_owned());
    }
    Ok(())
}

/// ts: resolves the Bot inbox writer in development and packaged layouts
#[test]
fn resolves_the_bot_inbox_writer_in_development_and_packaged_layouts() {
    assert_eq!(
        resolve_bot_inbox_writer_binary(&BotInboxWriterRuntimePaths {
            default_app: true,
            resources_path: None,
            cwd: "/repo".to_owned(),
        }),
        PathBuf::from("/repo/build/native/aiden-bot-inbox-writer")
    );
    assert_eq!(
        resolve_bot_inbox_writer_binary(&BotInboxWriterRuntimePaths {
            default_app: false,
            resources_path: Some("/Applications/Aiden Agent.app/Contents/Resources".to_owned()),
            cwd: "/ignored".to_owned(),
        }),
        PathBuf::from("/Applications/Aiden Agent.app/Contents/Helpers/aiden-bot-inbox-writer")
    );
}

/// ts: Bot inbox stores binary bytes through the descriptor-relative native helper
#[test]
fn bot_inbox_stores_binary_bytes_through_the_descriptor_relative_native_helper() {
    let dir = tempdir().unwrap();
    let home = fs::canonicalize(dir.path()).unwrap();
    let (dev, ino) = make_lease_data(&home);
    let bytes = vec![0u8, 255, 10, 13, 0, 42];
    let reval = || revalidate_home(&home, &dev, &ino);
    let lease = BotInboxHomeLease { home_path: &home, device: &dev, inode: &ino, revalidate_before_effect: &reval };
    let dest = write_bot_inbound_attachment(&lease, "default", "fixed-file.bin", &bytes, None, None).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), bytes);
    assert_eq!(fs::metadata(&dest).unwrap().mode() & 0o777, 0o600);
}

/// ts: swap-and-restore after the final inbox pin cannot create anything outside
#[test]
fn swap_and_restore_after_the_final_inbox_pin_cannot_create_anything_outside() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let outside = dir.path().join("outside");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&outside).unwrap();
    let canonical_home = fs::canonicalize(&home).unwrap();
    let parked = canonical_home.join(".aiden-pinned");
    let (dev, ino) = make_lease_data(&canonical_home);
    let reval = || revalidate_home(&canonical_home, &dev, &ino);
    let lease =
        BotInboxHomeLease { home_path: &canonical_home, device: &dev, inode: &ino, revalidate_before_effect: &reval };
    let (pinned, parked_to, target) = (canonical_home.clone(), parked.clone(), outside.clone());
    let after_pin = move || {
        fs::rename(pinned.join(".aiden"), &parked_to).map_err(|e| e.to_string())?;
        symlink(&target, pinned.join(".aiden")).map_err(|e| e.to_string())?;
        Ok(())
    };
    let restored = canonical_home.clone();
    let before_exit = move || {
        fs::remove_file(restored.join(".aiden")).map_err(|e| e.to_string())?;
        fs::rename(&parked, restored.join(".aiden")).map_err(|e| e.to_string())?;
        Ok(())
    };
    let ctrl = BotInboxWriterTestControl {
        binary: None,
        after_inbox_pinned: Arc::new(after_pin),
        before_exit: Arc::new(before_exit),
    };
    let dest =
        write_bot_inbound_attachment(&lease, "default", "must-not-escape.bin", &[0, 1, 2, 255], None, Some(&ctrl))
            .unwrap();
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert_eq!(fs::read(&dest).unwrap(), vec![0, 1, 2, 255]);
}

/// ts: a pre-existing symlinked inbox parent fails closed without outside creation
#[test]
fn a_pre_existing_symlinked_inbox_parent_fails_closed_without_outside_creation() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    let outside = dir.path().join("outside");
    fs::create_dir(&home).unwrap();
    fs::create_dir(&outside).unwrap();
    let canonical_home = fs::canonicalize(&home).unwrap();
    symlink(&outside, canonical_home.join(".aiden")).unwrap();
    let (dev, ino) = make_lease_data(&canonical_home);
    let reval = || revalidate_home(&canonical_home, &dev, &ino);
    let lease =
        BotInboxHomeLease { home_path: &canonical_home, device: &dev, inode: &ino, revalidate_before_effect: &reval };
    let err = write_bot_inbound_attachment(&lease, "default", "must-not-exist.bin", b"secret", None, None).unwrap_err();
    assert!(err.contains("Bot inbox write failed"));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

/// ts: rejects unsafe components and bytes above Telegram's existing ceiling
#[test]
fn rejects_unsafe_components_and_bytes_above_telegrams_existing_ceiling() {
    let ok = || Ok(());
    let lease = BotInboxHomeLease {
        home_path: Path::new("/private/aiden/home"),
        device: "1",
        inode: "2",
        revalidate_before_effect: &ok,
    };
    let err1 = write_bot_inbound_attachment(&lease, "../outside", "file.bin", &[], None, None).unwrap_err();
    assert!(err1.contains("unsafe path component"));

    let oversized = vec![0u8; MAX_TELEGRAM_DOWNLOAD_BYTES + 1];
    let err2 = write_bot_inbound_attachment(&lease, "default", "file.bin", &oversized, None, None).unwrap_err();
    assert!(err2.contains("cannot be stored safely"));
}

/// ts: a Bot inbox write stalled on its volume is killed at the deadline
#[test]
fn a_bot_inbox_write_stalled_on_its_volume_is_killed_at_the_deadline() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir(&home).unwrap();
    let canonical_home = fs::canonicalize(&home).unwrap();
    let pid_file = dir.path().join("helper.pid");
    let stalled_helper = dir.path().join("stalled-writer");
    fs::write(&stalled_helper, format!("#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 60\n", pid_file.display())).unwrap();
    fs::set_permissions(&stalled_helper, fs::Permissions::from_mode(0o700)).unwrap();

    let (dev, ino) = make_lease_data(&canonical_home);
    let reval = || revalidate_home(&canonical_home, &dev, &ino);
    let lease =
        BotInboxHomeLease { home_path: &canonical_home, device: &dev, inode: &ino, revalidate_before_effect: &reval };
    let ctrl = BotInboxWriterTestControl {
        binary: Some(&stalled_helper),
        after_inbox_pinned: Arc::new(|| Ok(())),
        before_exit: Arc::new(|| Ok(())),
    };

    let started = aiden_core::Clock::now_ms(&aiden_core::SystemClock::new());
    let err =
        write_bot_inbound_attachment(&lease, "default", "stalled.bin", &[1, 2, 3], Some(300), Some(&ctrl)).unwrap_err();
    assert!(err.contains("could not be stored safely"));
    assert!(
        aiden_core::Clock::now_ms(&aiden_core::SystemClock::new()) - started < 5_000,
        "ingest is not held by stalled helper"
    );
    let pid = fs::read_to_string(&pid_file).unwrap();
    let alive = std::process::Command::new("/bin/kill").args(["-0", pid.trim()]).output().unwrap().status;
    assert!(!alive.success(), "the stalled helper was killed");
}

/// Rust-only: the built-in writer also lets go of a stalled write, and one that completes later leaves no file
#[test]
fn a_write_abandoned_at_the_deadline_leaves_no_file() {
    let dir = tempdir().unwrap();
    let home = fs::canonicalize(dir.path()).unwrap();
    let (dev, ino) = make_lease_data(&home);
    let reval = || revalidate_home(&home, &dev, &ino);
    let lease = BotInboxHomeLease { home_path: &home, device: &dev, inode: &ino, revalidate_before_effect: &reval };
    let (release, released) = mpsc::channel::<()>();
    let (ended, end) = mpsc::channel::<()>();
    let (released, ended) = (std::sync::Mutex::new(released), std::sync::Mutex::new(Some(ended)));
    let ctrl = BotInboxWriterTestControl {
        binary: None,
        after_inbox_pinned: Arc::new(|| Ok(())),
        // Stands in for a sync that hangs on its volume. Dropping `ended` last tells the test it ran.
        before_exit: Arc::new(move || {
            let _ended = ended.lock().unwrap().take();
            released.lock().unwrap().recv().map_err(|error| error.to_string())
        }),
    };
    let error = write_bot_inbound_attachment(&lease, "default", "late.bin", &[1], Some(100), Some(&ctrl)).unwrap_err();
    assert!(error.contains("could not be stored safely"));
    release.send(()).unwrap();
    assert!(end.recv_timeout(Duration::from_secs(5)).is_err());
    let stored = home.join(".aiden/telegram-inbox/default/late.bin");
    for _ in 0..200 {
        if !stored.exists() {
            break;
        }
        std::thread::park_timeout(Duration::from_millis(10));
    }
    assert!(!stored.exists());
}

/// Rust-only: an inbox folder owned by this person is made private, and an existing file is never replaced
#[test]
fn the_inbox_is_private_and_never_overwrites() {
    let dir = tempdir().unwrap();
    let home = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir(home.join(".aiden")).unwrap();
    fs::set_permissions(home.join(".aiden"), fs::Permissions::from_mode(0o755)).unwrap();
    let (dev, ino) = make_lease_data(&home);
    let reval = || revalidate_home(&home, &dev, &ino);
    let lease = BotInboxHomeLease { home_path: &home, device: &dev, inode: &ino, revalidate_before_effect: &reval };
    let write = |bytes: &[u8]| write_bot_inbound_attachment(&lease, "default", "file.bin", bytes, None, None);
    let stored = write(b"first").unwrap();
    assert_eq!(fs::metadata(home.join(".aiden")).unwrap().mode() & 0o777, 0o700);
    assert!(write(b"second").unwrap_err().contains("Bot inbox write failed"));
    assert_eq!(fs::read(stored).unwrap(), b"first");
}
