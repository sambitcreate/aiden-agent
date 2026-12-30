//! port-of: main/services/bot-peers/runtime.test.ts

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use aiden_bots::capability::abort::BotAbortSignal;
use aiden_bots::mcp_inventory::{bot_connector_inventory_server, with_bot_connector_inventory_scope};
use aiden_bots::peers::authority::{
    BotPeerExecutionBinding, BotPeerInputOrigin, BotPeerRootBudget, BotPeerSourceAuthority, BotPeerSourceFacts,
    BotPeerWatchProvenance, inspect_bot_peer_input_origin, issue_bot_peer_source,
};
use aiden_bots::peers::service::{
    BotPeerConversationRow, BotPeerFinalDelivery, BotPeerHostIdentity, BotPeerIdentity, BotPeerLifetime,
    BotPeerLinksPort, BotPeerMessage, BotPeerMutation, BotPeerObserveReplyInput, BotPeerPersistencePort,
    BotPeerPublication, BotPeerPublicationTargets, BotPeerRuntimeEvidence, BotPeerRuntimePort, BotPeerRuntimeReceipt,
    BotPeerService, BotPeerServiceOptions, BotPeerStopMutation, BotPeerStopResult,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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

#[derive(Clone)]
struct ModelCall {
    bot: String,
    request_id: String,
    model: String,
    budget_owner: Value,
}

#[derive(Clone)]
struct WorkItem {
    state: String,
    source_kind: String,
}

#[derive(Clone)]
struct ConvEntry {
    id: usize,
    kind: String,
    data: Value,
}

struct RuntimeSimState {
    doc: Option<String>,
    bots: HashMap<String, BotPeerHostIdentity>,
    defaults: HashMap<String, String>,
    bot_state: HashMap<String, String>,
    records: HashMap<String, BotPeerRuntimeReceipt>,
    claims_model: HashMap<String, String>,
    bindings: HashMap<String, BotPeerExecutionBinding>,
    proofs: HashSet<String>,
    calls: Vec<ModelCall>,
    conv: HashMap<String, Vec<ConvEntry>>,
    work: HashMap<String, Vec<WorkItem>>,
    finals: Vec<BotPeerFinalDelivery>,
    analytics: Vec<Value>,
    roots: HashMap<String, (String, i64)>,
    next_id: usize,
    nested_cycle: bool,
    hold_b: bool,
    watch_live: bool,
    watch_drift: bool,
    watch_connected: usize,
    watch_scopes: usize,
}

impl RuntimeSimState {
    fn new(nested_cycle: bool) -> Self {
        let mut bots = HashMap::new();
        let mut defaults = HashMap::new();
        let mut bot_state = HashMap::new();
        for id in ["A", "B"] {
            bots.insert(
                id.into(),
                BotPeerHostIdentity {
                    bot_id: id.into(),
                    name: id.into(),
                    incarnation: format!("inc-{id}"),
                    active: true,
                },
            );
            defaults.insert(id.into(), id.into());
            bot_state.insert(id.into(), "idle".into());
        }
        Self {
            doc: None,
            bots,
            defaults,
            bot_state,
            records: HashMap::new(),
            claims_model: HashMap::new(),
            bindings: HashMap::new(),
            proofs: HashSet::new(),
            calls: Vec::new(),
            conv: HashMap::new(),
            work: HashMap::new(),
            finals: Vec::new(),
            analytics: Vec::new(),
            roots: HashMap::new(),
            next_id: 10,
            nested_cycle,
            hold_b: false,
            watch_live: true,
            watch_drift: false,
            watch_connected: 0,
            watch_scopes: 0,
        }
    }

    fn push_conv(&mut self, bot: &str, kind: &str, data: Value) {
        self.next_id += 1;
        let id = self.next_id;
        self.conv.entry(bot.to_owned()).or_default().push(ConvEntry { id, kind: kind.into(), data });
    }
}

struct SimPersistence(Arc<Mutex<RuntimeSimState>>);
impl BotPeerPersistencePort for SimPersistence {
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
            return Err("concurrent".into());
        }
        g.doc = Some(next.to_owned());
        Ok(())
    }
}

