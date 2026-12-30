//! port-of: main/services/bot-peers/actor.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::delivery::funnel::{BotDeliveryFunnel, BotDeliveryFunnelDeps, BotDeliveryFunnelGate, BotDeliveryInput};
use aiden_bots::delivery::log::{BotDeliveryLog, BotDeliveryPublication, FnPublication};
use aiden_bots::delivery::{BotDeliveryClass, BotDeliveryDecision};
use aiden_bots::peers::authority::{
    BotPeerExecutionBinding, BotPeerInputOrigin, BotPeerRootBudget, BotPeerSourceAuthority, BotPeerSourceFacts,
    BotPeerSourceToken, inspect_bot_peer_input_origin, issue_bot_peer_source,
};
use aiden_bots::peers::service::{
    BotPeerConversationRow, BotPeerFinalDelivery, BotPeerHostIdentity, BotPeerIdentity, BotPeerLifetime,
    BotPeerLinksPort, BotPeerMessage, BotPeerMutation, BotPeerObserveReplyInput, BotPeerPersistencePort,
    BotPeerPublication, BotPeerPublicationTargets, BotPeerRuntimeEvidence, BotPeerRuntimePort, BotPeerRuntimeReceipt,
    BotPeerService, BotPeerServiceOptions, BotPeerStopMutation, BotPeerStopResult,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn sha256_json(v: &Value) -> String {
    let mut h = Sha256::new();
    h.update(v.to_string().as_bytes());
    let mut out = String::with_capacity(64);
    for b in h.finalize() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

struct ActorState {
    doc: Option<String>,
    lose_next: bool,
    bots: HashMap<String, BotPeerHostIdentity>,
    states: HashMap<String, String>,
    records: HashMap<String, BotPeerRuntimeReceipt>,
    bindings: HashMap<String, BotPeerExecutionBinding>,
    sent: Vec<String>,
    stop_calls: Vec<String>,
    rows: Vec<String>,
    finals: Vec<BotPeerFinalDelivery>,
    proofs: HashSet<String>,
    reserved: HashSet<String>,
    roots: HashMap<String, (String, i64)>,
    stop_outcome: String,
    row_hook: Option<Arc<dyn Fn(&str, &str) + Send + Sync>>,
    final_hook:
        Option<Arc<dyn Fn(&BotPeerFinalDelivery, Option<&BotPeerPublication>) -> Result<(), String> + Send + Sync>>,
    reserve_count: usize,
}

struct ActorPersistence(Arc<Mutex<ActorState>>);
impl BotPeerPersistencePort for ActorPersistence {
    fn read(&self) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().doc.clone())
    }
    fn write(
        &self,
        previous: Option<&str>,
        next: &str,
        assert_current: &dyn Fn() -> Result<(), String>,
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        assert_current()?;
        if !is_current() {
            return Err("aborted".into());
        }
        let mut g = self.0.lock().unwrap();
        if g.doc.as_deref() != previous {
            return Err("concurrent write".into());
        }
        g.doc = Some(next.to_owned());
        if g.lose_next {
            g.lose_next = false;
            return Err("crash after publication".into());
        }
        Ok(())
    }
}

struct ActorRuntime {
    st: Arc<Mutex<ActorState>>,
    index: Arc<AtomicUsize>,
}

