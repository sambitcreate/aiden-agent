//! port-of: renderer/lib/codex-provider-cache.test.ts

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_provider_prefs::types::Provider;
use aiden_providers::provider_cache::{ProviderCache, ProviderStatusChanged, subscribe_codex_provider_state};

fn snapshot(configured: bool) -> Value {
    json!({
        "id": "openai-codex", "name": "OpenAI Codex", "authName": "ChatGPT",
        "configured": configured, "needsAttention": false, "models": [],
    })
}

fn anthropic() -> Provider {
    Provider {
        id: "anthropic".into(),
        kind: "openai".into(),
        label: "Anthropic".into(),
        needs_key: true,
        is_builtin: Some(true),
        has_key: true,
        can_logout: Some(true),
        ..Provider::default()
    }
}

fn first(cache: &ProviderCache) -> Provider {
    cache.providers.get().unwrap().remove(0)
}

/// ts: logout keeps its returned snapshot authoritative over a stale status request
#[test]
fn logout_wins_over_a_stale_status_request() {
    let cache = ProviderCache::default();
    let stale = cache.codex_status.begin();
    cache.providers.set(vec![Provider {
        id: "openai-codex".into(),
        kind: "openai".into(),
        label: "ChatGPT".into(),
        base_url: "https://example.invalid".into(),
        needs_key: true,
        has_key: true,
        ..Provider::default()
    }]);

    let logged_out = snapshot(false);
    assert_eq!(cache.logout_codex(|_| Ok(logged_out.clone())).unwrap(), logged_out);
    assert!(!cache.codex_status.finish(stale, snapshot(true)));

    assert_eq!(cache.codex_status.get(), Some(logged_out));
    assert!(!first(&cache).has_key);
}

/// ts: terminal refresh replaces a data-less pending status read
#[test]
fn terminal_refresh_replaces_a_pending_status_read() {
    let cache = ProviderCache::default();
    let pending = Arc::new(Mutex::new(Vec::new()));
    let reads = pending.clone();
    cache.codex_status.observe(Arc::new(move |ticket| reads.lock().unwrap().push(ticket)));
    assert_eq!(pending.lock().unwrap().len(), 1);

    cache.refresh_codex();
    let tickets = pending.lock().unwrap().clone();
    assert_eq!(tickets.len(), 2);
    cache.codex_status.finish(tickets[0], snapshot(false));
    assert_eq!(cache.codex_status.get(), None);
    cache.codex_status.finish(tickets[1], snapshot(true));
    assert_eq!(cache.codex_status.get(), Some(snapshot(true)));
}

/// ts: builtin provider logout uses the authoritative post-delete status without Codex state
#[test]
fn builtin_logout_uses_the_status_after_deletion() {
    let cache = ProviderCache::default();
    cache.providers.set(vec![anthropic()]);
    let mut calls = Vec::new();
    let remaining = cache.logout_builtin("anthropic", |provider_id| {
        calls.push(provider_id.to_owned());
        Ok(json!({ "id": "anthropic", "hasKey": true, "canLogout": false }))
    });
    assert_eq!(calls, ["anthropic"]);
    assert_eq!(remaining, Ok(Some(true)));
    assert!(first(&cache).has_key);
    assert_eq!(first(&cache).can_logout, Some(false));
    assert_eq!(cache.codex_status.get(), None);
}

/// ts: committed logout clears removal authority when ambient auth status cannot refresh
#[test]
fn committed_logout_clears_removal_authority_without_a_status() {
    let cache = ProviderCache::default();
    cache.providers.set(vec![anthropic()]);
    let remaining =
        cache.logout_builtin("anthropic", |_| Ok(json!({ "id": "anthropic", "hasKey": null, "canLogout": false })));
    assert_eq!(remaining, Ok(None));
    assert!(first(&cache).has_key);
    assert_eq!(first(&cache).can_logout, Some(false));
}

/// ts: builtin logout wins over a provider list request started before deletion
#[test]
fn builtin_logout_wins_over_an_older_list_request() {
    let cache = ProviderCache::default();
    cache.providers.set(vec![anthropic()]);
    let before = cache.providers.begin();
    let mut during = None;
    cache
        .logout_builtin("anthropic", |_| {
            during = Some(cache.providers.begin());
            Ok(json!({ "id": "anthropic", "hasKey": false, "canLogout": false }))
        })
        .unwrap();
    assert!(!cache.providers.finish(before, vec![anthropic()]));
    assert!(!cache.providers.finish(during.unwrap(), vec![anthropic()]));
    assert!(!first(&cache).has_key);
    assert_eq!(first(&cache).can_logout, Some(false));
}

/// ts: main-originated Codex health changes reconcile status and provider caches
#[test]
fn codex_health_changes_reconcile_both_caches() {
    let cache = Arc::new(ProviderCache::default());
    let reads = Arc::new(AtomicUsize::new(0));
    for add in [1, 10] {
        let reads = reads.clone();
        let read = Arc::new(move |_| {
            reads.fetch_add(add, Ordering::SeqCst);
        });
        if add == 1 { cache.codex_status.observe(read) } else { cache.providers.observe(read) }
    }
    reads.store(0, Ordering::SeqCst);

    let unsubscribed = Arc::new(AtomicBool::new(false));
    let mut notify = None;
    let (gone, refreshed) = (unsubscribed.clone(), cache.clone());
    let unsubscribe = subscribe_codex_provider_state(
        |handler| {
            notify = Some(handler);
            Box::new(move || gone.store(true, Ordering::SeqCst))
        },
        move || refreshed.refresh_codex(),
    );
    let notify = notify.unwrap();
    notify(&ProviderStatusChanged { provider_id: "anthropic".into(), needs_attention: true });
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    notify(&ProviderStatusChanged { provider_id: "openai-codex".into(), needs_attention: true });
    assert_eq!(reads.load(Ordering::SeqCst), 11);
    unsubscribe();
    assert!(unsubscribed.load(Ordering::SeqCst));
}

/// An answer that is not the provider's signed-out status changes nothing.
#[test]
fn an_invalid_sign_out_answer_is_refused() {
    for answer in [
        json!({ "id": "openai", "hasKey": false, "canLogout": false }),
        json!({ "id": "anthropic", "hasKey": "no", "canLogout": false }),
        json!({ "id": "anthropic", "canLogout": false }),
        json!({ "id": "anthropic", "hasKey": false, "canLogout": true }),
        Value::Null,
    ] {
        let cache = ProviderCache::default();
        cache.providers.set(vec![anthropic()]);
        let refusal = cache.logout_builtin("anthropic", |_| Ok(answer)).unwrap_err();
        assert_eq!(refusal, "Provider sign-out returned an invalid status.");
        assert_eq!(first(&cache).can_logout, Some(true));
    }
}
