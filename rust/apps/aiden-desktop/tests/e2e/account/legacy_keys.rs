//! Rust-only: API keys that a version before Pi's credential store kept, through the whole app
//! (`main/services/legacy-pi-credential-migration.ts`). The keyring is the in-memory one, and one
//! loopback fake answers for every hosted provider.

use aiden_e2e::{AppHarness, Options};
use aiden_json::json;

use crate::account_sign_in::{choose, launch, message, store, stored, to};

/// What the profile of an old version holds for `id`, in this app's own stores.
fn keep_old_key(app: &AppHarness, id: &str, key: &str) {
    app.state().services.provider_services.key_store.set_key(id, key).expect("an old key");
}

fn old_key(app: &AppHarness, id: &str) -> Option<String> {
    app.state().services.provider_services.key_store.get_key(id).map(|key| key.to_string())
}

fn connected(app: &AppHarness, id: &str) -> bool {
    app.state().providers.list.iter().any(|provider| provider.id == id && provider.has_key)
}

fn api_key(app: &AppHarness, id: &str) -> Option<String> {
    Some(stored(app, id)?.get("key")?.as_str()?.to_owned())
}

#[test]
fn old_keys_move_at_launch_answer_chats_and_never_replace_or_revive_a_key() {
    let (mut app, hosted) = launch(Options::default().with_workspace("Aiden E2E workspace"), |request| {
        request.path.starts_with("/api.anthropic.com/v1/messages").then(|| message("Hello from Claude."))
    });
    app.finish_lm_studio_onboarding();
    store(&mut app, "google", json!({ "type": "api_key", "key": "sk-google-new" }));
    keep_old_key(&app, "google", "sk-google-old");
    keep_old_key(&app, "anthropic", " sk-ant-old ");
    keep_old_key(&app, "moonshot", "sk-moonshot-old");

    let mut app = app.relaunch();
    app.wait_until("the providers with an old key", |a| connected(a, "anthropic") && connected(a, "moonshotai"));
    assert_eq!(api_key(&app, "anthropic").as_deref(), Some("sk-ant-old"));
    assert_eq!(api_key(&app, "moonshotai").as_deref(), Some("sk-moonshot-old"));
    assert_eq!((old_key(&app, "anthropic"), old_key(&app, "moonshot")), (None, None), "moved, not copied");
    assert_eq!(api_key(&app, "google").as_deref(), Some("sk-google-new"), "a key in the new store wins");

    choose(&mut app, "anthropic", "claude-haiku-5-5");
    app.send("Hi");
    app.wait_for_reply("Hello from Claude.");
    let sent = to(&hosted, "/api.anthropic.com/v1/messages");
    assert_eq!(sent[0].header("x-api-key"), Some("sk-ant-old"));

    // Signed out is signed out, also with a copy that an earlier version left behind.
    keep_old_key(&app, "anthropic", "sk-ant-old");
    let (services, config) = (app.state().services.provider_services.clone(), app.state().services.config.clone());
    aiden_desktop::providers::sign_out::sign_out(&services, &config, None, "anthropic").expect("signed out");
    drop((services, config));
    keep_old_key(&app, "deepseek", "sk-deepseek-old");
    let mut app = app.relaunch();
    app.wait_until("the other old key", |a| connected(a, "deepseek"));
    assert!(!connected(&app, "anthropic") && stored(&app, "anthropic").is_none());
}

#[test]
fn an_old_key_that_could_not_be_moved_at_launch_is_kept_and_moved_later() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();
    keep_old_key(&app, "openai", "sk-old");
    let mut app = app.relaunch_with(|profile| {
        std::fs::write(profile.paths.user_data.join(aiden_secrets::pi_store::FILE), "{ damaged").expect("damaged");
    });
    app.wait_until("the first run ends", |a| a.state().services.provider_services.legacy_keys.is_idle());
    assert!(!connected(&app, "openai"));
    assert_eq!(old_key(&app, "openai").as_deref(), Some("sk-old"), "never lost");

    std::fs::remove_file(app.paths().user_data.join(aiden_secrets::pi_store::FILE)).expect("repaired");
    app.h.update(|s, _| s.reload_providers());
    app.wait_until("OpenAI", |a| connected(a, "openai"));
    assert_eq!((api_key(&app, "openai").as_deref(), old_key(&app, "openai")), (Some("sk-old"), None));
}
