//! port-of: main/services/bot-routine-proposals.test.ts
//!
//! The `routines` tool cases, over the real schedule service, event routine store, proposal
//! service and watch runner.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_routine_events::dispatcher::{BotRoutineEvent, BotRoutineEventOutcome, EventEmitPort, TimerHandle};
use aiden_bot_routine_events::store::{
    BotEventRoutineStore, BotEventRoutineStoreOptions, create_bot_event_routine_store,
};
use aiden_bot_routine_events::watch::{BotWatchDependencies, BotWatchOutcome, create_bot_watches};
use aiden_bot_routine_events::watch_sources::{
    BotWatchCheck, BotWatchScriptAuthorizer, BotWatchScriptGrant, check_bot_watch_source, public_only_watch_fetch,
};
use aiden_bot_runtime::bot_routines_tool::{
    BotEventRoutinesPort, BotRoutineServicePort, BotRoutinesToolDeps, bot_routines_candidate,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tools::{BotToolCall, BotToolReplay, result_text, to_aiden_object};
use aiden_bots::issues::store::bot_session_directory;
use aiden_bots::routine_proposals::{
    BOT_ROUTINE_PROPOSAL_ENTRY_KIND, BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND, BOT_ROUTINE_PROPOSALS_FILE,
    BotRoutineProposalInput, BotRoutineProposalRespondInput, BotRoutineProposalRespondResult,
    BotRoutineProposalService, BotRoutineProposalServiceDeps, BotRoutineProposeResult, ProposalConversationEntry,
    ProposalSuggestionBudgetPort as _,
};
use aiden_bots::routine_trigger::{BotRoutineTrigger, BotWatchSource};
use aiden_bots::scheduled_routines::{
    BotRoutineCreateInput, BotRoutineSchedule, BotRoutineService, BotRoutineServiceDeps, ScheduleServiceCore,
    ScheduleServiceCoreDeps, ScheduleStore,
};
use aiden_bots::suggestion_budget::BotSuggestionBudget;
use aiden_web::public_only::{PublicOnlyFetch, PublicOnlyFetchSurface};
use aiden_web::transport::Lookup;
use serde_json::{Value, json};
use tempfile::TempDir;

mod repair;

const BOT: &str = "bot-a";
/// `Date.UTC(2026, 9, 9, 12)`.
const NOW: i64 = 1_791_547_200_000;

type Entries = Arc<Mutex<Vec<(String, Value)>>>;

/// What a test changes while the service runs.
#[derive(Clone)]
struct Controls {
    clock: Arc<AtomicI64>,
    /// The disk fills up for every status entry.
    status_append_fails: Arc<AtomicBool>,
    /// The session is closing for a pause, so nothing may be read through it.
    session_closing: Arc<AtomicBool>,
    owner_asked: Arc<AtomicBool>,
    revisions: Arc<Mutex<Vec<(String, String, String)>>>,
}

struct Fixture {
    root: TempDir,
    controls: Controls,
    start: Box<dyn Fn() -> BotRoutineProposalService + Send + Sync>,
    routines: BotRoutineService,
    events: BotEventRoutineStore,
    proposals: BotRoutineProposalService,
    deps: BotRoutinesToolDeps,
    /// The Bot's conversation, written by the tool's calls and by Add routine.
    appended: Entries,
    changed: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn new(triggers: bool) -> Self {
        Self::with_budget(triggers, None)
    }

    fn with_budget(triggers: bool, budget: Option<BotSuggestionBudget>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let controls = Controls {
            clock: Arc::new(AtomicI64::new(NOW)),
            status_append_fails: Arc::default(),
            session_closing: Arc::default(),
            owner_asked: Arc::new(AtomicBool::new(true)),
            revisions: Arc::default(),
        };
        let clock = controls.clock.clone();
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || clock.load(Ordering::SeqCst));
        let store = ScheduleStore::memory(Some(now.clone()));
        let scheduler = ScheduleServiceCore::new(ScheduleServiceCoreDeps {
            store: store.clone(),
            claim_routine_execution: None,
            run: Arc::new(|_, _, _, _| Err("No routine runs here.".to_owned())),
            now: Some(now.clone()),
        });
        let routines = BotRoutineService::new(BotRoutineServiceDeps {
            store,
            scheduler,
            bot_exists: Arc::new(|_| true),
            is_paused: None,
            default_timezone: Arc::new(|| "UTC".to_owned()),
            notify_changed: None,
            routine_deleted: None,
            routine_resumed: None,
            now: Some(now.clone()),
        });
        let dir = root.path().to_path_buf();
        let profile_dir: Arc<dyn Fn() -> std::path::PathBuf + Send + Sync> = Arc::new(move || dir.clone());
        let events = create_bot_event_routine_store(BotEventRoutineStoreOptions {
            profile_dir: profile_dir.clone(),
            now: Some(now.clone()),
            url_watch_authority: None,
        });
        let changed = Arc::new(Mutex::new(Vec::new()));
        let record = changed.clone();
        let event_port = BotEventRoutinesPort::new(
            events.clone(),
            Arc::new(move |bot: &str| record.lock().unwrap().push(bot.to_owned())),
        );
        let appended = Entries::default();
        let sequence = Arc::new(AtomicUsize::new(0));
        // A fresh service over the same profile and schedule store is an app restart.
        let start = {
            let (routines, event_port, appended) = (routines.clone(), event_port.clone(), appended.clone());
            let controls = controls.clone();
            move || {
                let (write, read) = (appended.clone(), appended.clone());
                let (full, closing, sequence) =
                    (controls.status_append_fails.clone(), controls.session_closing.clone(), sequence.clone());
                let (asked, revisions) = (controls.owner_asked.clone(), controls.revisions.clone());
                BotRoutineProposalService::new(BotRoutineProposalServiceDeps {
                    profile_dir: profile_dir.clone(),
                    routines: Arc::new(BotRoutineServicePort(routines.clone())),
                    event_routines: Some(Arc::new(event_port.clone())),
                    default_timezone: Arc::new(|| "UTC".to_owned()),
                    append_entry: Arc::new(move |_, kind, data| {
                        if full.load(Ordering::SeqCst) && kind == BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND {
                            return Err("disk full".to_owned());
                        }
                        write.lock().unwrap().push((kind.to_owned(), data));
                        Ok(())
                    }),
                    conversation_entries: Arc::new(move |_| {
                        assert!(!closing.load(Ordering::SeqCst), "read through the session the pause is closing");
                        Ok(conversation(&read))
                    }),
                    on_settled: None,
                    on_revised: Some(Arc::new(move |bot, replaced, next| {
                        revisions.lock().unwrap().push((bot.into(), replaced.into(), next.proposal_id.clone()));
                    })),
                    suggestion_budget: budget.clone().map(|budget| Arc::new(budget) as _),
                    owner_asked: Some(Arc::new(move |_| asked.load(Ordering::SeqCst))),
                    now: now.clone(),
                    new_id: Arc::new(move || {
                        format!("00000000-0000-4000-8000-{:012}", sequence.fetch_add(1, Ordering::SeqCst) + 1)
                    }),
                })
            }
        };
        let proposals = start();
        let deps = BotRoutinesToolDeps {
            routines: routines.clone(),
            proposals: proposals.clone(),
            event_routines: triggers.then_some(event_port),
        };
        Self { root, controls, start: Box::new(start), routines, events, proposals, deps, appended, changed }
    }

    /// The person quits and reopens Aiden.
    fn restart(&mut self) {
        self.proposals = (self.start)();
        self.deps.proposals = self.proposals.clone();
    }

    fn propose(&self, name: &str, requested: bool) -> Result<String, (String, Option<i64>)> {
        refusal_of(self.proposals.propose(BOT, plan(name, requested)).unwrap())
    }

    fn try_respond(
        &self,
        proposal_id: &str,
        decision: &str,
        reason: Option<&str>,
    ) -> Result<(String, Option<String>), String> {
        let input = BotRoutineProposalRespondInput {
            bot_id: BOT.to_owned(),
            proposal_id: proposal_id.to_owned(),
            decision: decision.to_owned(),
            reason: reason.map(str::to_owned),
            settled_by: None,
        };
        self.proposals.respond(input).map(|answer| (answer.status, answer.routine_id))
    }

    fn respond(&self, proposal_id: &str, decision: &str) -> (String, Option<String>) {
        self.try_respond(proposal_id, decision, None).unwrap()
    }

    /// The person accepts, and the routine is created, but the decision cannot be recorded.
    fn accept_cut_short(&self, proposal_id: &str) {
        self.controls.status_append_fails.store(true, Ordering::SeqCst);
        assert!(self.try_respond(proposal_id, "accept", None).unwrap_err().contains("disk full"));
        self.controls.status_append_fails.store(false, Ordering::SeqCst);
    }

    fn decline(&self, name: &str, reason: Option<&str>) -> String {
        let id = self.propose(name, false).unwrap();
        self.try_respond(&id, "dismiss", reason).unwrap();
        self.controls.clock.fetch_add(60_000, Ordering::SeqCst);
        id
    }

    /// The routine cards as the person sees them: each card with its latest status.
    fn cards(&self) -> Vec<(String, Option<String>)> {
        let mut cards: Vec<(String, String, Option<String>)> = Vec::new();
        for (kind, data) in self.appended.lock().unwrap().iter() {
            let text = |key: &str| data[key].as_str().map(str::to_owned);
            let Some(id) = text("proposalId") else { continue };
            if kind == BOT_ROUTINE_PROPOSAL_ENTRY_KIND {
                cards.push((id, "pending".to_owned(), None));
            } else if let Some(card) = cards.iter_mut().find(|card| card.0 == id) {
                (card.1, card.2) = (text("status").unwrap(), text("routineId"));
            }
        }
        cards.into_iter().map(|(_, status, routine)| (status, routine)).collect()
    }

    fn statuses(&self) -> Vec<String> {
        self.cards().into_iter().map(|card| card.0).collect()
    }

    fn pending_ids(&self) -> Vec<String> {
        self.proposals.pending(BOT).unwrap().into_iter().map(|entry| entry.proposal_id).collect()
    }

    /// Aiden quit after saving a 10:00 replacement of `original`, before it was marked as shown.
    fn save_replacement(&self, original: &str) -> Value {
        let file = bot_session_directory(self.root.path(), BOT).unwrap().join(BOT_ROUTINE_PROPOSALS_FILE);
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let records = saved["proposals"].as_array_mut().unwrap();
        let mut next = records.iter().find(|record| record["proposalId"] == original).unwrap().clone();
        next["proposalId"] = json!(UNMARKED);
        next["schedule"] = json!({ "kind": "daily", "time": "10:00" });
        next["revises"] = json!(original);
        records.push(next);
        std::fs::write(&file, saved.to_string()).unwrap();
        let card =
            self.appended.lock().unwrap().iter().find(|(_, data)| data["proposalId"] == original).unwrap().clone();
        let mut card = card.1;
        card["proposalId"] = json!(UNMARKED);
        card["schedule"] = json!({ "kind": "daily", "time": "10:00" });
        card
    }

    /// One call of the tool, bound to this Bot's conversation.
    async fn call(&self, args: Value) -> Result<Value, String> {
        let mut call = BotToolCall::new("call_1", BotSignal::new());
        let (write, read) = (self.appended.clone(), self.appended.clone());
        call.append_entry = Some(Arc::new(move |kind, data| {
            write.lock().unwrap().push((kind.to_owned(), data));
            Ok(())
        }));
        // Newest first, as a real call reads them.
        call.entries = Some(Arc::new(move || Ok(read.lock().unwrap().iter().rev().cloned().collect())));
        let tool = bot_routines_candidate(BOT, self.deps.clone()).bind_call(call);
        let result = tool
            .execute("call_1", to_aiden_object(args), CancelSignal::new(), ToolUpdates::new())
            .await
            .map_err(|error| error.0)?;
        Ok(serde_json::from_str(&result_text(&result)).unwrap())
    }

    fn accept(&self, proposal_id: &Value) -> BotRoutineProposalRespondResult {
        self.proposals
            .respond(BotRoutineProposalRespondInput {
                bot_id: BOT.to_owned(),
                proposal_id: proposal_id.as_str().unwrap().to_owned(),
                decision: "accept".to_owned(),
                reason: None,
                settled_by: None,
            })
            .unwrap()
    }

    fn kinds(&self) -> Vec<String> {
        self.appended.lock().unwrap().iter().map(|(kind, _)| kind.clone()).collect()
    }
}

