//! port-of: main/services/bot-runtime/bot-starter.test.ts

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_session_service::{
    BotSendInput, BotSessionService, BotSessionServiceOptions, BotSessionState, create_bot_session_service,
};
use aiden_bot_runtime::bot_starter::{
    BotStartOptions, BotStarter, BotStarterBot, BotStarterCreateInput, BotStarterDeps, bot_first_create_input,
    create_bot_starter,
};
use aiden_bot_runtime::durable_harness::{DurableModelProvider, DurableModelRef, DurableModelRequest};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::live_projection::{BotTranscriptEntry, project_bot_transcript};
use aiden_bots::types::bot_has_no_job_yet;
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, Usage};

struct FauxModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    calls: AtomicUsize,
}

impl FauxModels {
    fn new(responses: Vec<AssistantMessage>) -> Arc<Self> {
        Arc::new(Self { responses: Mutex::new(VecDeque::from(responses)), calls: AtomicUsize::new(0) })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let msg = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| faux_text(""));
        Box::pin(async move { Ok(msg) })
    }
}

fn faux_text(text: &str) -> AssistantMessage {
    AssistantMessage {
        content: vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })],
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux-model".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

struct BotDirectory {
    keys_file: std::path::PathBuf,
    bots: Arc<Mutex<HashMap<String, BotStarterBot>>>,
    created: Arc<Mutex<Vec<BotStarterCreateInput>>>,
    next: Arc<AtomicUsize>,
    crash_after_create: Arc<AtomicBool>,
    crash_before_create: Arc<AtomicBool>,
}

impl BotDirectory {
    fn new(root: &Path, bots: Arc<Mutex<HashMap<String, BotStarterBot>>>) -> Arc<Self> {
        Arc::new(Self {
            keys_file: root.join("bot-creation-keys.json"),
            bots,
            created: Arc::new(Mutex::new(Vec::new())),
            next: Arc::new(AtomicUsize::new(0)),
            crash_after_create: Arc::new(AtomicBool::new(false)),
            crash_before_create: Arc::new(AtomicBool::new(false)),
        })
    }