impl BotPeerRuntimePort for ActorRuntime {
    fn state(&self, bot_id: &str) -> Result<String, String> {
        Ok(self.st.lock().unwrap().states.get(bot_id).cloned().unwrap_or_else(|| "idle".into()))
    }
    fn admit(
        &self,
        bot_id: &str,
        _text: &str,
        request_id: &str,
        peer_origin: BotPeerInputOrigin,
    ) -> Result<String, String> {
        let proof = inspect_bot_peer_input_origin(&peer_origin)?;
        assert_eq!(proof.bot_id, bot_id);
        (proof.assert_current)()?;
        let key = format!("{bot_id}:{request_id}");
        let mut g = self.st.lock().unwrap();
        if !g.records.contains_key(&key) {
            let idx = self.index.fetch_add(1, Ordering::SeqCst) + 1;
            g.sent.push(key.clone());
            g.records.insert(
                key.clone(),
                BotPeerRuntimeReceipt {
                    submission_id: idx.to_string(),
                    entry_id: Some((idx + 100).to_string()),
                    state: "queued".into(),
                    text: None,
                    result_entry_id: None,
                    response_digest: None,
                    truncated: None,
                },
            );
            g.bindings.insert(key.clone(), proof.binding);
        }
        Ok(g.records.get(&key).unwrap().submission_id.clone())
    }
    fn receipt(
        &self,
        bot_id: &str,
        request_id: &str,
        _publication: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeReceipt>, String> {
        Ok(self.st.lock().unwrap().records.get(&format!("{bot_id}:{request_id}")).cloned())
    }
    fn stop(
        &self,
        bot_id: &str,
        submission_id: &str,
        _intent_id: &str,
        _publication: Option<&BotPeerPublication>,
    ) -> Result<String, String> {
        let mut g = self.st.lock().unwrap();
        g.stop_calls.push(format!("{bot_id}:{submission_id}"));
        let outcome = g.stop_outcome.clone();
        if outcome == "stopped" {
            for (k, v) in g.records.iter_mut() {
                if k.starts_with(&format!("{bot_id}:"))
                    && v.submission_id == submission_id
                    && !matches!(v.state.as_str(), "completed" | "failed" | "cancelled")
                {
                    v.state = "cancelled".into();
                }
            }
        }
        Ok(outcome)
    }
    fn row(
        &self,
        bot_id: &str,
        event_id: &str,
        _row: &BotPeerConversationRow,
        publication: Option<&BotPeerPublication>,
    ) -> Result<(), String> {
        let hook = self.st.lock().unwrap().row_hook.clone();
        if let Some(h) = hook {
            h(bot_id, event_id);
        }
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let key = format!("{bot_id}:{event_id}");
        let mut g = self.st.lock().unwrap();
        if !g.rows.contains(&key) {
            g.rows.push(key);
        }
        Ok(())
    }
    fn evidence(
        &self,
        _: &str,
        _: aiden_bots::open_work::stop::BotLinkedInput<'_>,
        _: &str,
        _: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeEvidence>, String> {
        Ok(None)
    }
}

struct ActorLinks(Arc<Mutex<ActorState>>);
impl BotPeerLinksPort for ActorLinks {
    fn reserve(
        &self,
        exchange_id: &str,
        _: &BotPeerSourceFacts,
        _: &BotPeerIdentity,
        _: &str,
        _: i64,
        _: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        let mut g = self.0.lock().unwrap();
        g.reserve_count += 1;
        g.reserved.insert(exchange_id.to_owned());
        Ok(())
    }
    fn activate(
        &self,
        exchange_id: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
        _: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        assert!(self.0.lock().unwrap().reserved.contains(exchange_id));
        Ok(())
    }
    fn outcome(&self, _: &str, _: &str, _: &str, _: &BotPeerPublicationTargets) -> Result<(), String> {
        Ok(())
    }
}

struct ActorFixture {
    st: Arc<Mutex<ActorState>>,
    clock: Arc<AtomicI64>,
    index: Arc<AtomicUsize>,
    next_mut: AtomicUsize,
    service: BotPeerService,
}

impl ActorFixture {
    fn new() -> Self {
        let mut bots = HashMap::new();
        for id in ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"] {
            bots.insert(
                id.to_owned(),
                BotPeerHostIdentity {
                    bot_id: id.into(),
                    name: id.into(),
                    incarnation: format!("inc-{id}"),
                    active: true,
                },
            );
        }
        let st = Arc::new(Mutex::new(ActorState {
            doc: None,
            lose_next: false,
            bots,
            states: HashMap::new(),
            records: HashMap::new(),
            bindings: HashMap::new(),
            sent: Vec::new(),
            stop_calls: Vec::new(),
            rows: Vec::new(),
            finals: Vec::new(),
            proofs: HashSet::new(),
            reserved: HashSet::new(),
            roots: HashMap::new(),
            stop_outcome: "stopped".into(),
            row_hook: None,
            final_hook: None,
            reserve_count: 0,
        }));
        let clock = Arc::new(AtomicI64::new(1_000));
        let index = Arc::new(AtomicUsize::new(10));
        let service = Self::build_service(st.clone(), clock.clone(), index.clone());
        Self { st, clock, index, next_mut: AtomicUsize::new(1), service }
    }

    fn build_service(st: Arc<Mutex<ActorState>>, clock: Arc<AtomicI64>, index: Arc<AtomicUsize>) -> BotPeerService {
        let s1 = st.clone();
        let s2 = st.clone();
        let s3 = st.clone();
        let s4 = st.clone();
        let s5 = st.clone();
        let c1 = clock.clone();
        let c2 = clock;
        BotPeerService::new(BotPeerServiceOptions {
            persistence: Arc::new(ActorPersistence(st.clone())),
            identity: Arc::new(move |id| Ok(s1.lock().unwrap().bots.get(id).cloned())),
            directory: Arc::new(move || Ok(s2.lock().unwrap().bots.values().cloned().collect())),
            verified_reply: Arc::new(move |bot, claim, task, hash| {
                Ok(s3.lock().unwrap().proofs.contains(&format!("{bot}:{claim}:{task}:{hash}")))
            }),
            root: Arc::new(move |src| {
                let key = format!("{}:{}", src.bot_id, src.request_id);
                let mut g = s4.lock().unwrap();
                let entry = g.roots.entry(key.clone()).or_insert_with(|| {
                    (format!("root_{}", sha256_json(&json!(key))), c1.load(Ordering::SeqCst) + 86_400_000)
                });
                Ok(entry.clone())
            }),
            runtime: Arc::new(ActorRuntime { st: st.clone(), index }),
            links: Arc::new(ActorLinks(st)),
            final_delivery: Arc::new(move |input, pub_g| {
                let hook = s5.lock().unwrap().final_hook.clone();
                if let Some(h) = hook {
                    return h(input, pub_g);
                }
                if let Some(p) = pub_g {
                    p.assert_current()?;
                }
                let mut g = s5.lock().unwrap();
                if !g.finals.iter().any(|r| r.root_id == input.root_id) {
                    g.finals.push(input.clone());
                }
                Ok(())
            }),
            available: Arc::new(|| true),
            now: Arc::new(move || c2.load(Ordering::SeqCst)),
            changed: None,
        })
    }

    fn reopen(&mut self) {
        self.service = Self::build_service(self.st.clone(), self.clock.clone(), self.index.clone());
    }

    fn advance(&self, ms: i64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }

    fn next_uuid(&self) -> String {
        uuid(self.next_mut.fetch_add(1, Ordering::SeqCst) as u32)
    }

    fn approve(&self, a: &str, b: &str) -> String {
        let res = self.service.mutate(
            a,
            BotPeerMutation::Approve {
                bot_id: a.into(),
                mutation_id: self.next_uuid(),
                expected_revision: self.service.settings(a).unwrap().revision,
                catalog_revision: self.service.catalog(a).unwrap().revision,
                peer_bot_id: b.into(),
            },
            &BotPeerLifetime::active(),
        );
        assert!(res.is_ok(), "{res:?}");
        self.service.settings(a).unwrap().pairs.into_iter().find(|p| p.peer.bot_id == b).unwrap().id
    }

    fn source(
        &self,
        bot_id: &str,
        peer: Option<BotPeerExecutionBinding>,
        root_req: &str,
        quiet: bool,
    ) -> BotPeerSourceToken {
        let idx = self.index.fetch_add(1, Ordering::SeqCst) + 1;
        let req_id = peer.as_ref().map(|p| format!("peer:{}", p.delivery_id)).unwrap_or_else(|| root_req.to_owned());
        let root = peer.as_ref().map(|p| p.root.clone()).unwrap_or_else(|| BotPeerRootBudget {
            bot_id: bot_id.into(),
            request_id: req_id.clone(),
            routine_run_id: None,
        });
        let claim_id = format!("claim_{bot_id}_{}", peer.as_ref().map(|p| p.delivery_id.as_str()).unwrap_or(root_req));
        let facts = BotPeerSourceFacts {
            bot_id: bot_id.into(),
            bot_incarnation: format!("inc-{bot_id}"),
            claim_id,
            request_id: req_id,
            scope_id: format!("scope_{bot_id}"),
            task_id: idx.to_string(),
            call_id: self.next_uuid(),
            submission_id: (idx + 1000).to_string(),
            entry_id: (idx + 2000).to_string(),
            quiet: if quiet { Some(true) } else { None },
            root,
            peer,
            watch: None,
        };
        issue_bot_peer_source(BotPeerSourceAuthority {
            facts,
            signal: BotAbortSignal::new(),
            assert_current: Arc::new(|| Ok(())),
        })
    }

    fn reply(&self, bot: &str, req_id: &str, text: &str) {
        let key = format!("{bot}:{req_id}");
        let idx = self.index.fetch_add(1, Ordering::SeqCst) + 1;
        let digest =
            sha256_json(&json!({ "role": "assistant", "text": text, "ts": self.clock.load(Ordering::SeqCst) }));
        let (claim_id, task_id) = {
            let mut g = self.st.lock().unwrap();
            let rec = g.records.get_mut(&key).expect("missing record");
            let claim_id = format!("reply_{bot}_{}", rec.submission_id);
            let task_id = idx.to_string();
            rec.state = "completed".into();
            rec.response_digest = Some(digest.clone());
            rec.result_entry_id = Some((idx + 3000).to_string());
            g.proofs.insert(format!("{bot}:{claim_id}:{task_id}:{digest}"));
            (claim_id, task_id)
        };
        self.service
            .observe_reply(BotPeerObserveReplyInput {
                bot_id: bot.into(),
                claim_id,
                request_id: req_id.into(),
                task_id,
                response_digest: digest,
                text: text.into(),
            })
            .unwrap();
    }
}

fn req_msg(peer_id: &str, title: &str, text: &str) -> BotPeerMessage {
    BotPeerMessage {
        peer_id: peer_id.into(),
        kind: "request".into(),
        title: title.into(),
        text: text.into(),
        exchange_id: None,
    }
}

/// ts: published source intent replays once, holds a paused recipient, then returns one authentic final through recovery
#[test]
fn published_source_intent_replays_once_holds_a_paused_recipient_then_returns_one_authentic_final_through_recovery() {
    let mut f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let src = f.source("A", None, "person1", false);
    f.st.lock().unwrap().states.insert("B".into(), "paused".into());
    let body = req_msg(&pair, "Check", "Verify the release");
    f.st.lock().unwrap().lose_next = true;
    assert!(f.service.accept(src.clone(), body.clone()).is_err());
    f.reopen();
    let accepted = f.service.accept(src.clone(), body.clone()).unwrap();
    assert!(accepted.replayed);

    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), 0);

    f.st.lock().unwrap().states.insert("B".into(), "idle".into());
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), 1);
    let b_req = f.st.lock().unwrap().sent[0][2..].to_owned();
    f.reply("B", &b_req, "Verified with evidence");
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), 2);
    assert!(f.st.lock().unwrap().sent[1].starts_with("A:peer:return_"));

    f.reopen();
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), 2);
    let a_ret = f.st.lock().unwrap().sent[1][2..].to_owned();
    f.reply("A", &a_ret, "The release is verified.");
    f.service.reconcile().unwrap();
    f.service.reconcile().unwrap();
    {
        let g = f.st.lock().unwrap();
        assert_eq!(g.finals.len(), 1);
        assert_eq!(g.finals[0].text, "The release is verified.");
        assert_eq!(g.finals[0].status, "succeeded");
    }
    assert_eq!(f.service.exchange("A", &accepted.exchange_id).unwrap().unwrap().return_state, "delivered");
    let mut changed = body;
    changed.text = "changed".into();
    assert!(f.service.accept(src, changed).is_err());
}

