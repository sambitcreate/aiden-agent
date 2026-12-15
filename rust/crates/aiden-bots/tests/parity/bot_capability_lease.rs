//! port-of: main/services/bot-capability-lease.test.ts

use std::sync::{Arc, Mutex};

use aiden_bots::capability_lease::{BotCapabilityLeaseIdentity, BotCapabilityLeaseRegistry};

fn identity(audience: &str, bot: &str, bot_epoch: i64) -> BotCapabilityLeaseIdentity {
    BotCapabilityLeaseIdentity {
        audience_id: audience.to_owned(),
        bot_id: bot.to_owned(),
        bot_policy_epoch: bot_epoch,
        chat_id: None,
        chat_policy_epoch: None,
    }
}

fn chat_identity(audience: &str, bot: &str, bot_epoch: i64, chat: &str, chat_epoch: i64) -> BotCapabilityLeaseIdentity {
    BotCapabilityLeaseIdentity {
        audience_id: audience.to_owned(),
        bot_id: bot.to_owned(),
        bot_policy_epoch: bot_epoch,
        chat_id: Some(chat.to_owned()),
        chat_policy_epoch: Some(chat_epoch),
    }
}

/// ts: Bot authority leases invalidate synchronously and reject stale durable epochs
#[test]
fn bot_authority_leases_invalidate_synchronously_and_reject_stale_durable_epochs() {
    let registry = BotCapabilityLeaseRegistry::new();
    let first = registry.acquire(&chat_identity("device:a", "bot:one", 1, "chat:one", 1)).unwrap();
    first.assert_current().unwrap();
    registry.invalidate_bot("bot:one").unwrap();
    assert_eq!(first.signal().aborted(), true);
    assert!(first.assert_current().unwrap_err().to_string().contains("access changed"));

    registry.publish_bot_epoch("bot:one", 2).unwrap();
    let stale = registry.acquire(&identity("device:a", "bot:one", 1));
    assert!(stale.unwrap_err().to_string().contains("stale"));
    assert!(registry.publish_bot_epoch("bot:one", 1).unwrap_err().to_string().contains("rolled back"));
    registry.acquire(&identity("device:a", "bot:one", 2)).unwrap().assert_current().unwrap();
}

/// ts: chat invalidation is isolated while Bot invalidation fences every child
#[test]
fn chat_invalidation_is_isolated_while_bot_invalidation_fences_every_child() {
    let registry = BotCapabilityLeaseRegistry::new();
    let first = registry.acquire(&chat_identity("device:a", "bot:one", 1, "chat:first", 1)).unwrap();
    let second = registry.acquire(&chat_identity("device:a", "bot:one", 1, "chat:second", 1)).unwrap();
    registry.invalidate_chat("bot:one", "chat:first").unwrap();
    assert_eq!(first.signal().aborted(), true);
    assert_eq!(second.signal().aborted(), false);
    second.assert_current().unwrap();
    registry.invalidate_bot("bot:one").unwrap();
    assert_eq!(second.signal().aborted(), true);
    assert_eq!(registry.active_count("bot:one").unwrap(), 0);
}

/// ts: revoking one notice audience aborts only that principal's active leases
#[test]
fn revoking_one_notice_audience_aborts_only_that_principals_active_leases() {
    let registry = BotCapabilityLeaseRegistry::new();
    let phone_a = registry.acquire(&identity("device:a", "bot:one", 1)).unwrap();
    let phone_b = registry.acquire(&identity("device:b", "bot:one", 1)).unwrap();
    registry.invalidate_audience("device:a").unwrap();
    assert_eq!(phone_a.signal().aborted(), true);
    assert_eq!(phone_b.signal().aborted(), false);
    phone_b.assert_current().unwrap();
}

/// ts: released leases are idempotent and malformed identities fail before admission
#[test]
fn released_leases_are_idempotent_and_malformed_identities_fail_before_admission() {
    let registry = BotCapabilityLeaseRegistry::new();
    let lease = registry.acquire(&identity("desktop:internal", "bot:one", 1)).unwrap();
    assert_eq!(registry.active_count("bot:one").unwrap(), 1);
    lease.release();
    lease.release();
    assert_eq!(registry.active_count("bot:one").unwrap(), 0);
    assert!(lease.assert_current().unwrap_err().to_string().contains("access changed"));
    assert!(registry.acquire(&identity("../device", "bot:one", 1)).unwrap_err().to_string().contains("audience"));
    assert!(registry.acquire(&identity("device:a", "../bot", 1)).unwrap_err().to_string().contains("identity"));
    let mut mismatched = identity("device:a", "bot:one", 1);
    mismatched.chat_id = Some("chat:one".to_owned());
    assert!(registry.acquire(&mismatched).unwrap_err().to_string().contains("supplied together"));
}