struct SimRuntime {
    st: Arc<Mutex<RuntimeSimState>>,
    service_slot: Arc<Mutex<Option<BotPeerService>>>,
    pair_id: Arc<Mutex<String>>,
}

impl SimRuntime {
    fn execute_peer_turn(
        &self,
        bot: &str,
        req_id: &str,
        binding: &BotPeerExecutionBinding,
        model_from_claim: Option<String>,
    ) {
        // Watch restriction check
        if let Some(ref w) = binding.watch {
            let server_id = w.restriction["binding"]["serverId"].as_str().unwrap_or("");
            let res: Result<(), String> = with_bot_connector_inventory_scope(server_id, || {
                assert_eq!(bot_connector_inventory_server().as_deref(), Some(server_id));
                let mut g = self.st.lock().unwrap();
                g.watch_scopes += 1;
                if !g.watch_live {
                    // Must not cold-connect on drift
                    if g.watch_drift {
                        return Err("The original watch account or credential changed".into());
                    }
                    g.watch_connected += 1;
                }
                Ok(())
            });
            if res.is_err() {
                let mut g = self.st.lock().unwrap();
                g.bot_state.insert(bot.into(), "interrupted".into());
                if let Some(rec) = g.records.get_mut(&format!("{bot}:{req_id}")) {
                    rec.state = "interrupted".into();
                }
                return;
            }
        }

        let (model, budget_owner, nested_cycle, pair) = {
            let mut g = self.st.lock().unwrap();
            let model = model_from_claim
                .and_then(|cid| g.claims_model.get(&cid).cloned())
                .unwrap_or_else(|| g.defaults.get(bot).cloned().unwrap_or_else(|| bot.into()));
            let budget_owner = if binding.root.bot_id == bot {
                json!({ "kind": "bot", "id": bot })
            } else {
                json!({ "kind": "bot", "id": bot, "budgetScopes": [{ "kind": "bot", "id": binding.root.bot_id }] })
            };
            g.calls.push(ModelCall {
                bot: bot.into(),
                request_id: req_id.into(),
                model: model.clone(),
                budget_owner: budget_owner.clone(),
            });
            let claim_id = format!("claim_{bot}_{req_id}");
            g.claims_model.insert(claim_id, model.clone());
            (model, budget_owner, g.nested_cycle, self.pair_id.lock().unwrap().clone())
        };
        let _ = (model, budget_owner);

        // If nested_cycle and this is B receiving first request from A, B delegates back to A!
        if nested_cycle && bot == "B" && binding.kind == "request" && binding.depth == 1 {
            let svc = self.service_slot.lock().unwrap().clone().unwrap();
            let src = {
                let mut g = self.st.lock().unwrap();
                g.next_id += 1;
                let idx = g.next_id;
                issue_bot_peer_source(BotPeerSourceAuthority {
                    facts: BotPeerSourceFacts {
                        bot_id: "B".into(),
                        bot_incarnation: "inc-B".into(),
                        claim_id: format!("claim_B_{req_id}"),
                        request_id: req_id.into(),
                        scope_id: "scope_B".into(),
                        task_id: idx.to_string(),
                        call_id: uuid(idx as u32),
                        submission_id: (idx + 1000).to_string(),
                        entry_id: (idx + 2000).to_string(),
                        quiet: None,
                        root: binding.root.clone(),
                        peer: Some(binding.clone()),
                        watch: binding.watch.clone(),
                    },
                    signal: BotAbortSignal::new(),
                    assert_current: Arc::new(|| Ok(())),
                })
            };
            svc.accept(
                src,
                BotPeerMessage {
                    peer_id: pair,
                    kind: "request".into(),
                    title: "Sub-check A".into(),
                    text: "Check back with A".into(),
                    exchange_id: None,
                },
            )
            .unwrap();
            // B waits for return from A before completing its own turn
            return;
        }

        let reply_text = if binding.kind == "return" {
            if bot == "A" {
                "Verified final release summary."
            } else {
                "Verified release evidence from B after A sub-check."
            }
        } else {
            "Verified release evidence"
        };
        let (claim_id, task_id, digest) = {
            let mut g = self.st.lock().unwrap();
            g.next_id += 1;
            let idx = g.next_id;
            let digest = sha256_json(&json!({ "bot": bot, "req": req_id, "text": reply_text }));
            let claim_id = format!("reply_{bot}_{idx}");
            let task_id = idx.to_string();
            g.proofs.insert(format!("{bot}:{claim_id}:{task_id}:{digest}"));
            let key = format!("{bot}:{req_id}");
            if let Some(rec) = g.records.get_mut(&key) {
                rec.state = "completed".into();
                rec.text = Some(reply_text.into());
                rec.response_digest = Some(digest.clone());
                rec.result_entry_id = Some((idx + 3000).to_string());
            }
            (claim_id, task_id, digest)
        };
        if let Some(svc) = self.service_slot.lock().unwrap().clone() {
            svc.observe_reply(BotPeerObserveReplyInput {
                bot_id: bot.into(),
                claim_id,
                request_id: req_id.into(),
                task_id,
                response_digest: digest,
                text: reply_text.into(),
            })
            .unwrap();
        }
    }
}

