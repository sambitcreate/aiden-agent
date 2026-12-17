//! port-of: main/handlers/bots-platform-contract.test.ts

use aiden_bot_handlers::bot_lazy_groups::{
    BOT_BUBBLE_CHANNELS, BOT_CHANNELS, BOT_COMPUTER_CHANNELS, BOT_ROUTINE_CHANNELS, BOT_STARTUP_FAILURE_MESSAGE,
    BotPlatformCapabilities, BotStartupOutcome, collect_bot_surface_channels, start_bot_application,
};
use aiden_bot_handlers::ipc::RendererDocumentOwner;
use aiden_bot_handlers::mount::BotHandlers;
use aiden_json::json;
use pretty_assertions::assert_eq;

/// ts: Bot IPC registration is narrowed by the main-owned host policy
#[test]
fn bot_ipc_registration_is_narrowed_by_main_owned_host_policy() {
    assert_eq!(collect_bot_surface_channels(BotPlatformCapabilities::for_host("win32", "x64")), Vec::<&str>::new());

    let mut linux_expected = Vec::new();
    linux_expected.extend_from_slice(BOT_ROUTINE_CHANNELS);
    linux_expected.extend_from_slice(BOT_CHANNELS);
    linux_expected.extend_from_slice(BOT_BUBBLE_CHANNELS);
    assert_eq!(collect_bot_surface_channels(BotPlatformCapabilities::for_host("linux", "x64")), linux_expected);

    let mut darwin_expected = linux_expected;
    darwin_expected.extend_from_slice(BOT_COMPUTER_CHANNELS);
    assert_eq!(collect_bot_surface_channels(BotPlatformCapabilities::for_host("darwin", "arm64")), darwin_expected);
}

/// rust-only: the desktop mount reports what it still owes instead of hiding it behind a channel list.
#[test]
fn an_empty_mount_reports_every_channel_the_platform_offers_as_unregistered() {
    for (platform, arch) in [("win32", "x64"), ("linux", "x64"), ("darwin", "arm64")] {
        let capabilities = BotPlatformCapabilities::for_host(platform, arch);
        let handlers = BotHandlers::builder(capabilities).build();
        assert_eq!(handlers.unregistered_channels(), collect_bot_surface_channels(capabilities));
    }
}

/// rust-only: a host without Bots refuses their channels. The TS case `ordinary chat paths cannot
/// activate Bot services on unsupported hosts` is about copying, deleting and sending in an ordinary
/// chat, which live in the desktop app; it stays excluded in the ledger until that code checks it.
#[tokio::test]
async fn a_host_without_bots_refuses_their_channels_and_their_storage() {
    let capabilities = BotPlatformCapabilities::for_host("win32", "x64");
    let handlers = BotHandlers::builder(capabilities).build();
    assert!(handlers.lazy_groups().is_empty());
    let error = handlers
        .invoke("bots:getCanonicalPhoto", RendererDocumentOwner::always_live(), json!("bot-1"))
        .await
        .unwrap_err();
    assert_eq!(error, "Bot chats are not available on this platform.");

    // Linux supports Bots but not Bot computers; a Bot computer channel is narrowed away there too.
    let linux = BotHandlers::builder(BotPlatformCapabilities::for_host("linux", "x64")).build();
    let error = linux.invoke("botComputers:status", RendererDocumentOwner::always_live(), json!({})).await.unwrap_err();
    assert_eq!(error, "Bot chats are not available on this platform.");

    // `start_bot_application` also refuses Bot storage initialization when the host has no Bots.
    let touched = std::sync::atomic::AtomicBool::new(false);
    let outcome = start_bot_application(
        false,
        || async { Ok(()) },
        || {
            touched.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
        |_, _| touched.store(true, std::sync::atomic::Ordering::SeqCst),
    )
    .await;
    assert_eq!(outcome, BotStartupOutcome::Unsupported);
    assert!(!touched.load(std::sync::atomic::Ordering::SeqCst));
}

/// ts: Bot keyring initialization failure leaves ordinary application startup available
#[tokio::test]
async fn bot_keyring_init_failure_leaves_ordinary_startup_available() {
    let mut logged = Vec::new();
    let mut focus_tracked = false;
    let outcome = start_bot_application(
        true,
        || async { Err("keyring locked".to_owned()) },
        || {
            focus_tracked = true;
            Ok(())
        },
        |msg, _err| logged.push(msg.to_owned()),
    )
    .await;
    assert_eq!(outcome, BotStartupOutcome::Failed);
    assert_eq!(logged, vec![BOT_STARTUP_FAILURE_MESSAGE.to_owned()]);
    assert!(focus_tracked);

    let started =
        start_bot_application(true, || async { Ok(()) }, || Ok(()), |msg, _err| logged.push(msg.to_owned())).await;
    assert_eq!(started, BotStartupOutcome::Started);
    assert_eq!(logged.len(), 1);
}

/// ts: hosts without Bots never initialize Bot storage at startup
#[tokio::test]
async fn hosts_without_bots_never_initialize_bot_storage_at_startup() {
    let touched = std::sync::atomic::AtomicBool::new(false);
    let outcome = start_bot_application(
        false,
        || async { Ok(()) },
        || {
            touched.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
        |_msg, _err| touched.store(true, std::sync::atomic::Ordering::SeqCst),
    )
    .await;
    assert_eq!(outcome, BotStartupOutcome::Unsupported);
    assert!(!touched.load(std::sync::atomic::Ordering::SeqCst));
}