    fn read_keys(&self) -> HashMap<String, String> {
        std::fs::read_to_string(&self.keys_file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn write_keys(&self, map: &HashMap<String, String>) {
        let _ = std::fs::write(&self.keys_file, serde_json::to_string(map).unwrap());
    }

    async fn make(&self, input: BotStarterCreateInput, bot_id: String) -> Result<BotStarterBot, String> {
        tokio::time::sleep(Duration::from_millis(15)).await;
        if self.crash_before_create.swap(false, Ordering::SeqCst) {
            return Err("simulated crash before create".to_owned());
        }
        let bot = BotStarterBot { id: bot_id, name: input.name.clone(), instructions: input.instructions.clone() };
        self.bots.lock().unwrap().insert(bot.id.clone(), bot.clone());
        self.created.lock().unwrap().push(input);
        if self.crash_after_create.swap(false, Ordering::SeqCst) {
            return Err("simulated crash after create".to_owned());
        }
        Ok(bot)
    }

    fn deps(self: &Arc<Self>, session: BotSessionService) -> BotStarterDeps {
        let d1 = Arc::clone(self);
        let d2 = Arc::clone(self);
        let d3 = Arc::clone(self);
        let d4 = Arc::clone(self);
        BotStarterDeps {
            find_bot_by_creation_key: Arc::new(move |key| {
                let d1 = Arc::clone(&d1);
                Box::pin(async move {
                    let mut keys = d1.read_keys();
                    let Some(bot_id) = keys.get(&key).cloned() else {
                        return Ok(None);
                    };
                    if let Some(bot) = d1.bots.lock().unwrap().get(&bot_id).cloned() {
                        return Ok(Some(bot));
                    }
                    keys.remove(&key);
                    d1.write_keys(&keys);
                    Ok(None)
                })
            }),
            mint_bot_id: Arc::new(move || format!("bot:{}", d2.next.fetch_add(1, Ordering::SeqCst) + 1)),
            reserve_creation: Arc::new(move |key, bot_id| {
                let d3 = Arc::clone(&d3);
                Box::pin(async move {
                    let mut keys = d3.read_keys();
                    keys.insert(key, bot_id);
                    d3.write_keys(&keys);
                    Ok(())
                })
            }),
            create_bot: Arc::new(move |input, _access, bot_id, _preset_id| {
                let d4 = Arc::clone(&d4);
                Box::pin(async move { d4.make(input, bot_id).await })
            }),
            add_paused_routine: None,
            session,
            on_intro_error: None,
            on_routine_error: None,
        }
    }
}

fn session_for(profile: &Path, faux: Arc<FauxModels>, has_model: bool) -> BotSessionService {
    create_bot_session_service(BotSessionServiceOptions {
        profile_dir: profile.to_path_buf(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(move |_| faux.clone()),
        build_registry: None,
        resolve_model: Arc::new(move |_| {
            Box::pin(async move {
                Ok(has_model
                    .then(|| DurableModelRef { provider: "faux".to_owned(), model_id: "faux-model".to_owned() }))
            })
        }),
        known_bot_ids: None,
        after_paused: Vec::new(),
        delete_effects: Vec::new(),
        on_pause_error: None,
        on_deleted: None,
        now: None,
    })
    .unwrap()
}

async fn visible_transcript(session: &BotSessionService, bot_id: &str) -> Vec<String> {
    let conv = session.conversation(bot_id).await.unwrap();
    let entries = project_bot_transcript(&conv.context(None).unwrap().entries);
    entries
        .into_iter()
        .map(|e| match e {
            BotTranscriptEntry::Assistant { text, .. } => format!("assistant:{text}"),
            BotTranscriptEntry::User { text, .. } => format!("user:{text}"),
            BotTranscriptEntry::Routine { text, .. } => format!("routine:{text}"),
            BotTranscriptEntry::ToolResult { .. } => "tool_result".to_owned(),
            BotTranscriptEntry::Notice { .. } => "notice".to_owned(),
            BotTranscriptEntry::QuestionAnswer { .. } => "question_answer".to_owned(),
            BotTranscriptEntry::HandoffResult { .. } => "handoff_result".to_owned(),
            BotTranscriptEntry::RoutinesSkipped { .. } => "routines_skipped".to_owned(),
        })
        .collect()
}

/// ts: Start Chat twice on one starter Bot makes one Bot and one self-intro
#[tokio::test]
async fn start_chat_twice_on_one_starter_bot_makes_one_bot_and_one_self_intro() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let faux = FauxModels::new(vec![faux_text("Hi, I'm your Meal Planner.\nA) Plan this week\nB) Make a list")]);
    let session = session_for(profile.path(), faux.clone(), true);
    let starter = create_bot_starter(dir.deps(session.clone()));
    let s1 = starter.clone();
    let s2 = starter.clone();
    let (first, second) = tokio::join!(
        s1.start_from_preset("meal-planner", BotStartOptions::default()),
        s2.start_from_preset("meal-planner", BotStartOptions::default()),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    let third = starter.start_from_preset("meal-planner", BotStartOptions::default()).await.unwrap();

    assert_eq!(dir.created.lock().unwrap().len(), 1);
    assert_eq!(first.bot.id, second.bot.id);
    assert_eq!(third.bot.id, first.bot.id);
    let created_count = [first.created, second.created, third.created].into_iter().filter(|&b| b).count();
    assert_eq!(created_count, 1);
    assert_eq!(dir.created.lock().unwrap()[0].name, "Meal Planner");

    if let BotSessionState::Running { submission_id } = session.state(&first.bot.id).await.unwrap() {
        session.await_reply(&first.bot.id, &submission_id, BotSignal::new()).await.unwrap();
    }
    assert_eq!(faux.calls(), 1);
    assert_eq!(
        visible_transcript(&session, &first.bot.id).await,
        vec!["assistant:Hi, I'm your Meal Planner.\nA) Plan this week\nB) Make a list"]
    );
    session.shutdown().await.unwrap();
}

/// ts: a starter Bot reaches its creator with the preset it came from
#[tokio::test]
async fn a_starter_bot_reaches_its_creator_with_the_preset_it_came_from() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let presets: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let session = session_for(profile.path(), FauxModels::new(vec![faux_text("Hi.")]), true);
    let mut deps = dir.deps(session.clone());
    let dir_c = Arc::clone(&dir);
    let presets_c = Arc::clone(&presets);
    deps.create_bot = Arc::new(move |input, _access, bot_id, preset_id| {
        let dir_c = Arc::clone(&dir_c);
        presets_c.lock().unwrap().push(preset_id.unwrap_or_else(|| "none".to_owned()));
        Box::pin(async move { dir_c.make(input, bot_id).await })
    });
    let starter = create_bot_starter(deps);
    starter.start_from_preset("meal-planner", BotStartOptions::default()).await.unwrap();
    assert_eq!(*presets.lock().unwrap(), vec!["meal-planner"]);
    session.shutdown().await.unwrap();
}

/// ts: the self-intro is not sent again when the Bot is reopened after a restart
#[tokio::test]
async fn the_self_intro_is_not_sent_again_when_the_bot_is_reopened_after_a_restart() {
    let profile = tempfile::tempdir().unwrap();
    let bots = Arc::new(Mutex::new(HashMap::new()));
    let dir = BotDirectory::new(profile.path(), Arc::clone(&bots));
    let faux = FauxModels::new(vec![faux_text("Hello, I'm your Researcher."), faux_text("never asked")]);
    let before = session_for(profile.path(), faux.clone(), true);
    let first = create_bot_starter(dir.deps(before.clone()))
        .start_from_preset("researcher", BotStartOptions::default())
        .await
        .unwrap();
    if let BotSessionState::Running { submission_id } = before.state(&first.bot.id).await.unwrap() {
        before.await_reply(&first.bot.id, &submission_id, BotSignal::new()).await.unwrap();
    }
    before.shutdown().await.unwrap();

    let after = session_for(profile.path(), faux.clone(), true);
    let starter = create_bot_starter(dir.deps(after.clone()));
    let again = starter.start_from_preset("researcher", BotStartOptions::default()).await.unwrap();
    starter.introduce(&again.bot.id).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(again.bot.id, first.bot.id);
    assert!(!again.created);
    assert!(!again.introduced);
    assert_eq!(faux.calls(), 1);
    assert_eq!(visible_transcript(&after, &first.bot.id).await, vec!["assistant:Hello, I'm your Researcher."]);
    after.shutdown().await.unwrap();
}

/// ts: a starter Bot without an AI model is created but does not introduce itself
#[tokio::test]
async fn a_starter_bot_without_an_ai_model_is_created_but_does_not_introduce_itself() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let faux = FauxModels::new(vec![faux_text("never")]);
    let session = session_for(profile.path(), faux.clone(), false);
    let result = create_bot_starter(dir.deps(session.clone()))
        .start_from_preset("inbox-helper", BotStartOptions::default())
        .await
        .unwrap();
    assert!(result.created);
    assert!(!result.introduced);
    assert_eq!(session.state(&result.bot.id).await.unwrap(), BotSessionState::NeedsModel);
    assert_eq!(faux.calls(), 0);
    session.shutdown().await.unwrap();
}

/// ts: a phone's Start Chat and the Mac's converge on one Bot and one self-intro
#[tokio::test]
async fn a_phones_start_chat_and_the_macs_converge_on_one_bot_and_one_self_intro() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let faux = FauxModels::new(vec![faux_text("Hi, I'm your Chief of Staff."), faux_text("never")]);
    let session = session_for(profile.path(), faux.clone(), true);
    let starter = create_bot_starter(dir.deps(session.clone()));
    let phone_audience: Arc<Mutex<Vec<BotStarterCreateInput>>> = Arc::new(Mutex::new(Vec::new()));
    let pa_c = Arc::clone(&phone_audience);
    let dir_c = Arc::clone(&dir);
    let from_phone: aiden_bot_runtime::bot_starter::BotStarterCustomCreate = Arc::new(move |input, bot_id, _| {
        pa_c.lock().unwrap().push(input.clone());
        let dir_c = Arc::clone(&dir_c);
        Box::pin(async move { dir_c.make(input, bot_id).await })
    });
    let s1 = starter.clone();
    let s2 = starter.clone();
    let (phone, mac) = tokio::join!(
        s1.start_from_preset(
            "chief-of-staff",
            BotStartOptions { create_bot: Some(Arc::clone(&from_phone)), ..Default::default() }
        ),
        s2.start_from_preset("chief-of-staff", BotStartOptions::default()),
    );
    let phone = phone.unwrap();
    let mac = mac.unwrap();
    let later = starter.start_from_preset("chief-of-staff", BotStartOptions::default()).await.unwrap();
    let later_phone = starter
        .start_from_preset("chief-of-staff", BotStartOptions { create_bot: Some(from_phone), ..Default::default() })
        .await
        .unwrap();