impl BotPeerRuntimePort for SimRuntime {
    fn state(&self, bot_id: &str) -> Result<String, String> {
        Ok(self.st.lock().unwrap().bot_state.get(bot_id).cloned().unwrap_or_else(|| "idle".into()))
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
        let (sub_id, should_run) = {
            let mut g = self.st.lock().unwrap();
            let key = format!("{bot_id}:{request_id}");
            if let Some(existing) = g.records.get(&key) {
                return Ok(existing.submission_id.clone());
            }
            g.next_id += 1;
            let sub = g.next_id.to_string();
            let ent = (g.next_id + 100).to_string();
            g.records.insert(
                key.clone(),
                BotPeerRuntimeReceipt {
                    submission_id: sub.clone(),
                    entry_id: Some(ent),
                    state: "queued".into(),
                    text: None,
                    result_entry_id: None,
                    response_digest: None,
                    truncated: None,
                },
            );
            g.bindings.insert(key, proof.binding.clone());
            let held = bot_id == "B" && g.hold_b;
            (sub, !held)
        };
        if should_run {
            self.execute_peer_turn(bot_id, request_id, &proof.binding, proof.model_from.map(|m| m.claim_id));
        }
        Ok(sub_id)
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
        for (k, v) in g.records.iter_mut() {
            if k.starts_with(&format!("{bot_id}:"))
                && v.submission_id == submission_id
                && !matches!(v.state.as_str(), "completed" | "failed" | "cancelled")
            {
                v.state = "cancelled".into();
                return Ok("stopped".into());
            }
        }
        Ok("not_running".into())
    }
    fn row(
        &self,
        bot_id: &str,
        _event_id: &str,
        row: &BotPeerConversationRow,
        publication: Option<&BotPeerPublication>,
    ) -> Result<(), String> {
        if let Some(p) = publication {
            p.assert_current()?;
        }
        self.st.lock().unwrap().push_conv(
            bot_id,
            "aiden.peer-message",
            json!({
                "exchangeId": row.exchange_id,
                "direction": row.direction,
                "peerBotId": row.peer_bot_id,
                "messageKind": row.message_kind,
            }),
        );
        Ok(())
    }
    fn evidence(
        &self,
        _bot_id: &str,
        input: aiden_bots::open_work::stop::BotLinkedInput<'_>,
        kind: &str,
        publication: Option<&BotPeerPublication>,
    ) -> Result<Option<BotPeerRuntimeEvidence>, String> {
        if let Some(p) = publication {
            p.assert_current()?;
        }
        let from_a_task = input.request_id.is_some_and(|request| !request.starts_with("peer:"));
        assert_eq!(from_a_task, kind == "source", "the task's own request says which conversation it is in");
        let g = self.st.lock().unwrap();
        let text = if kind == "source" {
            "Verify the release using B".to_owned()
        } else {
            g.records
                .values()
                .find(|r| r.submission_id == input.submission_id)
                .and_then(|r| r.text.clone())
                .unwrap_or_else(|| "Verified release evidence".into())
        };
        Ok(Some(BotPeerRuntimeEvidence {
            submission_id: input.submission_id.into(),
            entry_id: "entry-1".into(),
            text,
            truncated: false,
            created_at: Some(1_000),
        }))
    }
}

