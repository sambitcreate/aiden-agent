//! port-of: main/services/bot-capability-incarnation-store.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_bots::capability::incarnation_store::{BotCapabilityIncarnationStore, StoreIncarnationAdapter};
use aiden_bots::capability::shared::base64url_no_pad;
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions};
use aiden_bots::capability::store_core::{
    BotCapabilityIncarnationInput, BotCapabilityIncarnationNamespace, BotCapabilityRevisionKind,
};
use tempfile::TempDir;

use crate::capability_support::digest;

fn incarnation_store(root: &TempDir, counter: &Arc<AtomicU64>) -> StoreIncarnationAdapter {
    let counter = Arc::clone(counter);
    let store = BotCapabilityStore::new(
        BotCapabilityStoreOptions::new({
            let root = root.path().to_path_buf();
            move || root.clone()
        })
        .with_mint_revision(|kind: BotCapabilityRevisionKind, sequence| {
            format!("revision:{}:{sequence}", kind.as_str())
        })
        .with_mint_incarnation(move || {
            let value = counter.fetch_add(1, Ordering::SeqCst) + 1;
            base64url_no_pad(&[value as u8; 32])
        }),
    );
    store.initialize().unwrap();
    StoreIncarnationAdapter(Arc::new(store))
}

/// ts: incarnations survive restart, rotate with credentials, and change after observed remove/re-add
#[test]
fn incarnations_survive_restart_rotate_with_credentials_and_change_after_observed_remove_readd() {
    let root = TempDir::new().unwrap();
    let counter = Arc::new(AtomicU64::new(0));
    let first_store = incarnation_store(&root, &counter);
    let resources = vec![BotCapabilityIncarnationInput {
        source_id: "provider-one".to_owned(),
        credential_signature: digest("key-a"),
    }];
    let first = first_store.reconcile_namespace(BotCapabilityIncarnationNamespace::Provider, &resources, None).unwrap();
    assert_eq!(first.len(), 1);
    let first = first[0].clone();
    let restarted = incarnation_store(&root, &counter);
    let same = restarted.reconcile_namespace(BotCapabilityIncarnationNamespace::Provider, &resources, None).unwrap();
    assert_eq!(same[0], first);

    let rotated = restarted
        .reconcile_namespace(
            BotCapabilityIncarnationNamespace::Provider,
            &[BotCapabilityIncarnationInput {
                source_id: "provider-one".to_owned(),
                credential_signature: digest("key-b"),
            }],
            None,
        )
        .unwrap();
    assert_eq!(rotated[0].resource_incarnation, first.resource_incarnation);
    assert_ne!(rotated[0].credential_incarnation, first.credential_incarnation);

    restarted.reconcile_namespace(BotCapabilityIncarnationNamespace::Provider, &[], None).unwrap();
    let readded = restarted
        .reconcile_namespace(
            BotCapabilityIncarnationNamespace::Provider,
            &[BotCapabilityIncarnationInput {
                source_id: "provider-one".to_owned(),
                credential_signature: digest("key-b"),
            }],
            None,
        )
        .unwrap();
    assert_ne!(readded[0].resource_incarnation, rotated[0].resource_incarnation);
    assert_ne!(readded[0].credential_incarnation, rotated[0].credential_incarnation);
    assert!(!root.path().join("bot-capability-incarnations.json").exists());
}

/// ts: namespaces and target partitions reconcile independently
#[test]
fn namespaces_and_target_partitions_reconcile_independently() {
    let root = TempDir::new().unwrap();
    let store = incarnation_store(&root, &Arc::new(AtomicU64::new(0)));
    let same_resources =
        vec![BotCapabilityIncarnationInput { source_id: "same-id".to_owned(), credential_signature: digest("none") }];
    let provider =
        store.reconcile_namespace(BotCapabilityIncarnationNamespace::Provider, &same_resources, None).unwrap();
    let skill_a =
        store.reconcile_namespace(BotCapabilityIncarnationNamespace::Skill, &same_resources, Some("bot:a")).unwrap();
    let skill_b =
        store.reconcile_namespace(BotCapabilityIncarnationNamespace::Skill, &same_resources, Some("bot:b")).unwrap();
    assert_ne!(provider[0].resource_incarnation, skill_a[0].resource_incarnation);
    assert_ne!(skill_a[0].resource_incarnation, skill_b[0].resource_incarnation);

    store.reconcile_namespace(BotCapabilityIncarnationNamespace::Skill, &[], Some("bot:a")).unwrap();
    let skill_b_again =
        store.reconcile_namespace(BotCapabilityIncarnationNamespace::Skill, &same_resources, Some("bot:b")).unwrap();
    assert_eq!(skill_b_again[0], skill_b[0]);
}

/// Electron signs Copilot's list of decision models, and an approval from before that list existed
/// was signed without it. Both name one account, so neither ends the approval.
#[test]
fn an_approval_signed_the_earlier_way_stays_and_is_signed_the_present_way() {
    let root = TempDir::new().unwrap();
    let store = incarnation_store(&root, &Arc::new(AtomicU64::new(0)));
    let reconcile = |signature: &str| {
        let input = BotCapabilityIncarnationInput {
            source_id: "github-copilot".to_owned(),
            credential_signature: digest(signature),
        };
        store.reconcile_namespace(BotCapabilityIncarnationNamespace::Provider, &[input], None).unwrap().remove(0)
    };
    let adopt = |provider: &str, other: &str, signature: &str| {
        store.adopt_provider_signature(provider, &digest(other), &digest(signature)).unwrap();
    };
    let approved = reconcile("without the list");
    adopt("github-copilot", "without the list", "with the list");
    assert_eq!(reconcile("with the list"), approved);
    // Another provider's, or one that was never approved, changes nothing.
    adopt("anthropic", "with the list", "other");
    adopt("github-copilot", "without the list", "other");
    assert_ne!(reconcile("other").credential_incarnation, approved.credential_incarnation);
}