fn conversation(entries: &Entries) -> Vec<ProposalConversationEntry> {
    let entries = entries.lock().unwrap().clone();
    entries.into_iter().map(|(kind, data)| ProposalConversationEntry { kind, data }).collect()
}

const DAY: i64 = 86_400_000;
const UNMARKED: &str = "00000000-0000-4000-8000-000000000999";

fn refusal_of(result: BotRoutineProposeResult) -> Result<String, (String, Option<i64>)> {
    match result {
        BotRoutineProposeResult::Ok { proposal } => Ok(proposal.proposal_id),
        BotRoutineProposeResult::Err { code, until, .. } => Err((code, until)),
    }
}

/// `{ ...dailyPlan, name, requested }`.
fn plan(name: &str, requested: bool) -> BotRoutineProposalInput {
    BotRoutineProposalInput {
        name: name.to_owned(),
        prompt: "Plan this week's meals.".to_owned(),
        schedule: Some(json!({ "kind": "weekly", "days": [0], "time": "09:00" })),
        requested,
        ..BotRoutineProposalInput::default()
    }
}

fn daily(name: &str, time: &str) -> BotRoutineProposalInput {
    BotRoutineProposalInput { schedule: Some(json!({ "kind": "daily", "time": time })), ..plan(name, false) }
}