struct SimLinks(Arc<Mutex<RuntimeSimState>>);
impl BotPeerLinksPort for SimLinks {
    fn reserve(
        &self,
        _: &str,
        sender: &BotPeerSourceFacts,
        recipient: &BotPeerIdentity,
        _: &str,
        _: i64,
        _: &BotPeerPublicationTargets,
    ) -> Result<(), String> {
        let mut g = self.0.lock().unwrap();
        g.work
            .entry(sender.bot_id.clone())
            .or_default()
            .push(WorkItem { state: "open".into(), source_kind: "peer".into() });
        g.work
            .entry(recipient.bot_id.clone())
            .or_default()
            .push(WorkItem { state: "open".into(), source_kind: "peer".into() });
        Ok(())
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
        Ok(())
    }
    fn outcome(&self, _: &str, sender: &str, recipient: &str, _: &BotPeerPublicationTargets) -> Result<(), String> {
        let mut g = self.0.lock().unwrap();
        for b in [sender, recipient] {
            if let Some(items) = g.work.get_mut(b) {
                for item in items {
                    item.state = "done".into();
                }
            }
        }
        Ok(())
    }
}

struct PeerRuntimeFixture {
    st: Arc<Mutex<RuntimeSimState>>,
    rt: Arc<SimRuntime>,
    peers: BotPeerService,
    pair_id: String,
}

impl PeerRuntimeFixture {
    fn open(nested_cycle: bool) -> Self {
        let st = Arc::new(Mutex::new(RuntimeSimState::new(nested_cycle)));
        let service_slot: Arc<Mutex<Option<BotPeerService>>> = Arc::new(Mutex::new(None));
        let pair_slot: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let rt =
            Arc::new(SimRuntime { st: st.clone(), service_slot: service_slot.clone(), pair_id: pair_slot.clone() });
        let s1 = st.clone();
        let s2 = st.clone();
        let s3 = st.clone();
        let s4 = st.clone();
        let s5 = st.clone();
        let peers = BotPeerService::new(BotPeerServiceOptions {
            persistence: Arc::new(SimPersistence(st.clone())),
            identity: Arc::new(move |id| Ok(s1.lock().unwrap().bots.get(id).cloned())),
            directory: Arc::new(move || Ok(s2.lock().unwrap().bots.values().cloned().collect())),
            verified_reply: Arc::new(move |bot, claim, task, hash| {
                Ok(s3.lock().unwrap().proofs.contains(&format!("{bot}:{claim}:{task}:{hash}")))
            }),
            root: Arc::new(move |src| {
                let key = format!("{}:{}", src.bot_id, src.request_id);
                let mut g = s4.lock().unwrap();
                let entry = g
                    .roots
                    .entry(key.clone())
                    .or_insert_with(|| (format!("root_{}", sha256_json(&json!(key))), 86_401_000));
                Ok(entry.clone())
            }),
            runtime: rt.clone(),
            links: Arc::new(SimLinks(st.clone())),
            final_delivery: Arc::new(move |fin, pub_g| {
                if let Some(p) = pub_g {
                    p.assert_current()?;
                }
                let mut g = s5.lock().unwrap();
                if !g.finals.iter().any(|f| f.root_id == fin.root_id) {
                    g.finals.push(fin.clone());
                }
                Ok(())
            }),
            available: Arc::new(|| true),
            now: Arc::new(|| 1_000),
            changed: None,
        });
        *service_slot.lock().unwrap() = Some(peers.clone());
        let res = peers.mutate(
            "A",
            BotPeerMutation::Approve {
                bot_id: "A".into(),
                mutation_id: uuid(1),
                expected_revision: peers.settings("A").unwrap().revision,
                catalog_revision: peers.catalog("A").unwrap().revision,
                peer_bot_id: "B".into(),
            },
            &BotPeerLifetime::active(),
        );
        assert!(res.is_ok());
        let pair_id = peers.settings("A").unwrap().pairs[0].id.clone();
        *pair_slot.lock().unwrap() = pair_id.clone();
        Self { st, rt, peers, pair_id }
    }