/// rust-only: an answer that only looks like `[SILENT]` is no result, neither the asked Bot's nor the
/// final one (v0.75.0 bot-peers/service.ts, `isSilentReply`)
#[test]
fn an_answer_that_only_looks_silent_is_no_verified_result() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let accepted = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Check", "Verify")).unwrap();
    f.service.reconcile().unwrap();
    let asked = f.st.lock().unwrap().sent[0][2..].to_owned();
    f.reply("B", &asked, "[NO_UPDATE]");
    f.service.reconcile().unwrap();
    let result = f.service.exchange("A", &accepted.exchange_id).unwrap().unwrap().result.unwrap();
    assert_eq!(result.outcome, "failed");
    assert!(!result.text.contains("NO_UPDATE"), "{}", result.text);

    let returned = f.st.lock().unwrap().sent[1][2..].to_owned();
    f.reply("A", &returned, "(no update)");
    f.service.reconcile().unwrap();
    f.service.reconcile().unwrap();
    let state = f.st.lock().unwrap();
    assert_eq!((state.finals.len(), state.finals[0].status.as_str()), (1, "failed"));
    assert!(!state.finals[0].text.contains("no update"), "{}", state.finals[0].text);
}

/// ts: revocation aborts only its branch and protected Stop remains retryable after 24h without cancelling an unrelated input
#[test]
fn revocation_aborts_only_its_branch_and_protected_stop_remains_retryable_after_24h_without_cancelling_an_unrelated_input()
 {
    let mut f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let other = f.approve("A", "C");
    let a = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "B work", "Check B")).unwrap();
    let c = f.service.accept(f.source("A", None, "person2", false), req_msg(&other, "C work", "Check C")).unwrap();
    f.service.reconcile().unwrap();
    let (b_bind, c_bind) = {
        let g = f.st.lock().unwrap();
        let bk = g.sent.iter().find(|k| k.starts_with("B:")).unwrap().clone();
        let ck = g.sent.iter().find(|k| k.starts_with("C:")).unwrap().clone();
        (g.bindings.get(&bk).unwrap().clone(), g.bindings.get(&ck).unwrap().clone())
    };
    let orig_service = f.service.clone();
    let b_lease = orig_service.execution_lease(&b_bind).unwrap();
    let c_lease = orig_service.execution_lease(&c_bind).unwrap();

    f.st.lock().unwrap().records.insert(
        "B:unrelated-person".into(),
        BotPeerRuntimeReceipt {
            submission_id: "9999".into(),
            entry_id: Some("9998".into()),
            state: "queued".into(),
            text: None,
            result_entry_id: None,
            response_digest: None,
            truncated: None,
        },
    );
    f.st.lock().unwrap().stop_outcome = "uncertain".into();
    let detail = f.service.exchange("A", &a.exchange_id).unwrap().unwrap();
    let cmd = BotPeerStopMutation {
        bot_id: "A".into(),
        exchange_id: a.exchange_id.clone(),
        mutation_id: f.next_uuid(),
        expected_revision: detail.revision,
    };
    match f.service.stop("A", &a.exchange_id, cmd.clone(), &BotPeerLifetime::active()) {
        BotPeerStopResult::Ok { exchange, .. } => assert_eq!(exchange.last_stop.unwrap().state, "uncertain"),
        other => panic!("expected ok, got {other:?}"),
    }
    f.advance(86_400_001);
    f.reopen();
    match f.service.stop("A", &a.exchange_id, cmd, &BotPeerLifetime::active()) {
        BotPeerStopResult::Ok { replayed, .. } => assert!(replayed),
        other => panic!("expected replay ok, got {other:?}"),
    }
    assert_eq!(f.st.lock().unwrap().records.get("B:unrelated-person").unwrap().state, "queued");
    assert!(f.service.exchange("A", &c.exchange_id).unwrap().unwrap().result.is_none());

    let settings = orig_service.settings("A").unwrap();
    let p = settings.pairs.iter().find(|r| r.id == pair).unwrap();
    assert!(
        orig_service
            .mutate(
                "A",
                BotPeerMutation::Revoke {
                    bot_id: "A".into(),
                    mutation_id: f.next_uuid(),
                    expected_revision: settings.revision,
                    pair_id: p.id.clone(),
                    pair_revision: p.revision.clone(),
                },
                &BotPeerLifetime::active()
            )
            .is_ok()
    );
    assert!(b_lease.signal.aborted());
    assert!(!c_lease.signal.aborted());
    b_lease.release();
    c_lease.release();
}