fn budget() -> (TempDir, BotSuggestionBudget) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    (root, BotSuggestionBudget::new(Arc::new(move || dir.clone()), Arc::new(|| NOW)))
}

fn offered(budget: &BotSuggestionBudget, kinds: &[&str]) {
    for kind in kinds {
        assert!(budget.offer(BOT, kind, false, &mut || Ok(true)).unwrap());
    }
}

/// `{ action, ...dailyPlan }`.
fn daily_plan(action: &str) -> Value {
    json!({
        "action": action,
        "name": "Weekly meal plan",
        "schedule": { "kind": "weekly", "days": [0], "time": "09:00" },
        "prompt": "Plan this week's meals.",
    })
}

/// ts: the routines tool can list, propose and pause, but never create a routine itself
#[tokio::test]
async fn the_routines_tool_can_list_propose_and_pause_but_never_create_a_routine_itself() {
    let f = Fixture::new(false);
    let existing = f
        .routines
        .create(BotRoutineCreateInput {
            bot_id: BOT.to_owned(),
            name: "Morning brief".to_owned(),
            schedule: BotRoutineSchedule::Daily { time: "08:00".to_owned() },
            prompt: "Brief me.".to_owned(),
            timezone: None,
            source_proposal_id: None,
            wake_up: None,
            enabled: None,
        })
        .unwrap();

    assert_eq!(
        f.call(json!({ "action": "list" })).await.unwrap(),
        json!({
            "routines": [{ "id": existing.id, "name": "Morning brief", "label": "Every day at 8:00 AM", "enabled": true }],
            "pendingSuggestions": [],
            "recentDecisions": [],
        })
    );

    let proposed = f.call(daily_plan("propose")).await.unwrap();
    assert_eq!(proposed["ok"], true);
    assert!(proposed["message"].as_str().unwrap().contains("Add routine card"), "{proposed}");
    assert_eq!(f.kinds(), [BOT_ROUTINE_PROPOSAL_ENTRY_KIND], "the card lands in the calling conversation");
    assert_eq!(f.routines.list(BOT).len(), 1, "proposing creates nothing");

    for action in ["create", "update", "remove"] {
        assert_eq!(f.call(daily_plan(action)).await.unwrap_err(), "Invalid routine request.");
    }
    let mut other_bot = daily_plan("propose");
    other_bot["botId"] = json!("bot-b");
    assert_eq!(f.call(other_bot).await.unwrap_err(), "Invalid routine request.");
    assert_eq!(f.routines.list(BOT).len(), 1);

    let paused = f.call(json!({ "action": "pause", "id": existing.id })).await.unwrap();
    assert_eq!(
        paused,
        json!({ "routine": { "id": existing.id, "name": "Morning brief", "label": "Every day at 8:00 AM", "enabled": false } })
    );
    assert!(!f.routines.list(BOT)[0].enabled);
}