    assert_eq!(dir.created.lock().unwrap().len(), 1);
    assert_eq!(phone_audience.lock().unwrap().len(), 1);
    let ids: HashSet<_> = [&phone.bot.id, &mac.bot.id, &later.bot.id, &later_phone.bot.id].into_iter().collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(
        [phone.introduced, mac.introduced, later.introduced, later_phone.introduced],
        [true, false, false, false]
    );
    if let BotSessionState::Running { submission_id } = session.state(&phone.bot.id).await.unwrap() {
        session.await_reply(&phone.bot.id, &submission_id, BotSignal::new()).await.unwrap();
    }
    assert_eq!(faux.calls(), 1);
    session.shutdown().await.unwrap();
}

/// ts: a Bot that is already talking is never asked to introduce itself
#[tokio::test]
async fn a_bot_that_is_already_talking_is_never_asked_to_introduce_itself() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let faux = FauxModels::new(vec![faux_text("Sure, here is a plan."), faux_text("never")]);
    let session = session_for(profile.path(), faux.clone(), true);
    let bot = dir
        .make(
            BotStarterCreateInput {
                name: "Planner".to_owned(),
                instructions: String::new(),
                ..bot_first_create_input()
            },
            "bot:1".to_owned(),
        )
        .await
        .unwrap();
    let mut req = BotSendInput::new("Plan my week");
    req.request_id = Some("desk-1".to_owned());
    let sent = session.send(&bot.id, req).await.unwrap();
    session.await_reply(&bot.id, &sent.submission_id, BotSignal::new()).await.unwrap();

    let starter = create_bot_starter(dir.deps(session.clone()));
    assert!(!starter.introduce(&bot.id).await);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(faux.calls(), 1);
    assert_eq!(
        visible_transcript(&session, &bot.id).await,
        vec!["user:Plan my week", "assistant:Sure, here is a plan."]
    );
    session.shutdown().await.unwrap();
}