/// ts: three hops are bounded before recipient admission; FYI never starts a model
#[test]
fn three_hops_are_bounded_before_recipient_admission_fyi_never_starts_a_model() {
    let f = ActorFixture::new();
    let ab = f.approve("A", "B");
    let bc = f.approve("B", "C");
    let cd = f.approve("C", "D");
    let de = f.approve("D", "E");
    let a = f.service.accept(f.source("A", None, "person1", false), req_msg(&ab, "one", "one")).unwrap();
    f.service.reconcile().unwrap();
    let b_bind = {
        let g = f.st.lock().unwrap();
        let k = g.sent.iter().find(|k| k.starts_with("B:")).unwrap();
        g.bindings.get(k).unwrap().clone()
    };
    let second = f.service.accept(f.source("B", Some(b_bind.clone()), "p", false), req_msg(&bc, "two", "two")).unwrap();
    f.service.reconcile().unwrap();
    let c_bind = {
        let g = f.st.lock().unwrap();
        let k = g.sent.iter().find(|k| k.starts_with("C:")).unwrap();
        g.bindings.get(k).unwrap().clone()
    };
    f.service.accept(f.source("C", Some(c_bind), "p", false), req_msg(&cd, "three", "three")).unwrap();
    f.service.reconcile().unwrap();
    let d_bind = {
        let g = f.st.lock().unwrap();
        let k = g.sent.iter().find(|k| k.starts_with("D:")).unwrap();
        g.bindings.get(k).unwrap().clone()
    };
    let err = f.service.accept(f.source("D", Some(d_bind), "p", false), req_msg(&de, "four", "four")).unwrap_err();
    assert!(err.contains("three-hop"), "{err}");

    f.service
        .accept(
            f.source("B", Some(b_bind), "p", false),
            BotPeerMessage {
                peer_id: ab,
                kind: "fyi".into(),
                title: "Status".into(),
                text: "Still checking".into(),
                exchange_id: Some(a.exchange_id),
            },
        )
        .unwrap();
    let count = f.st.lock().unwrap().sent.len();
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), count);
    assert!(f.service.exchanges("B").unwrap().exchanges.iter().any(|r| r.kind == "fyi"));
    assert_eq!(f.service.exchange("B", &second.exchange_id).unwrap().unwrap().direction, "sent");
}

/// ts: eight requests per root and eight unfinished inbound requests refuse before a ninth recipient effect
#[test]
fn eight_requests_per_root_and_eight_unfinished_inbound_requests_refuse_before_a_ninth_recipient_effect() {
    let f = ActorFixture::new();
    let mut pairs = HashMap::new();
    for bot in ["B", "C", "D", "E", "F", "G", "H", "I", "J"] {
        pairs.insert(bot, f.approve("A", bot));
    }
    for bot in ["B", "C", "D", "E", "F", "G", "H", "I"] {
        f.service
            .accept(f.source("A", None, "person1", false), req_msg(pairs.get(bot).unwrap(), bot, "Check detail"))
            .unwrap();
    }
    let err = f
        .service
        .accept(f.source("A", None, "person1", false), req_msg(pairs.get("J").unwrap(), "ninth", "No ninth"))
        .unwrap_err();
    assert!(err.contains("eight-request"), "{err}");
    assert_eq!(f.st.lock().unwrap().sent.len(), 0);

    let g = ActorFixture::new();
    let pair = g.approve("A", "B");
    for n in 0..8 {
        g.service
            .accept(
                g.source("A", None, &format!("person{n}"), false),
                req_msg(&pair, &format!("Work {n}"), "Independent task"),
            )
            .unwrap();
    }
    let err =
        g.service.accept(g.source("A", None, "person9", false), req_msg(&pair, "overflow", "No effect")).unwrap_err();
    assert!(err.contains("eight unfinished"), "{err}");
    assert_eq!(g.st.lock().unwrap().sent.len(), 0);
    assert_eq!(g.service.exchanges("B").unwrap().exchanges.len(), 8);
}

/// ts: an old exact Stop replays its own protected outcome after a later device decision
#[test]
fn an_old_exact_stop_replays_its_own_protected_outcome_after_a_later_device_decision() {
    let mut f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let accepted = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Check", "Verify")).unwrap();
    f.service.reconcile().unwrap();
    f.st.lock().unwrap().stop_outcome = "mixed_inputs".into();
    let row = f.service.exchange("A", &accepted.exchange_id).unwrap().unwrap();
    let first = BotPeerStopMutation {
        bot_id: "A".into(),
        exchange_id: row.id.clone(),
        mutation_id: f.next_uuid(),
        expected_revision: row.revision,
    };
    match f.service.stop("A", &row.id, first.clone(), &BotPeerLifetime::active()) {
        BotPeerStopResult::Ok { exchange, .. } => assert_eq!(exchange.last_stop.unwrap().state, "blocked"),
        other => panic!("expected blocked, got {other:?}"),
    }
    f.st.lock().unwrap().stop_outcome = "stopped".into();
    let latest = f.service.exchange("B", &row.id).unwrap().unwrap();
    let second = BotPeerStopMutation {
        bot_id: "B".into(),
        exchange_id: row.id.clone(),
        mutation_id: f.next_uuid(),
        expected_revision: latest.revision,
    };
    match f.service.stop("B", &row.id, second.clone(), &BotPeerLifetime::active()) {
        BotPeerStopResult::Ok { exchange, .. } => assert_eq!(exchange.last_stop.unwrap().state, "stopped"),
        other => panic!("expected stopped, got {other:?}"),
    }
    let count = f.st.lock().unwrap().stop_calls.len();
    f.reopen();
    match f.service.stop("A", &row.id, first.clone(), &BotPeerLifetime::active()) {
        BotPeerStopResult::Ok { exchange, .. } => {
            let ls = exchange.last_stop.unwrap();
            assert_eq!(ls.mutation_id, first.mutation_id);
            assert_eq!(ls.state, "blocked");
        }
        other => panic!("expected replay blocked, got {other:?}"),
    }
    assert_eq!(f.st.lock().unwrap().stop_calls.len(), count);
    assert_eq!(f.service.exchange("A", &row.id).unwrap().unwrap().last_stop.unwrap().mutation_id, second.mutation_id);
}

/// ts: 512 protected owner decisions refuse fresh Stop without evicting an unresolved Stop after 24 hours
#[test]
fn protected_owner_decisions_512_refuse_fresh_stop_without_evicting_an_unresolved_stop_after_24_hours() {
    let mut f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let one = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "One", "Verify one")).unwrap();
    let two = f.service.accept(f.source("A", None, "person2", false), req_msg(&pair, "Two", "Verify two")).unwrap();
    f.service.reconcile().unwrap();
    f.st.lock().unwrap().stop_outcome = "uncertain".into();
    let row = f.service.exchange("A", &one.exchange_id).unwrap().unwrap();
    let cmd = BotPeerStopMutation {
        bot_id: "A".into(),
        exchange_id: row.id.clone(),
        mutation_id: f.next_uuid(),
        expected_revision: row.revision,
    };
    assert!(matches!(
        f.service.stop("A", &row.id, cmd.clone(), &BotPeerLifetime::active()),
        BotPeerStopResult::Ok { .. }
    ));

    {
        let mut g = f.st.lock().unwrap();
        let mut parsed: Value = serde_json::from_str(g.doc.as_deref().unwrap()).unwrap();
        let receipts = parsed["receipts"].as_array_mut().unwrap();
        for n in 0..510u32 {
            let id = uuid(5000 + n);
            receipts.push(json!({
                "id": id,
                "signature": sha256_json(&json!(n)),
                "botId": "A",
                "expiresAt": 86_401_000
            }));
        }
        g.doc = Some(parsed.to_string());
    }
    let other = f.service.exchange("A", &two.exchange_id).unwrap().unwrap();
    match f.service.stop(
        "A",
        &other.id,
        BotPeerStopMutation {
            bot_id: "A".into(),
            exchange_id: other.id.clone(),
            mutation_id: f.next_uuid(),
            expected_revision: other.revision,
        },
        &BotPeerLifetime::active(),
    ) {
        BotPeerStopResult::Err { code, .. } => assert_eq!(code, "history_full"),
        other => panic!("expected history_full, got {other:?}"),
    }
    f.advance(86_400_001);
    f.reopen();
    match f.service.stop("A", &row.id, cmd.clone(), &BotPeerLifetime::active()) {
        BotPeerStopResult::Ok { replayed, exchange, .. } => {
            assert!(replayed);
            let ls = exchange.last_stop.unwrap();
            assert_eq!(ls.mutation_id, cmd.mutation_id);
            assert_eq!(ls.state, "uncertain");
        }
        other => panic!("expected replay ok, got {other:?}"),
    }
    assert!(f.service.exchange("A", &other.id).unwrap().unwrap().last_stop.is_none());
}