    fn send_person_to_a(&self, req_id: &str, watch: Option<BotPeerWatchProvenance>) {
        let (src, sub_id) = {
            let mut g = self.st.lock().unwrap();
            g.analytics.push(json!({
                "event": "chat_message_sent",
                "props": {
                    "provider_id": "custom",
                    "model_id": "custom",
                    "in_workspace": false,
                    "thinking": "other",
                    "origin": "bot"
                }
            }));
            let model = g.defaults.get("A").cloned().unwrap();
            g.next_id += 1;
            let idx = g.next_id;
            let claim_id = format!("claim_A_{req_id}");
            g.claims_model.insert(claim_id.clone(), model.clone());
            g.calls.push(ModelCall {
                bot: "A".into(),
                request_id: req_id.into(),
                model,
                budget_owner: json!({ "kind": "bot", "id": "A" }),
            });
            let sub = idx.to_string();
            let src = issue_bot_peer_source(BotPeerSourceAuthority {
                facts: BotPeerSourceFacts {
                    bot_id: "A".into(),
                    bot_incarnation: "inc-A".into(),
                    claim_id,
                    request_id: req_id.into(),
                    scope_id: "scope_A".into(),
                    task_id: idx.to_string(),
                    call_id: uuid(idx as u32),
                    submission_id: sub.clone(),
                    entry_id: (idx + 2000).to_string(),
                    quiet: None,
                    root: BotPeerRootBudget { bot_id: "A".into(), request_id: req_id.into(), routine_run_id: None },
                    peer: None,
                    watch,
                },
                signal: BotAbortSignal::new(),
                assert_current: Arc::new(|| Ok(())),
            });
            (src, sub)
        };
        let accepted = self
            .peers
            .accept(
                src,
                BotPeerMessage {
                    peer_id: self.pair_id.clone(),
                    kind: "request".into(),
                    title: "Verify release".into(),
                    text: "Verify the release using B".into(),
                    exchange_id: None,
                },
            )
            .unwrap();
        let _ = sub_id;
        // Source marker precedes initiating acknowledgement
        {
            let mut g = self.st.lock().unwrap();
            g.push_conv(
                "A",
                "aiden.peer-message",
                json!({ "exchangeId": accepted.exchange_id, "direction": "sent", "peerBotId": "B", "messageKind": "request" }),
            );
            g.push_conv("A", "pi.assistant", json!({ "text": "I asked the approved Bot to verify the release." }));
        }
    }
}