/// ts: a crash right after the starter Bot is created never makes a second Bot
#[tokio::test]
async fn a_crash_right_after_the_starter_bot_is_created_never_makes_a_second_bot() {
    let profile = tempfile::tempdir().unwrap();
    let bots = Arc::new(Mutex::new(HashMap::new()));
    let before = BotDirectory::new(profile.path(), Arc::clone(&bots));
    let session = session_for(profile.path(), FauxModels::new(vec![faux_text("Hi.")]), true);
    before.crash_after_create.store(true, Ordering::SeqCst);
    let err = create_bot_starter(before.deps(session.clone()))
        .start_from_preset("meal-planner", BotStartOptions::default())
        .await
        .unwrap_err();
    assert!(err.contains("simulated crash after create"));
    assert_eq!(bots.lock().unwrap().len(), 1);

    let after = BotDirectory::new(profile.path(), Arc::clone(&bots));
    let again = create_bot_starter(after.deps(session.clone()))
        .start_from_preset("meal-planner", BotStartOptions::default())
        .await
        .unwrap();
    assert_eq!(bots.lock().unwrap().len(), 1);
    let existing_id = bots.lock().unwrap().keys().next().unwrap().clone();
    assert_eq!(again.bot.id, existing_id);
    assert!(!again.created);
    session.shutdown().await.unwrap();
}