/// ts: a revoked pair aborts its active lease even when its successful publication response is lost
#[test]
fn a_revoked_pair_aborts_its_active_lease_even_when_its_successful_publication_response_is_lost() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Check", "Verify")).unwrap();
    f.service.reconcile().unwrap();
    let bind = {
        let g = f.st.lock().unwrap();
        g.bindings.get(&g.sent[0]).unwrap().clone()
    };
    let lease = f.service.execution_lease(&bind).unwrap();
    let current = f.service.settings("A").unwrap();
    let row = &current.pairs[0];
    f.st.lock().unwrap().lose_next = true;
    let res = f.service.mutate(
        "A",
        BotPeerMutation::Revoke {
            bot_id: "A".into(),
            mutation_id: f.next_uuid(),
            expected_revision: current.revision,
            pair_id: row.id.clone(),
            pair_revision: row.revision.clone(),
        },
        &BotPeerLifetime::active(),
    );
    assert!(!res.is_ok());
    assert!(f.service.settings("A").unwrap().pairs.is_empty());
    assert!(lease.signal.aborted());
    assert!(lease.revalidate().is_err());
    lease.release();
}

/// ts: reserved terminal capacity includes JSON-escaped provider text and honestly truncates it
#[test]
fn reserved_terminal_capacity_includes_json_escaped_provider_text_and_honestly_truncates_it() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let accepted = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Check", "Verify")).unwrap();
    f.service.reconcile().unwrap();
    let b_req = f.st.lock().unwrap().sent[0][2..].to_owned();
    f.reply("B", &b_req, &"\u{0001}".repeat(16_000));
    f.service.reconcile().unwrap();
    let detail = f.service.exchange("A", &accepted.exchange_id).unwrap().unwrap();
    let res = detail.result.unwrap();
    assert_eq!(res.outcome, "completed");
    assert!(res.truncated);
    assert!(serde_json::to_string(&res.text).unwrap().len() < 17_000);
    assert_eq!(f.st.lock().unwrap().sent.len(), 2);
}

/// ts: a pending request expires even while its initiating Bot is paused, without activating either Bot
#[test]
fn a_pending_request_expires_even_while_its_initiating_bot_is_paused_without_activating_either_bot() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let accepted = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Check", "Verify")).unwrap();
    {
        let mut g = f.st.lock().unwrap();
        g.states.insert("A".into(), "paused".into());
        g.states.insert("B".into(), "paused".into());
    }
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), 0);
    assert!(f.service.exchange("A", &accepted.exchange_id).unwrap().unwrap().result.is_none());
    f.advance(86_400_001);
    f.service.reconcile().unwrap();
    let expired = f.service.exchange("A", &accepted.exchange_id).unwrap().unwrap();
    assert_eq!(expired.state, "expired");
    assert_eq!(expired.result.unwrap().outcome, "expired");
    assert_eq!(f.st.lock().unwrap().sent.len(), 0);
    assert_eq!(expired.return_state, "waiting");
}

/// ts: retired final and passive rows never cross a recreated Bot identity, while the live counterpart can settle
#[test]
fn retired_final_and_passive_rows_never_cross_a_recreated_bot_identity_while_the_live_counterpart_can_settle() {
    let mut f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let accepted = f
        .service
        .accept(f.source("A", None, "person1", false), req_msg(&pair, "Private task", "Old private request"))
        .unwrap();
    f.service.reconcile().unwrap();
    let b_req = f.st.lock().unwrap().sent.iter().find(|r| r.starts_with("B:")).unwrap()[2..].to_owned();
    f.reply("B", &b_req, "Old confidential result");
    f.service.reconcile().unwrap();
    let a_ret = f.st.lock().unwrap().sent.iter().find(|r| r.starts_with("A:")).unwrap()[2..].to_owned();
    f.reply("A", &a_ret, "Old confidential final");
    let a_rows = f.st.lock().unwrap().rows.iter().filter(|r| r.starts_with("A:")).count();

    f.service.forget_bot("A").unwrap();
    f.st.lock().unwrap().bots.get_mut("A").unwrap().incarnation = "new-inc-A".into();
    f.reopen();
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().finals.len(), 0);
    assert_eq!(f.st.lock().unwrap().rows.iter().filter(|r| r.starts_with("A:")).count(), a_rows);
    assert!(f.service.exchanges("A").unwrap().exchanges.is_empty());
    assert_eq!(
        f.service.exchange("B", &accepted.exchange_id).unwrap().unwrap().result.unwrap().text,
        "Old confidential result"
    );
    assert!(f.service.evidence("B", &accepted.exchange_id, "source").unwrap().is_none());
    assert!(!f.service.owns_final("A", "person1").unwrap());
}

/// ts: a final that awaited its host is fenced if that Bot retires before publication
#[test]
fn a_final_that_awaited_its_host_is_fenced_if_that_bot_retires_before_publication() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Private task", "Old request")).unwrap();
    f.service.reconcile().unwrap();
    let b_req = f.st.lock().unwrap().sent[0][2..].to_owned();
    f.reply("B", &b_req, "Verified old result");
    f.service.reconcile().unwrap();
    let a_ret = f.st.lock().unwrap().sent[1][2..].to_owned();
    f.reply("A", &a_ret, "Verified old final");

    let crossed = Arc::new(AtomicBool::new(false));
    let c_c = crossed.clone();
    let svc_c = f.service.clone();
    let st_c = f.st.clone();
    f.st.lock().unwrap().final_hook = Some(Arc::new(move |_input, pub_g| {
        if !c_c.swap(true, Ordering::SeqCst) {
            svc_c.forget_bot("A")?;
            st_c.lock().unwrap().bots.get_mut("A").unwrap().incarnation = "new-inc-A".into();
        }
        if let Some(p) = pub_g {
            p.assert_current()?;
        }
        Ok(())
    }));
    f.service.reconcile().unwrap();
    assert!(crossed.load(Ordering::SeqCst));
    assert_eq!(f.st.lock().unwrap().finals.len(), 0);
    assert!(f.service.exchanges("A").unwrap().exchanges.is_empty());
}