/// ts: the routines tool lists and pauses event routines, shows waiting cards, and never shows a link
#[tokio::test]
async fn the_routines_tool_lists_and_pauses_event_routines_shows_waiting_cards_and_never_shows_a_link() {
    let f = Fixture::new(true);
    let report_link = json!({
        "action": "propose",
        "name": "Report landed",
        "trigger": { "kind": "webhook" },
        "prompt": "Summarize the new report.",
    });
    let proposed = f.call(report_link).await.unwrap();
    assert_eq!(proposed["ok"], true);
    let accepted = f.accept(&proposed["proposalId"]);
    let routine_id = accepted.routine_id.clone().unwrap();
    let waiting = f.call(daily_plan("propose")).await.unwrap();

    let listed = f.call(json!({ "action": "list" })).await.unwrap();
    assert_eq!(
        listed,
        json!({
            "routines": [],
            "eventRoutines": [{
                "id": routine_id, "name": "Report landed", "label": "When this routine's link is called",
                "enabled": true, "kind": "event",
            }],
            "pendingSuggestions": [{
                "proposalId": waiting["proposalId"], "name": "Weekly meal plan", "label": "Every Sunday at 9:00 AM · UTC",
            }],
            "recentDecisions": [{
                "name": "Report landed", "label": "When this routine's link is called", "status": "accepted", "decidedAt": NOW,
            }],
        })
    );

    let mut revise = daily_plan("revise");
    revise["proposalId"] = waiting["proposalId"].clone();
    revise["schedule"] = json!({ "kind": "daily", "time": "07:30" });
    let revised = f.call(revise).await.unwrap();
    assert_eq!(revised["ok"], true);
    assert_ne!(revised["proposalId"], waiting["proposalId"]);
    assert_eq!(
        f.kinds(),
        [
            BOT_ROUTINE_PROPOSAL_ENTRY_KIND,
            BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND,
            BOT_ROUTINE_PROPOSAL_ENTRY_KIND,
            BOT_ROUTINE_PROPOSAL_ENTRY_KIND,
            BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND,
        ],
        "the revised card and the replaced card's status land in this conversation"
    );

    let paused = f.call(json!({ "action": "pause", "id": routine_id })).await.unwrap();
    assert_eq!(
        paused,
        json!({ "routine": {
            "id": routine_id, "name": "Report landed", "label": "When this routine's link is called",
            "enabled": false, "kind": "event",
        } })
    );
    assert!(!f.events.list(BOT).await.unwrap()[0].enabled);
    assert_eq!(*f.changed.lock().unwrap(), [BOT], "a pause re-arms the Bot's event sources");
    let seen = json!([proposed, listed, revised, paused, *f.appended.lock().unwrap()]).to_string();
    assert!(!seen.contains(&accepted.token.unwrap()), "the Bot never sees the token");
}

fn watch(source: Value, every_minutes: u32) -> Value {
    json!({
        "action": "propose",
        "name": "Release notes",
        "prompt": "Summarize what changed in the release notes.",
        "trigger": { "kind": "watch", "source": source, "everyMinutes": every_minutes },
    })
}