/// ts: a crash before the starter Bot is created leaves one Bot after the next tap
#[tokio::test]
async fn a_crash_before_the_starter_bot_is_created_leaves_one_bot_after_the_next_tap() {
    let profile = tempfile::tempdir().unwrap();
    let bots = Arc::new(Mutex::new(HashMap::new()));
    let before = BotDirectory::new(profile.path(), Arc::clone(&bots));
    let session = session_for(profile.path(), FauxModels::new(vec![faux_text("Hi.")]), true);
    before.crash_before_create.store(true, Ordering::SeqCst);
    let err = create_bot_starter(before.deps(session.clone()))
        .start_from_preset("researcher", BotStartOptions::default())
        .await
        .unwrap_err();
    assert!(err.contains("simulated crash before create"));
    assert_eq!(bots.lock().unwrap().len(), 0);

    let after = create_bot_starter(BotDirectory::new(profile.path(), Arc::clone(&bots)).deps(session.clone()));
    let first = after.start_from_preset("researcher", BotStartOptions::default()).await.unwrap();
    let second = after.start_from_preset("researcher", BotStartOptions::default()).await.unwrap();
    assert!(first.created);
    assert_eq!(second.bot.id, first.bot.id);
    assert_eq!(bots.lock().unwrap().len(), 1);
    session.shutdown().await.unwrap();
}

/// ts: a caller that defers the self-intro gets the Bot at once, and one later introduce sends it exactly once
#[tokio::test]
async fn a_caller_that_defers_the_self_intro_gets_the_bot_at_once_and_one_later_introduce_sends_it_exactly_once() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let faux = FauxModels::new(vec![faux_text("Hi, I'm your Meal Planner.")]);
    let session = session_for(profile.path(), faux.clone(), true);
    let starter = create_bot_starter(dir.deps(session.clone()));
    let result = starter
        .start_from_preset("meal-planner", BotStartOptions { introduce: false, ..Default::default() })
        .await
        .unwrap();
    assert!(result.created);
    assert!(!result.introduced);
    assert_eq!(faux.calls(), 0);

    let _ = tokio::join!(starter.introduce(&result.bot.id), starter.introduce(&result.bot.id));
    if let BotSessionState::Running { submission_id } = session.state(&result.bot.id).await.unwrap() {
        session.await_reply(&result.bot.id, &submission_id, BotSignal::new()).await.unwrap();
    }
    assert_eq!(faux.calls(), 1);
    assert_eq!(visible_transcript(&session, &result.bot.id).await, vec!["assistant:Hi, I'm your Meal Planner."]);
    session.shutdown().await.unwrap();
}

/// ts: a Template shown at an older version refuses to create anything
#[tokio::test]
async fn a_template_shown_at_an_older_version_refuses_to_create_anything() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let session = session_for(profile.path(), FauxModels::new(vec![faux_text("never")]), true);
    let starter = create_bot_starter(dir.deps(session.clone()));
    let err = starter
        .start_from_preset("meal-planner", BotStartOptions { version: Some(999), ..Default::default() })
        .await
        .unwrap_err();
    assert!(err.contains("This template changed"));
    assert_eq!(dir.created.lock().unwrap().len(), 0);
    assert!(starter.preset_bots().await.unwrap().is_empty());
    session.shutdown().await.unwrap();
}

/// ts: creating a Template twice opens the Bot it made, and its routine arrives paused once
#[tokio::test]
async fn creating_a_template_twice_opens_the_bot_it_made_and_its_routine_arrives_paused_once() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let routines: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let session = session_for(profile.path(), FauxModels::new(vec![faux_text("Hi."), faux_text("never")]), true);
    let mut deps = dir.deps(session.clone());
    let routines_c = Arc::clone(&routines);
    deps.add_paused_routine = Some(Arc::new(move |bot_id, routine| {
        routines_c.lock().unwrap().push((bot_id, routine.name));
        Box::pin(async { Ok(()) })
    }));
    let starter = create_bot_starter(deps);
    let first = starter
        .start_from_preset("meal-planner", BotStartOptions { version: Some(1), introduce: false, ..Default::default() })
        .await
        .unwrap();
    let again = starter
        .start_from_preset("meal-planner", BotStartOptions { version: Some(1), introduce: false, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(again.bot.id, first.bot.id);
    assert!(!again.created);
    assert_eq!(dir.created.lock().unwrap().len(), 1);
    let added_bots: Vec<_> = routines.lock().unwrap().iter().map(|(b, _)| b.clone()).collect();
    assert_eq!(added_bots, vec![first.bot.id.clone()]);
    assert_eq!(starter.preset_bots().await.unwrap(), HashMap::from([("meal-planner".to_owned(), first.bot.id)]));
    session.shutdown().await.unwrap();
}

/// ts: a routine that cannot be added still leaves the Template's Bot
#[tokio::test]
async fn a_routine_that_cannot_be_added_still_leaves_the_templates_bot() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let failures: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let session = session_for(profile.path(), FauxModels::new(vec![faux_text("Hi.")]), true);
    let mut deps = dir.deps(session.clone());
    deps.add_paused_routine = Some(Arc::new(|_, _| Box::pin(async { Err("routines are offline".to_owned()) })));
    let failures_c = Arc::clone(&failures);
    deps.on_routine_error = Some(Arc::new(move |bot_id, _| failures_c.lock().unwrap().push(bot_id.to_owned())));
    let starter = create_bot_starter(deps);
    let result = starter
        .start_from_preset("chief-of-staff", BotStartOptions { introduce: false, ..Default::default() })
        .await
        .unwrap();
    assert!(result.created);
    assert_eq!(*failures.lock().unwrap(), vec![result.bot.id]);
    session.shutdown().await.unwrap();
}