/// ts: no lease re-acquired from an abort listener survives the invalidation that fired it
#[test]
fn no_lease_reacquired_from_an_abort_listener_survives_the_invalidation_that_fired_it() {
    let registry = BotCapabilityLeaseRegistry::new();
    let identity = identity("device:a", "bot:one", 1);
    let first = registry.acquire(&identity).unwrap();
    let reacquired: Arc<Mutex<Option<aiden_bots::BotCapabilityAuthorityLease>>> = Arc::new(Mutex::new(None));
    let listener_registry = registry.clone();
    let listener_identity = identity.clone();
    let listener_reacquired = reacquired.clone();
    first.signal().add_abort_listener(move || {
        let lease = listener_registry.acquire(&listener_identity).unwrap();
        *listener_reacquired.lock().unwrap() = Some(lease);
    });
    registry.invalidate_bot("bot:one").unwrap();
    let reacquired = reacquired.lock().unwrap().clone().unwrap();
    assert!(reacquired.assert_current().unwrap_err().to_string().contains("access changed"));
    assert_eq!(registry.active_count("bot:one").unwrap(), 0);
}

/// ts: publishing a newer epoch ends older leases, and a higher admission publishes it
#[test]
fn publishing_a_newer_epoch_ends_older_leases_and_a_higher_admission_publishes_it() {
    let registry = BotCapabilityLeaseRegistry::new();
    let older = registry.acquire(&chat_identity("device:a", "bot:one", 1, "chat:one", 1)).unwrap();
    let sibling = registry.acquire(&chat_identity("device:a", "bot:one", 1, "chat:two", 1)).unwrap();
    let newer = registry.acquire(&chat_identity("device:a", "bot:one", 1, "chat:one", 2)).unwrap();
    assert_eq!(older.signal().aborted(), true);
    assert_eq!(sibling.signal().aborted(), false);
    assert!(
        registry
            .acquire(&chat_identity("device:a", "bot:one", 1, "chat:one", 1))
            .unwrap_err()
            .to_string()
            .contains("stale")
    );
    assert!(registry.publish_chat_epoch("bot:one", "chat:one", 1).unwrap_err().to_string().contains("rolled back"));
    let next_bot = registry.acquire(&chat_identity("device:a", "bot:one", 2, "chat:one", 2)).unwrap();
    assert_eq!(newer.signal().aborted(), true);
    assert_eq!(sibling.signal().aborted(), true);
    next_bot.assert_current().unwrap();
}

/// ts: publishing the current epoch again leaves active leases alone
#[test]
fn publishing_the_current_epoch_again_leaves_active_leases_alone() {
    let registry = BotCapabilityLeaseRegistry::new();
    let lease = registry.acquire(&chat_identity("device:a", "bot:one", 3, "chat:one", 2)).unwrap();
    registry.publish_bot_epoch("bot:one", 3).unwrap();
    registry.publish_chat_epoch("bot:one", "chat:one", 2).unwrap();
    lease.assert_current().unwrap();
}

/// ts: a revoked audience may be admitted afresh, but its old lease stays dead
#[test]
fn a_revoked_audience_may_be_admitted_afresh_but_its_old_lease_stays_dead() {
    let registry = BotCapabilityLeaseRegistry::new();
    let identity = identity("device:a", "bot:one", 1);
    let old = registry.acquire(&identity).unwrap();
    registry.invalidate_audience("device:a").unwrap();
    let fresh = registry.acquire(&identity).unwrap();
    fresh.assert_current().unwrap();
    assert!(old.assert_current().unwrap_err().to_string().contains("access changed"));
}

/// ts: releasing one lease does not fence, and a released lease is not aborted later
#[test]
fn releasing_one_lease_does_not_fence_and_a_released_lease_is_not_aborted_later() {
    let registry = BotCapabilityLeaseRegistry::new();
    let identity = identity("device:a", "bot:one", 1);
    let released = registry.acquire(&identity).unwrap();
    let held = registry.acquire(&identity).unwrap();
    released.release();
    held.assert_current().unwrap();
    registry.invalidate_bot("bot:one").unwrap();
    assert_eq!(released.signal().aborted(), false);
    assert_eq!(held.signal().aborted(), true);
    assert!(released.assert_current().unwrap_err().to_string().contains("access changed"));
}