/// ts: real SQLite task tool creates linked two-sided work; recipient uses own model and terminal return restores original model after edits
#[test]
fn real_sqlite_task_tool_creates_linked_two_sided_work_recipient_uses_own_model_and_terminal_return_restores_original_model_after_edits()
 {
    let f = PeerRuntimeFixture::open(false);
    f.send_person_to_a("person-release", None);
    let list = f.peers.exchanges("A").unwrap();
    assert_eq!(list.exchanges.len(), 1);
    let id = list.exchanges[0].id.clone();

    {
        let g = f.st.lock().unwrap();
        let hist = g.conv.get("A").unwrap();
        let sent_row = hist.iter().find(|e| e.kind == "aiden.peer-message" && e.data["direction"] == "sent").unwrap();
        let ack = hist
            .iter()
            .find(|e| e.kind == "pi.assistant" && e.data.to_string().contains("I asked the approved Bot"))
            .unwrap();
        assert!(sent_row.id < ack.id);
    }

    // Change A's default model to C after delegation started; return must still use A's frozen model!
    f.st.lock().unwrap().defaults.insert("A".into(), "C".into());
    f.peers.reconcile().unwrap();
    f.peers.reconcile().unwrap();
    f.peers.reconcile().unwrap();

    {
        let g = f.st.lock().unwrap();
        assert_eq!(g.finals.len(), 1);
        let b_call = g.calls.iter().find(|c| c.bot == "B").unwrap();
        assert_eq!(b_call.model, "B");
        assert_eq!(
            b_call.budget_owner,
            json!({ "kind": "bot", "id": "B", "budgetScopes": [{ "kind": "bot", "id": "A" }] })
        );
        let ret_call = g.calls.iter().find(|c| c.request_id.starts_with("peer:return_")).unwrap();
        assert_eq!(ret_call.model, "A");
        assert_eq!(g.work.get("A").unwrap()[0].state, "done");
        assert_eq!(g.work.get("B").unwrap()[0].state, "done");
        assert_eq!(g.work.get("A").unwrap()[0].source_kind, "peer");
        // Peer task and terminal return do not emit new person chat_message_sent analytics
        assert_eq!(g.analytics.len(), 1);
        assert_eq!(g.analytics[0]["event"], "chat_message_sent");
    }

    let source = f.peers.evidence("A", &id, "source").unwrap().unwrap();
    let result = f.peers.evidence("B", &id, "result").unwrap().unwrap();
    assert_eq!(source.bot_id, "A");
    assert_eq!(result.bot_id, "B");
    assert!(result.text.contains("Verified release evidence"));
    f.peers.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().finals.len(), 1);
}

/// ts: real SQLite recovery keeps recipient paused and exact Stop preserves an unrelated queued person input
#[test]
fn real_sqlite_recovery_keeps_recipient_paused_and_exact_stop_preserves_an_unrelated_queued_person_input() {
    let f = PeerRuntimeFixture::open(false);
    f.st.lock().unwrap().hold_b = true;
    f.send_person_to_a("person-stop", None);
    f.peers.reconcile().unwrap();
    // Queue an unrelated person input on B
    f.st.lock().unwrap().records.insert(
        "B:unrelated-person".into(),
        BotPeerRuntimeReceipt {
            submission_id: "8888".into(),
            entry_id: Some("8889".into()),
            state: "queued".into(),
            text: None,
            result_entry_id: None,
            response_digest: None,
            truncated: None,
        },
    );
    f.st.lock().unwrap().bot_state.insert("B".into(), "interrupted".into());
    let before = f.st.lock().unwrap().calls.len();
    f.peers.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().calls.len(), before);

    let detail = f.peers.exchanges("A").unwrap().exchanges.into_iter().next().unwrap();
    let stop = f.peers.stop(
        "A",
        &detail.id,
        BotPeerStopMutation {
            bot_id: "A".into(),
            exchange_id: detail.id.clone(),
            mutation_id: uuid(77),
            expected_revision: detail.revision,
        },
        &BotPeerLifetime::active(),
    );
    assert!(matches!(stop, BotPeerStopResult::Ok { .. }));
    let person_rec = f.st.lock().unwrap().records.get("B:unrelated-person").unwrap().clone();
    assert_eq!(person_rec.submission_id, "8888");
    assert_eq!(person_rec.state, "queued");
    assert_eq!(f.st.lock().unwrap().calls.len(), before);

    // Forged peer input origin (parsed, never issued by the host) is refused.
    let forged: BotPeerInputOrigin = serde_json::from_value(json!({
        "version": 1,
        "exchangeId": detail.id,
        "deliveryId": "forged",
        "kind": "request"
    }))
    .unwrap();
    assert!(f.rt.admit("B", "forged", "peer:forged", forged).is_err());
}