/// ts: replacement recipients receive no delayed metadata, evidence, linked Stop or input from an old exchange
#[test]
fn replacement_recipients_receive_no_delayed_metadata_evidence_linked_stop_or_input_from_an_old_exchange() {
    let mut f = ActorFixture::new();
    let pair = f.approve("A", "B");
    let accepted =
        f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Private task", "Old request")).unwrap();
    let crossed = Arc::new(AtomicBool::new(false));
    let c_c = crossed.clone();
    let st_c = f.st.clone();
    f.st.lock().unwrap().row_hook = Some(Arc::new(move |bot, _| {
        if bot == "B" && !c_c.swap(true, Ordering::SeqCst) {
            st_c.lock().unwrap().bots.get_mut("B").unwrap().incarnation = "new-inc-B".into();
        }
    }));
    f.service.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().sent.len(), 1);
    f.st.lock().unwrap().bots.get_mut("B").unwrap().incarnation = "new-inc-B".into();
    let (b_rows, stops, b_sent) = {
        let g = f.st.lock().unwrap();
        (
            g.rows.iter().filter(|r| r.starts_with("B:")).count(),
            g.stop_calls.len(),
            g.sent.iter().filter(|r| r.starts_with("B:")).count(),
        )
    };
    f.reopen();
    f.service.reconcile().unwrap();
    {
        let g = f.st.lock().unwrap();
        assert_eq!(g.rows.iter().filter(|r| r.starts_with("B:")).count(), b_rows);
        assert_eq!(g.stop_calls.len(), stops);
        assert_eq!(g.sent.iter().filter(|r| r.starts_with("B:")).count(), b_sent);
    }
    assert!(f.service.exchanges("B").unwrap().exchanges.is_empty());
    assert!(f.service.evidence("A", &accepted.exchange_id, "result").unwrap().is_none());
}

/// ts: full retained exchange history refuses before reserving another linked item and remains readable
#[test]
fn full_retained_exchange_history_refuses_before_reserving_another_linked_item_and_remains_readable() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Past task", "Past work")).unwrap();
    let bytes = {
        let mut g = f.st.lock().unwrap();
        let mut saved: Value = serde_json::from_str(g.doc.as_deref().unwrap()).unwrap();
        let template = saved["exchanges"][0].clone();
        let root_tmpl = saved["roots"][0].clone();
        let mut roots = Vec::new();
        let mut exchanges = Vec::new();
        for group in 0..32usize {
            let root_id = format!("history-root-{group}");
            let first = format!("history-{group}-0");
            let mut src = root_tmpl["source"].clone();
            src["requestId"] = json!(format!("past-person-{group}"));
            let mut r = root_tmpl.clone();
            r["id"] = json!(root_id);
            r["source"] = src.clone();
            r["firstExchangeId"] = json!(first);
            r["count"] = json!(1);
            r["interim"] = json!(31);
            r["closed"] = json!(true);
            r["finalReserve"] = json!("");
            r["final"] = json!({ "text": "Past final", "status": "succeeded", "submitted": true, "at": 1000, "exchangeId": first });
            roots.push(r);
            for n in 0..32usize {
                let id = format!("history-{group}-{n}");
                let is_req = n == 0;
                let mut ex = template.clone();
                ex["id"] = json!(id);
                ex["operationKey"] = json!(sha256_json(&json!(format!("past-op-{id}"))));
                ex["signature"] = json!(sha256_json(&json!(format!("past-sig-{id}"))));
                ex["rootId"] = json!(root_id);
                ex["source"] = src.clone();
                ex["title"] = json!("Past");
                ex["text"] = json!("Past");
                ex["kind"] = json!(if is_req { "request" } else { "fyi" });
                ex["state"] = json!("completed");
                ex["terminalReserve"] = json!("");
                ex["delivery"] = json!({ "id": format!("delivery-{id}"), "requestId": format!("peer:delivery-{id}"), "state": "delivered" });
                ex["returning"] = json!({ "id": format!("return-{id}"), "requestId": format!("peer:return-{id}"), "state": "delivered" });
                if is_req {
                    ex["result"] =
                        json!({ "outcome": "completed", "text": "Past", "truncated": false, "createdAt": 1000 });
                }
                exchanges.push(ex);
            }
        }
        saved["roots"] = Value::Array(roots);
        saved["exchanges"] = Value::Array(exchanges);
        let s = saved.to_string();
        g.doc = Some(s.clone());
        g.reserve_count = 0;
        s
    };
    let err =
        f.service.accept(f.source("A", None, "new-person", false), req_msg(&pair, "New task", "Refuse")).unwrap_err();
    assert!(err.contains("history is full"), "{err}");
    assert_eq!(f.st.lock().unwrap().reserve_count, 0);
    assert_eq!(f.st.lock().unwrap().doc.as_deref(), Some(bytes.as_str()));
    assert_eq!(f.service.exchanges("A").unwrap().exchanges.len(), 128);
    assert_eq!(f.service.settings("A").unwrap().pairs.len(), 1);
    assert_eq!(f.st.lock().unwrap().sent.len(), 0);
}

struct FunnelHarness {
    _tmp: TempDir,
    profile_dir: std::path::PathBuf,
    channels: Arc<Mutex<Vec<String>>>,
    fail_mac: Arc<AtomicBool>,
    log: BotDeliveryLog,
    funnel: BotDeliveryFunnel,
    pair: String,
    mode: &'static str,
}

impl FunnelHarness {
    fn new(f: &mut ActorFixture, mode: &'static str) -> Self {
        let tmp = TempDir::new().unwrap();
        let profile_dir = tmp.path().to_path_buf();
        let channels: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let fail_mac = Arc::new(AtomicBool::new(false));
        let log = Self::open_log(profile_dir.clone(), f.clock.clone());
        let funnel = Self::build_funnel(
            &f.service,
            log.clone(),
            f.clock.clone(),
            channels.clone(),
            fail_mac.clone(),
            mode,
            None,
        );
        let funnel_c = funnel.clone();
        f.st.lock().unwrap().final_hook = Some(Arc::new(move |input, pub_g| {
            let guard: Option<Arc<dyn BotDeliveryPublication>> = pub_g.map(|p| {
                let p_c = p.clone();
                Arc::new(FnPublication::new(Some(p.incarnation.clone()), move || p_c.assert_current()))
                    as Arc<dyn BotDeliveryPublication>
            });
            funnel_c
                .deliver(&BotDeliveryInput {
                    bot_id: input.bot_id.clone(),
                    class: BotDeliveryClass::PeerResult,
                    required_capability: None,
                    dedupe_key: format!("peer-root:{}", input.root_id),
                    request_id: Some(input.root_id.clone()),
                    title: input.title.clone(),
                    body: input.text.clone(),
                    status: input.status.clone(),
                    routine_task: None,
                    chat_id: None,
                    quiet: if input.quiet { Some(true) } else { None },
                    publication: guard,
                })
                .map(|_| ())
        }));
        let pair = f.approve("A", "B");
        Self { _tmp: tmp, profile_dir, channels, fail_mac, log, funnel, pair, mode }
    }

    fn open_log(dir: std::path::PathBuf, clock: Arc<AtomicI64>) -> BotDeliveryLog {
        BotDeliveryLog::new(Arc::new(move || dir.clone()), Arc::new(move || clock.load(Ordering::SeqCst)))
    }