/// ts: a Bot proposes a watch through the routines tool, and Add routine saves it waiting for its first check
#[tokio::test]
async fn a_bot_proposes_a_watch_through_the_routines_tool_and_add_routine_saves_it_waiting_for_its_first_check() {
    let f = Fixture::new(true);
    // The proposal is checked like the routine it would add.
    for bad in [
        watch(json!({ "type": "url", "url": "http://example.com/notes" }), 15),
        watch(json!({ "type": "url", "url": "https://example.com/notes" }), 1),
        watch(json!({ "type": "script", "script": "../outside.sh" }), 15),
    ] {
        let refused = f.call(bad.clone()).await.unwrap();
        assert_eq!(refused["ok"], false, "{bad}");
        assert_eq!(refused["code"], "invalid", "{bad}");
    }
    // A Bot's proposed watch never points at this computer or a private network.
    for url in [
        "https://192.168.1.4/status",
        "https://nas.local/",
        "http://localhost:8080/",
        "https://[fd00::1]/",
        "https://router.lan/",
    ] {
        let refused = f.call(watch(json!({ "type": "url", "url": url }), 15)).await.unwrap();
        assert_eq!(refused["ok"], false, "{url}");
        assert!(refused["error"].as_str().unwrap().contains("private network"), "{url}: {refused}");
    }
    assert!(f.kinds().is_empty(), "a refused watch shows no card");

    let proposed = f.call(watch(json!({ "type": "url", "url": "https://example.com/notes" }), 15)).await.unwrap();
    assert_eq!(proposed["ok"], true);
    assert_eq!(f.kinds().len(), 1, "the card lands in the calling conversation");
    let card = f.appended.lock().unwrap()[0].1.clone();
    assert_eq!(
        card["trigger"],
        json!({
            "kind": "watch",
            "source": { "type": "url", "url": "https://example.com/notes" },
            "everyMinutes": 15,
            "agentProposed": true,
        })
    );
    let label = card["label"].as_str().unwrap();
    assert!(label.contains("15 min") && label.contains("example.com/notes"), "{label}");
    assert!(f.events.list(BOT).await.unwrap().is_empty(), "proposing creates nothing and checks nothing");

    let accepted = f.accept(&proposed["proposalId"]);
    let saved = f.events.list(BOT).await.unwrap().remove(0);
    assert_eq!(accepted.routine_id.as_deref(), Some(saved.id.as_str()));
    assert!(accepted.token.is_none(), "a watch has no link to show");
    assert!(saved.enabled);
    assert_eq!(serde_json::to_value(&saved.trigger).unwrap(), card["trigger"]);
    assert_eq!(saved.source_proposal_id.as_deref(), proposed["proposalId"].as_str());
    let state = saved.watch.unwrap();
    assert!(state.hash.is_none(), "the first check is still to come");
    assert_eq!(state.next_check_at, Some(NOW));
    assert_eq!(state.failures, 0);

    // The card shows the whole host, however long the address.
    let host = "github.com.account-security-check.example.net";
    let address = format!("https://{host}/{}", "a".repeat(120));
    let long = f.call(watch(json!({ "type": "url", "url": address }), 15)).await.unwrap();
    assert_eq!(long["ok"], true);
    let card = f.appended.lock().unwrap().last().unwrap().1.clone();
    let label = card["label"].as_str().unwrap();
    assert!(label.contains(&format!("https://{host}/")), "{label}");
    assert!(label.chars().count() < 160, "only the path is shortened");
}

/// A name server that points every name at this computer.
struct Loopback;

impl Lookup for Loopback {
    fn lookup(&self, _: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok(vec![IpAddr::from([127, 0, 0, 1])])
    }
}

struct Queued;

#[async_trait::async_trait]
impl EventEmitPort for Queued {
    async fn emit(&self, _: &str, _: &str, _: BotRoutineEvent) -> Result<BotRoutineEventOutcome, String> {
        Ok(BotRoutineEventOutcome::Queued)
    }
}

/// ts: accepting a proposed URL watch whose hostname resolves to 127.0.0.1 records error with zero loopback HTTPS hits
#[tokio::test]
async fn accepting_a_proposed_url_watch_whose_hostname_resolves_to_127_0_0_1_records_error_with_zero_loopback_https_hits()
 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let server = tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });

    let f = Fixture::new(true);
    let all = f.events.clone();
    let watches = create_bot_watches(BotWatchDependencies {
        routines: Arc::new(move || {
            let all = all.clone();
            Box::pin(async move { all.all().await })
        }),
        store: f.events.clone(),
        check: Arc::new(|routine, signal| {
            Box::pin(async move {
                let BotRoutineTrigger::Watch { source, agent_proposed, .. } = &routine.trigger else {
                    return BotWatchCheck::failed("Not a watch.");
                };
                let public_only = matches!(source, BotWatchSource::Url { .. }) && *agent_proposed == Some(true);
                let fetch = public_only.then(|| {
                    public_only_watch_fetch(
                        PublicOnlyFetch::new(PublicOnlyFetchSurface::Bot).with_resolve(Arc::new(Loopback)),
                    )
                });
                let home = || -> aiden_bot_routine_events::util::BoxFuture<'static, _> {
                    Box::pin(async { Err("No folder.".to_owned()) })
                };
                let authorize: BotWatchScriptAuthorizer = Arc::new(|| {
                    Box::pin(async { Ok(BotWatchScriptGrant::Denied { error: "Shell access is off.".to_owned() }) })
                });
                check_bot_watch_source(source, home, authorize, fetch, None, Some(signal)).await
            })
        }),
        dispatcher: Arc::new(Queued),
        authorize_dispatch: None,
        is_paused: Arc::new(|_| Box::pin(async { false })),
        paused: Arc::new(|_, _| Box::pin(async { Ok(()) })),
        recovered: Arc::new(|_| Box::pin(async { Ok(()) })),
        checked: None,
        now: Arc::new(|| NOW),
        set_timer: Arc::new(|_, _| TimerHandle::new(|| {})),
        on_error: None,
    });

    let proposed = f
        .proposals
        .propose(
            BOT,
            BotRoutineProposalInput {
                name: "Internal HTTPS Status Watch".to_owned(),
                prompt: "Summarize changes on the status endpoint.".to_owned(),
                trigger: Some(json!({
                    "kind": "watch",
                    "source": { "type": "url", "url": format!("https://internal-corp.example:{port}/status") },
                    "everyMinutes": 5,
                })),
                ..Default::default()
            },
        )
        .unwrap();
    let BotRoutineProposeResult::Ok { proposal } = proposed else { panic!("{proposed:?}") };
    let accepted = f.accept(&json!(proposal.proposal_id));
    assert_eq!(accepted.status, "accepted");
    let outcome = watches.check_now(BOT, &accepted.routine_id.unwrap()).await.unwrap();
    assert_eq!(outcome, BotWatchOutcome::Error);
    let state = f.events.list(BOT).await.unwrap().remove(0).watch.unwrap();
    assert_eq!(state.last_result.as_deref(), Some("error"));
    assert!(
        state.last_error.as_deref().unwrap_or_default().contains("internal-corp.example points at this computer or a private network, which requires your approval. Edit it in the Bot's profile and approve this address to watch it."),
        "{state:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "zero loopback hits");
    watches.dispose();
    server.abort();
}