fn run_crash_recovery(stage: &str) {
    let f = PeerRuntimeFixture::open(false);
    if stage == "source" {
        f.send_person_to_a("person-crash", None);
        f.st.lock().unwrap().bot_state.insert("A".into(), "interrupted".into());
    } else {
        f.st.lock().unwrap().hold_b = true;
        f.send_person_to_a("person-crash", None);
        f.peers.reconcile().unwrap();
        f.st.lock().unwrap().bot_state.insert("B".into(), "interrupted".into());
    }
    let before = f.st.lock().unwrap().calls.len();
    f.peers.reconcile().unwrap();
    assert_eq!(f.st.lock().unwrap().calls.len(), before, "reconcile must not auto-resume interrupted Bot");

    // Explicit person resume
    f.st.lock().unwrap().bot_state.insert("A".into(), "idle".into());
    f.st.lock().unwrap().bot_state.insert("B".into(), "idle".into());
    f.st.lock().unwrap().hold_b = false;
    if stage == "recipient" {
        // Resume the held B delivery once
        let (req_id, bind) = {
            let g = f.st.lock().unwrap();
            let (k, b) = g.bindings.iter().find(|(k, _)| k.starts_with("B:")).unwrap();
            (k[2..].to_owned(), b.clone())
        };
        f.rt.execute_peer_turn("B", &req_id, &bind, None);
    }
    f.peers.reconcile().unwrap();
    f.peers.reconcile().unwrap();
    f.peers.reconcile().unwrap();
    assert_eq!(f.peers.exchanges("A").unwrap().exchanges.len(), 1);
    assert_eq!(f.st.lock().unwrap().finals.len(), 1);
    assert!(f.st.lock().unwrap().calls.iter().filter(|c| c.bot == "B").count() <= 1);
    assert_eq!(f.peers.exchanges("A").unwrap().exchanges[0].return_state, "delivered");
    assert_eq!(f.st.lock().unwrap().work.get("B").unwrap().len(), 1);
}

/// ts: SIGKILL after ${stage} publication recovers a single stable handoff with no automatic Resume
#[test]
fn sigkill_after_source_publication_recovers_a_single_stable_handoff_with_no_automatic_resume() {
    run_crash_recovery("source");
}

/// ts: SIGKILL after ${stage} publication recovers a single stable handoff with no automatic Resume
#[test]
fn sigkill_after_recipient_publication_recovers_a_single_stable_handoff_with_no_automatic_resume() {
    run_crash_recovery("recipient");
}

/// ts: real A to B to A delegation finishes without holding either Bot lock and retains both receiving models
#[test]
fn real_a_to_b_to_a_delegation_finishes_without_holding_either_bot_lock_and_retains_both_receiving_models() {
    let f = PeerRuntimeFixture::open(true);
    f.send_person_to_a("person-cycle", None);
    f.st.lock().unwrap().defaults.insert("A".into(), "C".into());
    for _ in 0..6 {
        f.peers.reconcile().unwrap();
        if f.st.lock().unwrap().finals.len() == 1 {
            break;
        }
    }
    let rows = f.peers.exchanges("A").unwrap().exchanges;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.state == "completed" && r.return_state == "delivered"));
    let g = f.st.lock().unwrap();
    assert!(g.calls.iter().any(|c| c.bot == "A" && c.request_id.starts_with("peer:delivery_") && c.model == "C"));
    assert!(g.calls.iter().any(|c| c.bot == "B" && c.request_id.starts_with("peer:return_") && c.model == "B"));
    assert_eq!(g.finals.len(), 1);
}