    fn build_funnel(
        svc: &BotPeerService,
        log: BotDeliveryLog,
        clock: Arc<AtomicI64>,
        channels: Arc<Mutex<Vec<String>>>,
        fail_mac: Arc<AtomicBool>,
        mode: &'static str,
        settle_override: Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
    ) -> BotDeliveryFunnel {
        let s1 = svc.clone();
        let s2 = svc.clone();
        let s3 = svc.clone();
        let ch1 = channels;
        let fm = fail_mac;
        let mode_s = mode;
        struct ModeGate(&'static str);
        impl BotDeliveryFunnelGate for ModeGate {
            fn decide(&self, _: &BotDeliveryInput, _: i64) -> Result<BotDeliveryDecision, String> {
                if self.0 == "suppress" {
                    Ok(BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "daily-limit-note".into() })
                } else {
                    Ok(BotDeliveryDecision::Defer { until: 2_000 })
                }
            }
        }
        BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
            log,
            gate: Arc::new(ModeGate(mode_s)),
            now: Arc::new(move || clock.load(Ordering::SeqCst)),
            mac: Arc::new(move |_| {
                if fm.load(Ordering::SeqCst) {
                    return Err("Temporary Mac banner failure".into());
                }
                ch1.lock().unwrap().push("mac".into());
                Ok(())
            }),
            owns_peer_final: None,
            peer_publication: Some(Arc::new(move |bot, root| {
                Ok(s1.final_publication(bot, root)?.map(|p| {
                    Arc::new(FnPublication::new(Some(p.incarnation.clone()), move || p.assert_current()))
                        as Arc<dyn BotDeliveryPublication>
                }))
            })),
            peer_settled: Some(match settle_override {
                Some(ov) => ov,
                None => Arc::new(move |bot, root| s2.settle_final_publication(bot, root)),
            }),
            peer_pending: Some(Arc::new(move |bot, root| s3.retain_final_publication(bot, root))),
            bot_name: None,
            in_front: None,
            push: None,
        })
    }

    fn complete(&self, f: &ActorFixture, request_id: &str) -> aiden_bots::delivery::BotDeliveryRow {
        let src = f.source("A", None, request_id, self.mode == "quiet");
        f.service.accept(src, req_msg(&self.pair, "Check", "Verify")).unwrap();
        f.service.reconcile().unwrap();
        let b_req = f.st.lock().unwrap().sent.iter().rfind(|r| r.starts_with("B:")).unwrap()[2..].to_owned();
        f.reply("B", &b_req, "Verified B");
        f.service.reconcile().unwrap();
        let a_ret = f.st.lock().unwrap().sent.iter().rfind(|r| r.starts_with("A:")).unwrap()[2..].to_owned();
        f.reply("A", &a_ret, "Verified final");
        f.service.reconcile().unwrap();
        self.log.list("A").unwrap().into_iter().next().unwrap()
    }

    fn reopen(
        &mut self,
        f: &mut ActorFixture,
        settle_override: Option<Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>>,
    ) {
        f.reopen();
        self.log = Self::open_log(self.profile_dir.clone(), f.clock.clone());
        self.funnel = Self::build_funnel(
            &f.service,
            self.log.clone(),
            f.clock.clone(),
            self.channels.clone(),
            self.fail_mac.clone(),
            self.mode,
            settle_override,
        );
    }
}

fn run_delayed_or_partial_final_proof(partial: bool) {
    let mut f = ActorFixture::new();
    let mut d = FunnelHarness::new(&mut f, "defer");
    let first = d.complete(&f, "first-person");
    assert!(first.sent_at.is_none());
    if partial {
        d.fail_mac.store(true, Ordering::SeqCst);
        d.funnel.flush(2_000).unwrap();
        assert!(d.channels.lock().unwrap().is_empty());
    }
    f.advance(86_400_001);
    f.service.accept(f.source("A", None, "next-person", false), req_msg(&d.pair, "Next", "Next work")).unwrap();
    let state: Value = serde_json::from_str(f.st.lock().unwrap().doc.as_deref().unwrap()).unwrap();
    let root_id = first.request_id.as_deref().unwrap();
    assert!(!state["roots"].as_array().unwrap().iter().any(|r| r["id"] == root_id));
    assert!(f.service.final_publication("A", root_id).unwrap().is_some());
    let proof = state["publications"].as_array().unwrap().iter().find(|p| p["rootId"] == root_id).unwrap();
    let mut keys: Vec<&String> = proof.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, vec!["botId", "incarnation", "rootId"]);

    d.fail_mac.store(false, Ordering::SeqCst);
    d.reopen(&mut f, None);
    d.funnel.flush(86_401_001).unwrap();
    assert_eq!(*d.channels.lock().unwrap(), vec!["mac"]);
    d.funnel.flush(86_401_001).unwrap();
    assert_eq!(d.channels.lock().unwrap().len(), 1);

    f.service.accept(f.source("A", None, "later-person", false), req_msg(&d.pair, "Later", "Later work")).unwrap();
    assert!(f.service.final_publication("A", root_id).unwrap().is_none());
}

/// ts: a ${partial?"partially sent":"delayed"} final retains only passive proof after root pruning and settles once after restart
#[test]
fn a_delayed_final_retains_only_passive_proof_after_root_pruning_and_settles_once_after_restart() {
    run_delayed_or_partial_final_proof(false);
}

/// ts: a ${partial?"partially sent":"delayed"} final retains only passive proof after root pruning and settles once after restart
#[test]
fn a_partially_sent_final_retains_only_passive_proof_after_root_pruning_and_settles_once_after_restart() {
    run_delayed_or_partial_final_proof(true);
}

/// ts: a completed multi-root digest recovers its proof settlement without resending channels
#[test]
fn a_completed_multi_root_digest_recovers_its_proof_settlement_without_resending_channels() {
    let mut f = ActorFixture::new();
    let mut d = FunnelHarness::new(&mut f, "defer");
    let first = d.complete(&f, "one-person");
    let second = d.complete(&f, "two-person");
    f.advance(86_400_001);
    f.service.accept(f.source("A", None, "next-person", false), req_msg(&d.pair, "Next", "Next")).unwrap();

    let acks = Arc::new(AtomicUsize::new(0));
    let svc_c = f.service.clone();
    let a_c = acks.clone();
    d.reopen(
        &mut f,
        Some(Arc::new(move |bot, root| {
            if a_c.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                return Err("crash after durable delivery stamps".into());
            }
            svc_c.settle_final_publication(bot, root)
        })),
    );
    d.funnel.flush(86_401_001).unwrap();
    assert_eq!(*d.channels.lock().unwrap(), vec!["mac"]);

    d.reopen(&mut f, None);
    f.service
        .accept(f.source("A", None, "after-crash-person", false), req_msg(&d.pair, "After crash", "Prune"))
        .unwrap();
    d.funnel.flush(86_401_001).unwrap();
    assert_eq!(d.channels.lock().unwrap().len(), 1);
    let saved: Value = serde_json::from_str(f.st.lock().unwrap().doc.as_deref().unwrap()).unwrap();
    for root_id in [first.request_id.as_deref().unwrap(), second.request_id.as_deref().unwrap()] {
        let rec = saved["publications"].as_array().and_then(|arr| arr.iter().find(|r| r["rootId"] == root_id));
        assert!(rec.is_none() || rec.unwrap()["settledAt"].is_i64());
    }
}