/// ts: the silent first Bot is made once, however often onboarding asks
#[tokio::test]
async fn the_silent_first_bot_is_made_once_however_often_onboarding_asks() {
    let profile = tempfile::tempdir().unwrap();
    let dir = BotDirectory::new(profile.path(), Arc::new(Mutex::new(HashMap::new())));
    let presets: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let faux = FauxModels::new(vec![faux_text("Hi, I'm Chief. What should I help with?"), faux_text("never")]);
    let session = session_for(profile.path(), faux.clone(), true);
    let mut deps = dir.deps(session.clone());
    let dir_c = Arc::clone(&dir);
    let presets_c = Arc::clone(&presets);
    deps.create_bot = Arc::new(move |input, _access, bot_id, preset_id| {
        presets_c.lock().unwrap().push(preset_id);
        let dir_c = Arc::clone(&dir_c);
        Box::pin(async move { dir_c.make(input, bot_id).await })
    });
    let starter: BotStarter = create_bot_starter(deps);
    let s1 = starter.clone();
    let s2 = starter.clone();
    let (first, second) =
        tokio::join!(s1.start_first(BotStartOptions::default()), s2.start_first(BotStartOptions::default()));
    let first = first.unwrap();
    let second = second.unwrap();
    let third = starter.start_first(BotStartOptions::default()).await.unwrap();

    assert_eq!(dir.created.lock().unwrap().len(), 1);
    let ids: HashSet<_> = [&first.bot.id, &second.bot.id, &third.bot.id].into_iter().collect();
    assert_eq!(ids.len(), 1);
    assert_eq!([first.introduced, second.introduced, third.introduced], [true, false, false]);
    assert_eq!(dir.created.lock().unwrap()[0].name, "Chief");
    assert!(bot_has_no_job_yet(&dir.created.lock().unwrap()[0].instructions));
    assert_eq!(*presets.lock().unwrap(), vec![None]);
    assert!(starter.preset_bots().await.unwrap().is_empty());
    if let BotSessionState::Running { submission_id } = session.state(&first.bot.id).await.unwrap() {
        session.await_reply(&first.bot.id, &submission_id, BotSignal::new()).await.unwrap();
    }
    assert_eq!(faux.calls(), 1);
    session.shutdown().await.unwrap();
}

/// ts: a restart after the first Bot was made finds it instead of making another
#[tokio::test]
async fn a_restart_after_the_first_bot_was_made_finds_it_instead_of_making_another() {
    let profile = tempfile::tempdir().unwrap();
    let bots = Arc::new(Mutex::new(HashMap::new()));
    let session = session_for(profile.path(), FauxModels::new(vec![]), true);
    let first = create_bot_starter(BotDirectory::new(profile.path(), Arc::clone(&bots)).deps(session.clone()))
        .start_first(BotStartOptions { introduce: false, ..Default::default() })
        .await
        .unwrap();
    let again = create_bot_starter(BotDirectory::new(profile.path(), Arc::clone(&bots)).deps(session.clone()))
        .start_first(BotStartOptions { introduce: false, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(bots.lock().unwrap().len(), 1);
    assert_eq!(again.bot.id, first.bot.id);
    assert!(!again.created);
    session.shutdown().await.unwrap();
}