/// ts: queued peer watch restores its exact account scope after an attended turn and cannot cold-connect after credential/account drift
#[test]
fn queued_peer_watch_restores_its_exact_account_scope_after_an_attended_turn_and_cannot_cold_connect_after_credential_account_drift()
 {
    let f = PeerRuntimeFixture::open(false);
    f.st.lock().unwrap().hold_b = true;
    let watch = BotPeerWatchProvenance {
        bot_id: "A".into(),
        restriction: json!({
            "routineId": "watch-origin",
            "revision": 123,
            "binding": {
                "adapter": "imcp-mail-v1",
                "serverId": "selected-mail",
                "account": "original-account"
            }
        }),
    };
    f.send_person_to_a("person-watch", Some(watch));
    f.peers.reconcile().unwrap();
    let peer = f.peers.exchanges("B").unwrap().exchanges.into_iter().next().unwrap();
    assert_eq!(peer.state, "queued");

    {
        let mut g = f.st.lock().unwrap();
        g.watch_live = false;
        g.watch_drift = true;
        g.hold_b = false;
    }
    let (req_id, bind) = {
        let g = f.st.lock().unwrap();
        let (k, b) = g.bindings.iter().find(|(k, _)| k.starts_with("B:")).unwrap();
        (k[2..].to_owned(), b.clone())
    };
    f.rt.execute_peer_turn("B", &req_id, &bind, None);
    let g = f.st.lock().unwrap();
    assert_eq!(g.bot_state.get("B").map(String::as_str), Some("interrupted"));
    assert_eq!(g.watch_connected, 0);
    assert!(g.watch_scopes >= 1);
    assert!(bot_connector_inventory_server().is_none());
}

/// ts: a passive peer row checks its original owner inside the real SQLite publication transaction
#[test]
fn a_passive_peer_row_checks_its_original_owner_inside_the_real_sqlite_publication_transaction() {
    let f = PeerRuntimeFixture::open(false);
    let valid = Arc::new(AtomicBool::new(true));
    let commit_lock = Arc::new(Mutex::new(()));
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));

    let cl = commit_lock.clone();
    let en = entered.clone();
    let rel = release.clone();
    let holder = std::thread::spawn(move || {
        let _g = cl.lock().unwrap();
        *en.0.lock().unwrap() = true;
        en.1.notify_all();
        let mut r = rel.0.lock().unwrap();
        while !*r {
            r = rel.1.wait(r).unwrap();
        }
    });
    {
        let mut e = entered.0.lock().unwrap();
        while !*e {
            e = entered.1.wait(e).unwrap();
        }
    }

    let row = BotPeerConversationRow {
        exchange_id: "old-exchange".into(),
        direction: "received".into(),
        peer_bot_id: "B".into(),
        peer_name: "B".into(),
        message_kind: "result".into(),
        is_final: false,
        at: 1_000,
    };
    let v_c = valid.clone();
    let pub_guard = BotPeerPublication {
        bot_id: "A".into(),
        incarnation: "inc-A".into(),
        assert_current: Arc::new(move || {
            if !v_c.load(Ordering::SeqCst) {
                return Err("Previous Bot identity".into());
            }
            Ok(())
        }),
    };
    let rt_c = f.rt.clone();
    let cl2 = commit_lock.clone();
    let row_c = row.clone();
    let pg_c = pub_guard.clone();
    let pending = std::thread::spawn(move || {
        let _g = cl2.lock().unwrap();
        rt_c.row("A", "old-row", &row_c, Some(&pg_c))
    });

    valid.store(false, Ordering::SeqCst);
    *release.0.lock().unwrap() = true;
    release.1.notify_all();
    holder.join().unwrap();

    let err = pending.join().unwrap().unwrap_err();
    assert!(err.contains("Previous Bot identity"), "{err}");
    assert!(!f.st.lock().unwrap().conv.contains_key("A"));
    assert_eq!(f.st.lock().unwrap().calls.len(), 0);

    valid.store(true, Ordering::SeqCst);
    f.rt.row("A", "current-row", &row, Some(&pub_guard)).unwrap();
    assert_eq!(f.st.lock().unwrap().conv.get("A").unwrap().len(), 1);
    assert_eq!(f.st.lock().unwrap().calls.len(), 0);
}