/// ts: pruned pending-final proof still refuses a retired or replacement Bot
#[test]
fn pruned_pending_final_proof_still_refuses_a_retired_or_replacement_bot() {
    let mut f = ActorFixture::new();
    let mut d = FunnelHarness::new(&mut f, "defer");
    let first = d.complete(&f, "old-person");
    f.advance(86_400_001);
    f.service.accept(f.source("A", None, "next-person", false), req_msg(&d.pair, "Next", "Next")).unwrap();
    f.service.forget_bot("A").unwrap();
    f.st.lock().unwrap().bots.get_mut("A").unwrap().incarnation = "replacement-A".into();
    d.reopen(&mut f, None);
    d.funnel.flush(86_401_001).unwrap();
    assert!(d.channels.lock().unwrap().is_empty());
    assert!(f.service.final_publication("A", first.request_id.as_deref().unwrap()).unwrap().is_none());
}

/// ts: 512 pending passive proofs never expire or confer execution and refuse before another root effect
#[test]
fn pending_passive_proofs_512_never_expire_or_confer_execution_and_refuse_before_another_root_effect() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    {
        let mut g = f.st.lock().unwrap();
        let mut saved: Value = serde_json::from_str(g.doc.as_deref().unwrap()).unwrap();
        let pubs: Vec<Value> =
            (0..512).map(|n| json!({ "rootId": format!("owed-{n}"), "botId": "A", "incarnation": "inc-A" })).collect();
        saved["publications"] = Value::Array(pubs);
        g.doc = Some(saved.to_string());
        g.reserve_count = 0;
    }
    f.advance(86_400_001);
    let err = f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "New", "No room")).unwrap_err();
    assert!(err.contains("Pending peer deliveries"), "{err}");
    assert_eq!(f.st.lock().unwrap().reserve_count, 0);
    assert_eq!(f.st.lock().unwrap().sent.len(), 0);
    assert!(f.service.exchanges("A").unwrap().exchanges.is_empty());

    let guard = f.service.final_publication("A", "owed-511").unwrap().unwrap();
    guard.assert_current().unwrap();
    let saved: Value = serde_json::from_str(f.st.lock().unwrap().doc.as_deref().unwrap()).unwrap();
    assert_eq!(saved["publications"].as_array().unwrap().len(), 512);

    f.service.settle_final_publication("A", "owed-0").unwrap();
    f.service.accept(f.source("A", None, "new-person", false), req_msg(&pair, "New", "One settled slot")).unwrap();
    assert_eq!(f.st.lock().unwrap().reserve_count, 1);
    assert!(f.service.final_publication("A", "owed-511").unwrap().is_some());
    assert!(f.service.final_publication("A", "owed-0").unwrap().is_none());
}

/// ts: quiet final proofs settle without channels and prune with completed history
#[test]
fn quiet_final_proofs_settle_without_channels_and_prune_with_completed_history() {
    let mut f = ActorFixture::new();
    let mut d = FunnelHarness::new(&mut f, "quiet");
    let first = d.complete(&f, "quiet-person");
    assert!(d.channels.lock().unwrap().is_empty());
    f.advance(86_400_001);
    f.service.accept(f.source("A", None, "next-person", false), req_msg(&d.pair, "Next", "Next")).unwrap();
    assert!(f.service.final_publication("A", first.request_id.as_deref().unwrap()).unwrap().is_none());
    d.reopen(&mut f, None);
    d.funnel.flush(86_401_001).unwrap();
    assert!(d.channels.lock().unwrap().is_empty());
}

fn run_suppressed_final_proof(retire: bool) {
    let mut f = ActorFixture::new();
    let mut d = FunnelHarness::new(&mut f, "suppress");
    d.fail_mac.store(true, Ordering::SeqCst);
    let first = d.complete(&f, "capped-person");
    assert!(first.suppressed);
    assert!(d.channels.lock().unwrap().is_empty());
    let root_id = first.request_id.as_deref().unwrap();
    let initial: Value = serde_json::from_str(f.st.lock().unwrap().doc.as_deref().unwrap()).unwrap();
    let proof = initial["publications"].as_array().unwrap().iter().find(|r| r["rootId"] == root_id).unwrap();
    assert!(proof.get("settledAt").is_none());

    f.advance(86_400_001);
    f.service.accept(f.source("A", None, "after-cap-person", false), req_msg(&d.pair, "Later", "Prune")).unwrap();
    let after: Value = serde_json::from_str(f.st.lock().unwrap().doc.as_deref().unwrap()).unwrap();
    assert!(!after["roots"].as_array().unwrap().iter().any(|r| r["id"] == root_id));
    assert!(f.service.final_publication("A", root_id).unwrap().is_some());

    if retire {
        f.service.forget_bot("A").unwrap();
        f.st.lock().unwrap().bots.get_mut("A").unwrap().incarnation = "recreated-A".into();
    }
    d.fail_mac.store(false, Ordering::SeqCst);
    d.reopen(&mut f, None);
    d.funnel.flush(86_401_001).unwrap();
    assert_eq!(*d.channels.lock().unwrap(), if retire { Vec::<String>::new() } else { vec!["mac".to_owned()] });
    if !retire {
        d.funnel.flush(86_401_001).unwrap();
        assert_eq!(d.channels.lock().unwrap().len(), 1);
        let rows = d.log.list("A").unwrap();
        assert!(
            rows.iter()
                .filter(|r| r.peer_root_ids.as_ref().is_some_and(|ids| ids.iter().any(|id| id == root_id)))
                .all(|r| r.peer_settled_at.is_some())
        );
    }
}

/// ts: a suppressed final keeps its owed cap-note proof across pruning and ${retire?"refuses recreation":"finishes after restart"}
#[test]
fn a_suppressed_final_keeps_its_owed_cap_note_proof_across_pruning_and_finishes_after_restart() {
    run_suppressed_final_proof(false);
}

/// ts: a suppressed final keeps its owed cap-note proof across pruning and ${retire?"refuses recreation":"finishes after restart"}
#[test]
fn a_suppressed_final_keeps_its_owed_cap_note_proof_across_pruning_and_refuses_recreation() {
    run_suppressed_final_proof(true);
}

/// ts: reconcile reports outstanding peer work until the authentic final settles, so the host can park when idle
#[test]
fn reconcile_reports_outstanding_peer_work_until_the_authentic_final_settles_so_the_host_can_park_when_idle() {
    let f = ActorFixture::new();
    let pair = f.approve("A", "B");
    assert!(f.service.reconcile().unwrap());
    f.service.accept(f.source("A", None, "person1", false), req_msg(&pair, "Check", "Verify")).unwrap();
    assert!(!f.service.reconcile().unwrap());
    let b_req = f.st.lock().unwrap().sent[0][2..].to_owned();
    f.reply("B", &b_req, "Verified with evidence");
    assert!(!f.service.reconcile().unwrap());
    let a_ret = f.st.lock().unwrap().sent[1][2..].to_owned();
    f.reply("A", &a_ret, "The release is verified.");
    f.service.reconcile().unwrap();
    assert!(f.service.reconcile().unwrap());
    assert_eq!(f.st.lock().unwrap().finals.len(), 1);
}
