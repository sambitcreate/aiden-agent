//! port-of: main/services/bot-peers/service.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::peers::authority::{
    BotPeerInputOrigin, BotPeerSourceFacts, parse_bot_peer_execution_binding, parse_bot_peer_input_origin,
};
use aiden_bots::peers::service::{
    BotPeerConversationRow, BotPeerFinalDelivery, BotPeerHostIdentity, BotPeerIdentity, BotPeerLifetime,
    BotPeerLinksPort, BotPeerMutation, BotPeerMutationResult, BotPeerPersistencePort, BotPeerPublication,
    BotPeerPublicationTargets, BotPeerRuntimeEvidence, BotPeerRuntimePort, BotPeerRuntimeReceipt, BotPeerService,
    BotPeerServiceOptions, BotPeerWakeScheduler, BotPeerWakeSchedulerOptions, BotPeerWakeTimers,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn sha256_str(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Authenticated in-memory dual-document store modeling `bot-capabilities.json` companion docs
/// (peerMessaging + routineModels) with rollback/tamper detection and non-deadlocking cross-read validation.
struct ProtectedDocs {
    lock: Mutex<()>,
    docs: Mutex<ProtectedDocState>,
}

struct ProtectedDocState {
    peer_messaging: Option<String>,
    routine_models: Option<String>,
    anchor_hash: String,
    lose_next_peer_write: bool,
    /// Aborted right after the next peer write is published.
    after_next_peer_write: Option<BotAbortSignal>,
}

impl ProtectedDocs {
    fn new() -> Arc<Self> {
        let anchor = Self::compute_hash(&None, &None);
        Arc::new(Self {
            lock: Mutex::new(()),
            docs: Mutex::new(ProtectedDocState {
                peer_messaging: None,
                routine_models: None,
                anchor_hash: anchor,
                lose_next_peer_write: false,
                after_next_peer_write: None,
            }),
        })
    }

    fn compute_hash(peer: &Option<String>, routine: &Option<String>) -> String {
        sha256_str(&json!({ "peerMessaging": peer, "routineModels": routine }).to_string())
    }

    fn get_peer(&self) -> Option<String> {
        self.docs.lock().unwrap().peer_messaging.clone()
    }

    fn get_routine(&self) -> Option<String> {
        self.docs.lock().unwrap().routine_models.clone()
    }

    fn verify_open(&self) -> Result<(), String> {
        let g = self.docs.lock().unwrap();
        let actual = Self::compute_hash(&g.peer_messaging, &g.routine_models);
        if actual != g.anchor_hash {
            return Err("Authenticated capability state tamper detected.".into());
        }
        Ok(())
    }

    fn tamper_peer(&self, next: String) {
        self.docs.lock().unwrap().peer_messaging = Some(next);
    }

    fn save_peer(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        // Cross-document read validation happens outside the commit lock so concurrent reads/writes never deadlock.
        assert_current()?;
        if !is_current() {
            return Err("Operation aborted before publication.".into());
        }
        let _g = self.lock.lock().unwrap();
        let mut st = self.docs.lock().unwrap();
        if st.peer_messaging.as_deref() != previous {
            return Err("Peer messaging state changed concurrently.".into());
        }
        st.peer_messaging = Some(next.to_owned());
        st.anchor_hash = Self::compute_hash(&st.peer_messaging, &st.routine_models);
        let after_write = st.after_next_peer_write.take();
        let lost = st.lose_next_peer_write;
        st.lose_next_peer_write = false;
        drop(st);
        if lost {
            return Err("Lost owner response after publication".into());
        }
        if let Some(signal) = after_write {
            signal.abort("disconnected");
        }
        Ok(())
    }

    fn save_routine(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        assert_current()?;
        if !is_current() {
            return Err("Operation aborted before publication.".into());
        }
        let _g = self.lock.lock().unwrap();
        let mut st = self.docs.lock().unwrap();
        if st.routine_models.as_deref() != previous {
            return Err("Routine models state changed concurrently.".into());
        }
        st.routine_models = Some(next.to_owned());
        st.anchor_hash = Self::compute_hash(&st.peer_messaging, &st.routine_models);
        Ok(())
    }
}

struct PeerDocPort(Arc<ProtectedDocs>);
impl BotPeerPersistencePort for PeerDocPort {
    fn read(&self) -> Result<Option<String>, String> {
        Ok(self.0.get_peer())
    }
    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.0.save_peer(previous, next, assert_current, is_current)
    }
}

struct NeverRuntime(Arc<AtomicUsize>);
impl BotPeerRuntimePort for NeverRuntime {
    fn state(&self, _: &str) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn admit(&self, _: &str, _: &str, _: &str, _: BotPeerInputOrigin) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn receipt(
        &self,
        _: &str,
        _: &str,
        _: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeReceipt>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn stop(&self, _: &str, _: &str, _: &str, _: Option<&BotPeerPublication>) -> Result<String, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn row(&self, _: &str, _: &str, _: &BotPeerConversationRow, _: Option<&BotPeerPublication>) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn evidence(
        &self,
        _: &str,
        _: aiden_bots::open_work::stop::BotLinkedInput<'_>,
        _: &str,
        _: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeEvidence>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
}

struct NeverLinks(Arc<AtomicUsize>);
impl BotPeerLinksPort for NeverLinks {
    fn reserve(
        &self,
        _: &str,
        _: &BotPeerSourceFacts,
        _: &BotPeerIdentity,
        _: &str,
        _: i64,
        _: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn activate(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
    fn outcome(&self, _: &str, _: &str, _: &str, _: &BotPeerPublicationTargets) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err("Metadata must not start a model, connector or task.".into())
    }
}

struct ServiceFixture {
    docs: Arc<ProtectedDocs>,
    bots: Arc<Mutex<HashMap<String, BotPeerHostIdentity>>>,
    service: BotPeerService,
    effects: Arc<Mutex<Vec<String>>>,
    unavailable_calls: Arc<AtomicUsize>,
    next_id: AtomicUsize,
}

impl ServiceFixture {
    fn new() -> Self {
        let docs = ProtectedDocs::new();
        let mut map = HashMap::new();
        for id in ["A", "B", "C"] {
            map.insert(
                id.to_owned(),
                BotPeerHostIdentity {
                    bot_id: id.into(),
                    name: format!("Bot {id}"),
                    incarnation: format!("incarnation-{id}"),
                    active: true,
                },
            );
        }
        let bots = Arc::new(Mutex::new(map));
        let effects: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let unavailable_calls = Arc::new(AtomicUsize::new(0));
        let b1 = bots.clone();
        let b2 = bots.clone();
        let ef = effects.clone();
        let u1 = unavailable_calls.clone();
        let u2 = unavailable_calls.clone();
        let u3 = unavailable_calls.clone();
        let service = BotPeerService::new(BotPeerServiceOptions {
            persistence: Arc::new(PeerDocPort(docs.clone())),
            identity: Arc::new(move |id| Ok(b1.lock().unwrap().get(id).cloned())),
            directory: Arc::new(move || Ok(b2.lock().unwrap().values().cloned().collect())),
            verified_reply: Arc::new(move |_, _, _, _| {
                u1.fetch_add(1, Ordering::SeqCst);
                Err("never".into())
            }),
            root: Arc::new(move |_| {
                u2.fetch_add(1, Ordering::SeqCst);
                Err("never".into())
            }),
            runtime: Arc::new(NeverRuntime(unavailable_calls.clone())),
            links: Arc::new(NeverLinks(unavailable_calls.clone())),
            final_delivery: Arc::new(move |_: &BotPeerFinalDelivery, _| {
                u3.fetch_add(1, Ordering::SeqCst);
                Err("never".into())
            }),
            available: Arc::new(|| false),
            now: Arc::new(|| 1_000),
            changed: Some(Arc::new(move |ids| ef.lock().unwrap().extend(ids.iter().cloned()))),
        });
        Self { docs, bots, service, effects, unavailable_calls, next_id: AtomicUsize::new(1) }
    }

    fn approve_cmd(&self) -> BotPeerMutation {
        let n = self.next_id.fetch_add(1, Ordering::SeqCst) as u32;
        BotPeerMutation::Approve {
            bot_id: "A".into(),
            mutation_id: uuid(n),
            expected_revision: self.service.settings("A").unwrap().revision,
            catalog_revision: self.service.catalog("A").unwrap().revision,
            peer_bot_id: "B".into(),
        }
    }
}

/// ts: named pair approval is bidirectional, identity-bound, model-free and a rename never rebinds it
#[test]
fn named_pair_approval_is_bidirectional_identity_bound_model_free_and_a_rename_never_rebinds_it() {
    let f = ServiceFixture::new();
    let cmd = f.approve_cmd();
    assert!(f.service.mutate("A", cmd, &BotPeerLifetime::active()).is_ok());
    let a = f.service.settings("A").unwrap();
    let b = f.service.settings("B").unwrap();
    assert_eq!(a.pairs.len(), 1);
    assert_eq!(b.pairs.len(), 1);
    assert_eq!(a.pairs[0].id, b.pairs[0].id);
    assert_eq!(b.pairs[0].peer.bot_id, "A");
    let ef = f.effects.lock().unwrap();
    assert!(ef.contains(&"A".to_owned()) && ef.contains(&"B".to_owned()));
    drop(ef);

    f.bots.lock().unwrap().get_mut("B").unwrap().name = "Renamed B".into();
    let a2 = f.service.settings("A").unwrap();
    assert_eq!(a2.pairs[0].id, a.pairs[0].id);
    assert_eq!(a2.pairs[0].peer.name, "Renamed B");

    f.bots.lock().unwrap().get_mut("B").unwrap().incarnation = "recreated-B".into();
    assert!(f.service.settings("A").unwrap().pairs.is_empty());
    assert_eq!(f.unavailable_calls.load(Ordering::SeqCst), 0);
}

/// ts: lost approval response settles its original receipt after counterpart deletion without recreating authority
#[test]
fn lost_approval_response_settles_its_original_receipt_after_counterpart_deletion_without_recreating_authority() {
    let f = ServiceFixture::new();
    let cmd = f.approve_cmd();
    let mut_id = match &cmd {
        BotPeerMutation::Approve { mutation_id, .. } => mutation_id.clone(),
        _ => unreachable!(),
    };
    f.docs.docs.lock().unwrap().lose_next_peer_write = true;
    assert!(!f.service.mutate("A", cmd.clone(), &BotPeerLifetime::active()).is_ok());
    assert_eq!(f.service.settings("A").unwrap().last_mutation_id.as_deref(), Some(mut_id.as_str()));

    f.bots.lock().unwrap().remove("B");
    let replay = f.service.mutate("A", cmd, &BotPeerLifetime::active());
    match replay {
        BotPeerMutationResult::Ok { replayed, snapshot, mutation_id } => {
            assert!(replayed);
            assert!(snapshot.pairs.is_empty());
            assert_eq!(mutation_id, mut_id);
        }
        other => panic!("expected replay ok, got {other:?}"),
    }

    let other = f.service.mutate(
        "A",
        BotPeerMutation::Approve {
            bot_id: "A".into(),
            mutation_id: uuid(99),
            expected_revision: f.service.settings("A").unwrap().revision,
            catalog_revision: f.service.catalog("A").unwrap().revision,
            peer_bot_id: "B".into(),
        },
        &BotPeerLifetime::active(),
    );
    assert!(!other.is_ok());
    assert!(!f.bots.lock().unwrap().contains_key("B"));
    assert_eq!(f.unavailable_calls.load(Ordering::SeqCst), 0);
}

// rust-only: main's "a committed peer mutation still notifies listeners when the request aborts before settling"
#[test]
fn a_committed_peer_mutation_still_notifies_listeners_when_the_request_aborts_before_settling() {
    let f = ServiceFixture::new();
    let cmd = f.approve_cmd();
    let BotPeerMutation::Approve { mutation_id, .. } = cmd.clone() else { unreachable!() };
    let signal = BotAbortSignal::new();
    f.docs.docs.lock().unwrap().after_next_peer_write = Some(signal.clone());
    let result = f.service.mutate("A", cmd, &BotPeerLifetime { signal, assert_current: Arc::new(|| Ok(())) });
    assert!(!result.is_ok());
    assert_eq!(f.service.settings("A").unwrap().last_mutation_id, Some(mutation_id));
    let effects = f.effects.lock().unwrap();
    assert!(effects.contains(&"A".to_owned()) && effects.contains(&"B".to_owned()), "{effects:?}");
}

/// ts: owner lifetime, stale catalogs, self pairs and copied private files cannot mint a pair
#[test]
fn owner_lifetime_stale_catalogs_self_pairs_and_copied_private_files_cannot_mint_a_pair() {
    let f = ServiceFixture::new();
    let cmd = f.approve_cmd();
    let sig = BotAbortSignal::new();
    sig.abort("cancelled");
    assert!(
        !f.service
            .mutate("A", cmd.clone(), &BotPeerLifetime { signal: sig, assert_current: Arc::new(|| Ok(())) })
            .is_ok()
    );
    assert!(f.service.settings("A").unwrap().pairs.is_empty());

    let self_pair = match &cmd {
        BotPeerMutation::Approve { bot_id, mutation_id, expected_revision, catalog_revision, .. } => {
            BotPeerMutation::Approve {
                bot_id: bot_id.clone(),
                mutation_id: mutation_id.clone(),
                expected_revision: expected_revision.clone(),
                catalog_revision: catalog_revision.clone(),
                peer_bot_id: "A".into(),
            }
        }
        _ => unreachable!(),
    };
    assert!(!f.service.mutate("A", self_pair, &BotPeerLifetime::active()).is_ok());

    f.bots.lock().unwrap().get_mut("B").unwrap().incarnation = "new-B".into();
    assert!(!f.service.mutate("A", cmd, &BotPeerLifetime::active()).is_ok());
    assert!(f.service.settings("A").unwrap().pairs.is_empty());

    assert!(f.service.mutate("A", f.approve_cmd(), &BotPeerLifetime::active()).is_ok());
    let saved = f.docs.get_peer().unwrap();
    f.docs.tamper_peer(saved.replace("new-B", "forged-incarnation"));
    assert!(f.docs.verify_open().is_err());
    f.docs.tamper_peer(saved);
    f.docs.verify_open().unwrap();
    assert_eq!(f.service.settings("A").unwrap().pairs.len(), 1);
}

/// ts: cross-document read validation cannot deadlock or publish after a concurrent protected authority mutation
#[test]
fn cross_document_read_validation_cannot_deadlock_or_publish_after_a_concurrent_protected_authority_mutation() {
    let f = ServiceFixture::new();
    let sig = BotAbortSignal::new();
    let validated = AtomicUsize::new(0);
    let err = f
        .docs
        .save_routine(
            None,
            "{}",
            &|| {
                validated.fetch_add(1, Ordering::SeqCst);
                if f.docs.get_peer().is_some() {
                    return Err("authority changed".into());
                }
                f.docs.save_peer(None, "{}", &|| Ok(()), &|| true)?;
                if f.docs.get_peer().is_some() {
                    return Err("authority changed".into());
                }
                Ok(())
            },
            &|| !sig.aborted(),
        )
        .unwrap_err();
    assert!(err.contains("authority changed"), "{err}");
    assert!(validated.load(Ordering::SeqCst) >= 1);
    assert!(f.docs.get_routine().is_none());
    assert_eq!(f.docs.get_peer().as_deref(), Some("{}"));

    let err = f.docs.save_routine(
        None,
        "{}",
        &|| {
            assert_eq!(f.docs.get_peer().as_deref(), Some("{}"));
            sig.abort("aborted");
            Ok(())
        },
        &|| !sig.aborted(),
    );
    assert!(err.is_err());
    assert!(f.docs.get_routine().is_none());

    f.docs
        .save_routine(
            None,
            "{}",
            &|| {
                assert_eq!(f.docs.get_peer().as_deref(), Some("{}"));
                Ok(())
            },
            &|| true,
        )
        .unwrap();
    assert_eq!(f.docs.get_routine().as_deref(), Some("{}"));
}

/// ts: an unrelated protected document write revalidates and publishes without losing the owner decision
#[test]
fn an_unrelated_protected_document_write_revalidates_and_publishes_without_losing_the_owner_decision() {
    let f = ServiceFixture::new();
    let first = AtomicBool::new(true);
    f.docs
        .save_peer(
            None,
            "{}",
            &|| {
                let _ = f.docs.get_routine();
                if first.swap(false, Ordering::SeqCst) {
                    f.docs.save_routine(None, "{}", &|| Ok(()), &|| true)?;
                }
                Ok(())
            },
            &|| true,
        )
        .unwrap();
    assert_eq!(f.docs.get_peer().as_deref(), Some("{}"));
    assert_eq!(f.docs.get_routine().as_deref(), Some("{}"));
}

/// ts: all 256 Bot profiles remain readable and profile capacity refuses describe and two-profile approval atomically
#[test]
fn all_256_bot_profiles_remain_readable_and_profile_capacity_refuses_describe_and_two_profile_approval_atomically() {
    let f = ServiceFixture::new();
    let seed: Vec<Value> = (0..255)
        .map(|n| {
            json!({
                "botId": format!("saved-{n}"),
                "incarnation": format!("saved-inc-{n}"),
                "revision": format!("saved-revision-{n}"),
                "routingDescription": "Saved routing",
                "updatedAt": 1
            })
        })
        .collect();
    let state = json!({
        "version": 1,
        "revision": "seeded-history",
        "profiles": seed,
        "pairs": [],
        "roots": [],
        "exchanges": [],
        "receipts": []
    });
    f.docs.save_peer(None, &state.to_string(), &|| Ok(()), &|| true).unwrap();

    let prior = f.docs.get_peer();
    let approval = f.service.mutate("A", f.approve_cmd(), &BotPeerLifetime::active());
    match approval {
        BotPeerMutationResult::Err { code, .. } => assert_eq!(code, "history_full"),
        other => panic!("expected history_full, got {other:?}"),
    }
    assert_eq!(f.docs.get_peer(), prior);
    assert!(f.service.settings("B").unwrap().pairs.is_empty());

    let describe = BotPeerMutation::Describe {
        bot_id: "A".into(),
        mutation_id: uuid(501),
        expected_revision: f.service.settings("A").unwrap().revision,
        routing_description: "A routing".into(),
    };
    assert!(f.service.mutate("A", describe, &BotPeerLifetime::active()).is_ok());
    let parsed: Value = serde_json::from_str(&f.docs.get_peer().unwrap()).unwrap();
    assert_eq!(parsed["profiles"].as_array().unwrap().len(), 256);
    f.docs.verify_open().unwrap();
    assert_eq!(f.service.settings("A").unwrap().routing_description, "A routing");

    let full = f.docs.get_peer();
    let refused = f.service.mutate(
        "B",
        BotPeerMutation::Describe {
            bot_id: "B".into(),
            mutation_id: uuid(502),
            expected_revision: f.service.settings("B").unwrap().revision,
            routing_description: "Cannot add a 257th profile".into(),
        },
        &BotPeerLifetime::active(),
    );
    match refused {
        BotPeerMutationResult::Err { code, .. } => assert_eq!(code, "history_full"),
        other => panic!("expected history_full, got {other:?}"),
    }
    assert_eq!(f.docs.get_peer(), full);
    assert_eq!(f.service.settings("A").unwrap().routing_description, "A routing");

    let edit = f.service.mutate(
        "A",
        BotPeerMutation::Describe {
            bot_id: "A".into(),
            mutation_id: uuid(503),
            expected_revision: f.service.settings("A").unwrap().revision,
            routing_description: "Edited at capacity".into(),
        },
        &BotPeerLifetime::active(),
    );
    assert!(edit.is_ok());
    assert_eq!(f.service.settings("A").unwrap().routing_description, "Edited at capacity");
    assert_eq!(f.unavailable_calls.load(Ordering::SeqCst), 0);
}

struct FakeTimers {
    clock: Mutex<u64>,
    next_id: AtomicUsize,
    pending: Mutex<HashMap<u64, (u64, Box<dyn FnOnce() + Send>)>>,
}

impl FakeTimers {
    fn new() -> Arc<Self> {
        Arc::new(Self { clock: Mutex::new(0), next_id: AtomicUsize::new(1), pending: Mutex::new(HashMap::new()) })
    }

    fn now(&self) -> u64 {
        *self.clock.lock().unwrap()
    }

    fn advance(&self, ms: u64) {
        let end = self.now() + ms;
        loop {
            let due = {
                let mut map = self.pending.lock().unwrap();
                let next_key = map
                    .iter()
                    .filter(|(_, (at, _))| *at <= end)
                    .min_by_key(|(id, (at, _))| (*at, **id))
                    .map(|(id, _)| *id);
                next_key.and_then(|k| map.remove(&k))
            };
            let Some((at, cb)) = due else { break };
            *self.clock.lock().unwrap() = at;
            cb();
        }
        *self.clock.lock().unwrap() = end;
    }

    fn pending_len(&self) -> usize {
        self.pending.lock().unwrap().len()
    }
}

impl BotPeerWakeTimers for FakeTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) as u64;
        let at = self.now() + ms;
        self.pending.lock().unwrap().insert(id, (at, callback));
        id
    }
    fn clear(&self, handle: u64) {
        self.pending.lock().unwrap().remove(&handle);
    }
}

/// ts: peer wake scheduler runs explicit wakes at once, keeps the busy cadence for owed work and parks on a slow sweep when idle
#[test]
fn peer_wake_scheduler_runs_explicit_wakes_at_once_keeps_the_busy_cadence_for_owed_work_and_parks_on_a_slow_sweep_when_idle()
 {
    let timers = FakeTimers::new();
    let runs: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let idle = Arc::new(AtomicBool::new(false));
    let t_c = timers.clone();
    let r_c = runs.clone();
    let i_c = idle.clone();
    let sched = BotPeerWakeScheduler::new(BotPeerWakeSchedulerOptions {
        run: Arc::new(move || {
            r_c.lock().unwrap().push(t_c.now());
            Ok(i_c.load(Ordering::SeqCst))
        }),
        on_error: None,
        busy_ms: 2_000,
        idle_ms: 60_000,
        timers: timers.clone(),
    });
    sched.start();
    timers.advance(0);
    assert_eq!(*runs.lock().unwrap(), vec![0]);

    timers.advance(4_000);
    assert_eq!(*runs.lock().unwrap(), vec![0, 2_000, 4_000]);

    idle.store(true, Ordering::SeqCst);
    timers.advance(2_000);
    runs.lock().unwrap().clear();
    timers.advance(59_000);
    assert!(runs.lock().unwrap().is_empty());

    sched.wake();
    timers.advance(0);
    assert_eq!(*runs.lock().unwrap(), vec![65_000]);

    runs.lock().unwrap().clear();
    timers.advance(60_000);
    assert_eq!(*runs.lock().unwrap(), vec![125_000]);

    sched.stop();
    runs.lock().unwrap().clear();
    sched.wake();
    timers.advance(600_000);
    assert!(runs.lock().unwrap().is_empty());
    assert_eq!(timers.pending_len(), 0);
}

/// ts: peer wake scheduler coalesces a wake during a round into one immediate rerun and survives failed rounds
#[test]
fn peer_wake_scheduler_coalesces_a_wake_during_a_round_into_one_immediate_rerun_and_survives_failed_rounds() {
    let timers = FakeTimers::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let fail_mode: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("no"));
    let sched_holder: Arc<Mutex<Option<BotPeerWakeScheduler>>> = Arc::new(Mutex::new(None));

    let c_c = calls.clone();
    let fm_c = fail_mode.clone();
    let sh_c = sched_holder.clone();
    let e_c = errors.clone();
    let sched = BotPeerWakeScheduler::new(BotPeerWakeSchedulerOptions {
        run: Arc::new(move || {
            let n = c_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                // Coalesce two wakes while round 1 is executing
                if let Some(ref s) = *sh_c.lock().unwrap() {
                    s.wake();
                    s.wake();
                }
                return Ok(true);
            }
            let mode = *fm_c.lock().unwrap();
            match mode {
                "async" => Err("offline".into()),
                "sync" => panic!("broken"),
                _ => Ok(true),
            }
        }),
        on_error: Some(Arc::new(move |e| e_c.lock().unwrap().push(e))),
        busy_ms: 2_000,
        idle_ms: 60_000,
        timers: timers.clone(),
    });
    *sched_holder.lock().unwrap() = Some(sched.clone());

    sched.start();
    // Round 1 runs and triggers coalesced immediate rerun (round 2) at t=0
    *fail_mode.lock().unwrap() = "async";
    timers.advance(0);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(errors.lock().unwrap().len(), 1);

    *fail_mode.lock().unwrap() = "sync";
    sched.wake();
    timers.advance(0);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(errors.lock().unwrap().len(), 2);

    *fail_mode.lock().unwrap() = "no";
    sched.wake();
    timers.advance(0);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    sched.stop();
}