/// rust-only: a proposal is never replayed after a restart, and needs the conversation its card lands in
#[tokio::test]
async fn a_proposal_is_never_replayed_and_needs_a_conversation() {
    let f = Fixture::new(true);
    let candidate = bot_routines_candidate(BOT, f.deps.clone());
    assert_eq!(candidate.replay, Some(BotToolReplay::Unsafe));
    let unbound = candidate
        .tool
        .execute("call_1", to_aiden_object(daily_plan("propose")), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap_err();
    assert_eq!(unbound.0, "Suggesting a routine needs a Bot conversation.");
    assert!(f.proposals.pending(BOT).unwrap().is_empty());
}

/// rust-only: without event routines a trigger is neither offered nor accepted
#[tokio::test]
async fn without_event_routines_a_trigger_is_refused() {
    let f = Fixture::new(false);
    let schema = serde_json::to_value(bot_routines_candidate(BOT, f.deps.clone()).tool.parameters()).unwrap();
    assert!(schema["properties"].get("trigger").is_none());
    assert_eq!(schema["additionalProperties"], false);
    let refused = f.call(watch(json!({ "type": "url", "url": "https://example.com/" }), 15)).await.unwrap_err();
    assert_eq!(refused, "Invalid routine request.");
}

/// ts: a routine created by an interrupted Add routine is never hidden behind a Not added card
#[tokio::test]
async fn a_routine_created_by_an_interrupted_add_routine_is_never_hidden_behind_a_not_added_card() {
    let mut f = Fixture::new(false);
    let first = f.propose("Weekly meal plan", false).unwrap();
    let second = f.propose("Daily check-in", false).unwrap();
    let accepted = |id: &str| ("accepted".to_owned(), Some(id.to_owned()));

    // The routine is created, then recording the decision fails.
    f.accept_cut_short(&first);
    let created = f.routines.list(BOT).remove(0);
    assert!(created.enabled);
    // Another device answers Not now: the answer and the card follow the routine.
    assert_eq!(f.respond(&first, "dismiss"), accepted(&created.id));
    assert_eq!(f.cards()[0], accepted(&created.id));

    // The same after a restart between creating the routine and recording the decision.
    f.accept_cut_short(&second);
    f.restart();
    let second_routine = f.routines.list(BOT).into_iter().find(|routine| routine.name == "Daily check-in").unwrap();
    // Reading the proposals after the restart settles the card without waiting for an answer.
    let records = f.proposals.list(BOT).unwrap();
    let settled: Vec<_> = records.into_iter().map(|record| (record.status, record.routine_id)).collect();
    assert_eq!(settled, [accepted(&created.id), accepted(&second_routine.id)]);
    assert_eq!(f.cards()[1], accepted(&second_routine.id));
    assert_eq!(f.respond(&second, "dismiss"), accepted(&second_routine.id));
    assert_eq!(f.routines.list(BOT).len(), 2, "no answer creates a second routine");
    // Neither stuck proposal still holds one of the two waiting slots.
    f.propose("Third", false).unwrap();
}

/// ts: a suggestion the Bot makes settles a card a cut-short Add routine left open through its own call, never through the Bot's session
#[tokio::test]
async fn a_suggestion_the_bot_makes_settles_a_card_a_cut_short_add_routine_left_open_through_its_own_call_never_through_the_bots_session()
 {
    let f = Fixture::new(false);
    let first = f.propose("Weekly meal plan", false).unwrap();
    f.accept_cut_short(&first);
    let created = f.routines.list(BOT).remove(0);

    // The Bot's own routines call: its writes land in the conversation it runs in.
    let through_session = f.appended.lock().unwrap().len();
    let through_call = Entries::default();
    let next = f
        .proposals
        .propose_with_ports(
            BOT,
            plan("Daily check-in", false),
            &|kind, data| {
                through_call.lock().unwrap().push((kind.to_owned(), data));
                Ok(())
            },
            &|| Ok(conversation(&f.appended)),
        )
        .unwrap();
    let next = refusal_of(next).unwrap();
    assert_eq!(f.appended.lock().unwrap().len(), through_session, "nothing went through the Bot's session");
    let written = through_call.lock().unwrap().clone();
    assert_eq!(written.len(), 2);
    assert_eq!(written[0].0, BOT_ROUTINE_PROPOSAL_STATUS_ENTRY_KIND);
    assert_eq!(written[0].1, json!({ "proposalId": first, "status": "accepted", "routineId": created.id }));
    assert_eq!((written[1].0.as_str(), &written[1].1["proposalId"]), (BOT_ROUTINE_PROPOSAL_ENTRY_KIND, &json!(next)));
}

/// ts: three dismissals in the last five refuse new proposals for 7 days, with or without reasons
#[tokio::test]
async fn three_dismissals_in_the_last_five_refuse_new_proposals_for_7_days_with_or_without_reasons() {
    let f = Fixture::new(false);
    f.decline("One", Some("not_useful"));
    f.decline("Two", None);
    f.decline("Three", None);
    let (code, until) = f.propose("Four", false).unwrap_err();
    assert_eq!(code, "cooling_off");
    assert!(until.unwrap() > f.controls.clock.load(Ordering::SeqCst));
    f.controls.clock.fetch_add(7 * DAY + 1, Ordering::SeqCst);
    f.propose("Four", false).expect("after a week it may suggest again");
}

/// ts: Why not? after Not now adds the reason once; a second reason or one on a host-settled card changes nothing
#[tokio::test]
async fn why_not_after_not_now_adds_the_reason_once_a_second_reason_or_one_on_a_host_settled_card_changes_nothing() {
    let f = Fixture::new(false);
    let reason = || f.proposals.recent_decisions(BOT).unwrap()[0].reason.clone();
    let id = f.decline("Evening review", None);
    assert_eq!(reason(), None);
    let answer = f.try_respond(&id, "dismiss", Some("wrong_time")).unwrap();
    assert_eq!(answer.0, "dismissed", "the card stays turned down");
    f.try_respond(&id, "dismiss", Some("not_useful")).unwrap();
    assert_eq!(reason().as_deref(), Some("wrong_time"), "the first reason stands");
    assert_eq!(f.respond(&id, "accept").0, "dismissed", "a reason never reopens the card");
    assert!(f.routines.list(BOT).is_empty());
}

/// ts: the Bot's own routine ideas share the daily suggestion budget with skills and lessons; one the person asked for always shows and still counts
#[tokio::test]
async fn the_bots_own_routine_ideas_share_the_daily_suggestion_budget_with_skills_and_lessons_one_the_person_asked_for_always_shows_and_still_counts()
 {
    let (_root, budget) = budget();
    let f = Fixture::with_budget(false, Some(budget.clone()));
    // A skill and a lesson were offered earlier today: one suggestion left.
    offered(&budget, &["skill", "lesson"]);
    f.propose("Evening walk", true).unwrap();
    assert_eq!(budget.remaining(BOT).unwrap(), 0, "an asked-for routine counts toward the window");
    let shown = f.cards().len();
    assert_eq!(f.propose("Lunch break", false).unwrap_err().0, "suggestion_limit");
    assert_eq!(f.cards().len(), shown, "no card for the idea over the limit");
    f.propose("Lunch break", true).expect("the person asked for it, so a full window never holds it back");
    assert_eq!(f.cards().len(), shown + 1);
}

/// ts: a Bot's claim that the person asked counts for nothing in a turn the owner's message didn't start
#[tokio::test]
async fn a_bots_claim_that_the_person_asked_counts_for_nothing_in_a_turn_the_owners_message_didnt_start() {
    // A routine, Telegram, another Bot or a wake-up started this turn.
    let (_root, budget) = budget();
    let f = Fixture::with_budget(false, Some(budget.clone()));
    f.controls.owner_asked.store(false, Ordering::SeqCst);
    offered(&budget, &["skill", "lesson", "skill"]);
    assert_eq!(f.propose("Evening walk", true).unwrap_err().0, "suggestion_limit");
    assert!(f.cards().is_empty(), "no card");

    // Nor does the claim get past a same-name decline there.
    let fresh = Fixture::new(false);
    fresh.controls.owner_asked.store(false, Ordering::SeqCst);
    fresh.decline("One", None);
    assert_eq!(fresh.propose("One", true).unwrap_err().0, "declined_before");
}

/// ts: a revision cut short after its new card is shown still replaces the old card, even with both slots taken
#[tokio::test]
async fn a_revision_cut_short_after_its_new_card_is_shown_still_replaces_the_old_card_even_with_both_slots_taken() {
    let mut f = Fixture::new(false);
    let first = refusal_of(f.proposals.propose(BOT, daily("Weekly meal plan", "09:00")).unwrap()).unwrap();
    let second = f.propose("Gym reminder", false).unwrap();

    // The new card lands, then the old card's status write fails; Aiden quits.
    f.controls.status_append_fails.store(true, Ordering::SeqCst);
    assert!(f.proposals.revise(BOT, &first, daily("Weekly meal plan", "10:00")).is_err());
    f.controls.status_append_fails.store(false, Ordering::SeqCst);
    f.restart();

    let waiting = f.pending_ids();
    assert_eq!(waiting.len(), 2, "the replacement takes only the old card's slot");
    assert!(!waiting.contains(&first), "the old card no longer waits");
    assert_eq!(f.proposals.pending_count(BOT).unwrap(), 2);
    assert_eq!(f.propose("Third idea", false).unwrap_err().0, "too_many_pending");
    assert!(f.try_respond(&first, "accept", None).is_err(), "the old 09:00 card can't add its routine");
    assert!(f.routines.list(BOT).is_empty());
    let replacement = waiting.into_iter().find(|id| *id != second).unwrap();
    assert_eq!(
        *f.controls.revisions.lock().unwrap(),
        [(BOT.to_owned(), first, replacement.clone())],
        "the revision is reported once it finishes"
    );
    assert_eq!(f.statuses(), ["dismissed", "pending", "pending"]);
    assert_eq!(f.respond(&replacement, "accept").0, "accepted");
}

/// ts: a revision saved but never shown leaves the original card the one to answer
#[tokio::test]
async fn a_revision_saved_but_never_shown_leaves_the_original_card_the_one_to_answer() {
    let mut f = Fixture::new(false);
    let first = refusal_of(f.proposals.propose(BOT, daily("Weekly meal plan", "09:00")).unwrap()).unwrap();
    let second = f.propose("Gym reminder", false).unwrap();
    // Aiden quit after saving the replacement and before appending its card.
    f.save_replacement(&first);
    f.restart();

    assert_eq!(f.pending_ids(), [first.clone(), second]);
    assert!(f.try_respond(UNMARKED, "accept", None).is_err());
    assert_eq!(f.respond(&first, "accept").0, "accepted");
    assert_eq!(f.statuses(), ["accepted", "pending"]);
    assert_eq!(f.proposals.pending_count(BOT).unwrap(), 1);
}

/// ts: a revision whose card was shown just before Aiden quit still replaces the old card
#[tokio::test]
async fn a_revision_whose_card_was_shown_just_before_aiden_quit_still_replaces_the_old_card() {
    let mut f = Fixture::new(false);
    let first = refusal_of(f.proposals.propose(BOT, daily("Weekly meal plan", "09:00")).unwrap()).unwrap();
    let second = f.propose("Gym reminder", false).unwrap();
    // Aiden quit after appending the replacement's card and before saving that it was shown.
    let card = f.save_replacement(&first);
    f.appended.lock().unwrap().push((BOT_ROUTINE_PROPOSAL_ENTRY_KIND.to_owned(), card));
    f.restart();

    f.proposals.list(BOT).unwrap();
    assert_eq!(f.pending_ids(), [second, UNMARKED.to_owned()], "the shown replacement waits in the old card's slot");
    assert_eq!(f.statuses(), ["dismissed", "pending", "pending"], "no visible card is left without a record");
    let revisions = f.controls.revisions.lock().unwrap().clone();
    assert_eq!(revisions, [(BOT.to_owned(), first.clone(), UNMARKED.to_owned())]);
    assert!(f.try_respond(&first, "accept", None).is_err(), "the old 09:00 card can't add its routine");
    assert_eq!(f.respond(UNMARKED, "accept").0, "accepted");
    assert_eq!(f.statuses(), ["dismissed", "pending", "accepted"]);
}

/// ts: a routines call during a pause finishes a cut-short revision from its own conversation
#[tokio::test]
async fn a_routines_call_during_a_pause_finishes_a_cut_short_revision_from_its_own_conversation() {
    let mut f = Fixture::new(false);
    let first = refusal_of(f.proposals.propose(BOT, daily("Weekly meal plan", "09:00")).unwrap()).unwrap();
    let card = f.save_replacement(&first);
    f.appended.lock().unwrap().push((BOT_ROUTINE_PROPOSAL_ENTRY_KIND.to_owned(), card));
    f.restart();

    // The person pauses the Bot while its routines call runs: the session waits for the call, so
    // reading through it panics here.
    f.controls.session_closing.store(true, Ordering::SeqCst);
    let mut gym = daily_plan("propose");
    gym["name"] = json!("Gym reminder");
    let proposed = f.call(gym).await.unwrap();
    assert_eq!(proposed["ok"], true);
    f.controls.session_closing.store(false, Ordering::SeqCst);
    assert_eq!(
        f.pending_ids(),
        [UNMARKED.to_owned(), proposed["proposalId"].as_str().unwrap().to_owned()],
        "the shown replacement took the old card's place"
    );
}

/// ts: withdrawing a pending routine frees its slot without counting as a person decline
/// rust-only: main's "withdrawing a pending routine frees its slot without counting as a person
/// decline" (bot-routine-proposals.test.ts); this tree's copy of that file is older
#[tokio::test]
async fn withdrawing_a_pending_routine_frees_its_slot_without_counting_as_a_person_decline() {
    let f = Fixture::new(false);
    let first = f.call(daily_plan("propose")).await.unwrap();
    assert_eq!(f.pending_ids().len(), 1);

    let withdraw = json!({ "action": "withdraw", "proposalId": first["proposalId"] });
    let withdrawn = f.call(withdraw.clone()).await.unwrap();
    assert_eq!((&withdrawn["ok"], &withdrawn["proposalId"]), (&json!(true), &first["proposalId"]));
    assert!(f.pending_ids().is_empty());

    // Withdrawing a second time returns not_pending.
    let again = f.call(withdraw).await.unwrap();
    assert_eq!((&again["ok"], &again["code"]), (&json!(false), &json!("not_pending")));

    // The same idea may be suggested again at once.
    let retry = f.call(daily_plan("propose")).await.unwrap();
    assert_eq!(retry["ok"], true, "{retry}");
}

/// rust-only: a card whose Add routine already saved the routine can't be taken back
#[tokio::test]
async fn a_suggestion_already_added_is_not_withdrawn_and_an_unknown_one_is_refused() {
    let f = Fixture::new(false);
    let first = f.propose("Weekly meal plan", false).unwrap();
    f.accept_cut_short(&first);
    let refused = f.call(json!({ "action": "withdraw", "proposalId": first })).await.unwrap();
    assert_eq!(refused["code"], "not_pending", "{refused}");
    assert_eq!(f.routines.list(BOT).len(), 1);
    assert_eq!(f.appended.lock().unwrap().last().unwrap().1["status"], "accepted");

    let unknown = f.call(json!({ "action": "withdraw", "proposalId": UNMARKED })).await.unwrap();
    assert_eq!(unknown["code"], "not_found");
}