fn stored_binding() -> Value {
    json!({
        "version": 1, "exchangeId": "exchange", "deliveryId": "delivery", "rootId": "root", "pairId": "pair",
        "pairGeneration": 1, "kind": "request", "senderBotId": "A", "recipientBotId": "B", "depth": 1,
        "expiresAt": 5, "sourceClaimId": "claim", "sourceRequestId": "request",
        "root": { "botId": "A", "requestId": "request" },
        "watch": { "botId": "A", "restriction": { "routineId": "r", "revision": 0, "binding": { "serverId": "s" } } }
    })
}

/// Rust-only: stored peer provenance is parsed as strictly as `parseBotPeerExecutionBinding`.
#[test]
fn stored_peer_provenance_is_parsed_strictly() {
    assert_eq!(serde_json::to_value(parse_bot_peer_execution_binding(&stored_binding()).unwrap()).unwrap()["depth"], 1);
    let provenance = "Invalid protected peer execution provenance.";
    let cases = [
        ("/version", json!(2), provenance),
        ("/pairGeneration", json!(0), provenance),
        ("/depth", json!(4), provenance),
        ("/expiresAt", json!(-1), provenance),
        ("/kind", json!("note"), provenance),
        ("/exchangeId", json!("a b"), "Invalid peer identity."),
        ("/recipientBotId", json!("A"), "Invalid protected peer root."),
        ("/root", json!({ "botId": "A", "requestId": "q", "extra": 1 }), "Invalid protected peer root."),
        ("/watch", json!({ "botId": "A" }), "Invalid protected watch origin."),
        ("/watch/restriction/revision", json!(-1), "Invalid protected watch restriction."),
        ("/watch/restriction/binding", json!({}), "Invalid protected watch restriction."),
    ];
    for (pointer, value, expected) in cases {
        let mut raw = stored_binding();
        *raw.pointer_mut(pointer).unwrap() = value;
        assert_eq!(parse_bot_peer_execution_binding(&raw).unwrap_err(), expected, "{pointer}");
    }
    let mut unknown = stored_binding();
    unknown["admin"] = json!(true);
    assert_eq!(parse_bot_peer_execution_binding(&unknown).unwrap_err(), provenance);

    let origin = json!({ "version": 1, "exchangeId": "e", "deliveryId": "d", "kind": "return" });
    assert_eq!(parse_bot_peer_input_origin(&origin).unwrap(), BotPeerInputOrigin::new("e", "d", "return"));
    for bad in [
        json!({ "version": 1, "exchangeId": "e", "deliveryId": "d" }),
        json!({ "version": 1, "exchangeId": "e", "deliveryId": "d", "kind": "note" }),
        json!({ "version": 1, "exchangeId": "e", "deliveryId": "d", "kind": "return", "x": 1 }),
        json!({ "version": 1, "exchangeId": "e e", "deliveryId": "d", "kind": "return" }),
    ] {
        assert!(parse_bot_peer_input_origin(&bad).is_none(), "{bad}");
    }
}

/// Timers on another thread: a round that is due now has ended before `set` returns.
struct FasterTimers(AtomicUsize);

impl BotPeerWakeTimers for FasterTimers {
    fn set(&self, callback: Box<dyn FnOnce() + Send>, ms: u64) -> u64 {
        if ms == 0 {
            callback();
        }
        self.0.fetch_add(1, Ordering::SeqCst) as u64
    }
    fn clear(&self, _handle: u64) {}
}

/// rust-only: a round that ends before its timer is noted does not keep every later wake from running, which left
/// messages between Bots lying until the next launch
#[test]
fn a_round_that_ends_at_once_does_not_block_the_next_wake() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let sched = BotPeerWakeScheduler::new(BotPeerWakeSchedulerOptions {
        run: Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }),
        on_error: None,
        busy_ms: 2_000,
        idle_ms: 60_000,
        timers: Arc::new(FasterTimers(AtomicUsize::new(1))),
    });
    sched.start();
    sched.wake();
    sched.wake();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}
