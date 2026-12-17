//! Chats a Bot starts in the person's workspaces: where it may start them, how their endings reach
//! it, and what its settings show (`bot-workspace-chats.ts`, `child-chats-main.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};

use aiden_bot_handlers::ipc::{BotHandlerRegistry, from_serde_value, to_serde_value};
use aiden_bot_runtime::bot_session_service::{BotSendInput, BotSessionErrorReason};
use aiden_bot_runtime::live_projection::BotTurnIntent;
use aiden_bots::workspace_chats::places::parse_bot_chat_places;
use aiden_chat_orchestration::child_chats::bot_lead::BotStartWorkspace;
use aiden_chat_orchestration::child_chats::completion_delivery::{BotChatEndingDelivery, CompletionNoticeOutcome};
use serde_json::{Value, json};

use super::handlers::{blocking, extract_bot_id};
use super::runtime::DesktopBotRuntime;
use super::tools::{DesktopWorkspaceChatsHost, is_project_workspace, workspace_chats_enabled, workspace_records};
use crate::child_chats::{BotLeadPort, DesktopChildChats};

const GONE: &str = "This Bot is no longer available.";

/// The Bots as leads of chats.
struct BotLeads(Weak<DesktopBotRuntime>);

impl BotLeadPort for BotLeads {
    fn name(&self, bot_id: &str) -> Option<String> {
        let runtime = self.0.upgrade()?;
        runtime.bot_store.get(bot_id).ok().flatten().map(|bot| bot.name)
    }

    fn workspace(&self, workspace_id: &str) -> Option<BotStartWorkspace> {
        let runtime = self.0.upgrade()?;
        let record = workspace_records(&runtime.tool_ctx.stores)
            .into_iter()
            .find(|record| text(record, "id") == workspace_id)?;
        let flag = |key: &str| record.get(key).and_then(Value::as_bool) == Some(true);
        Some(BotStartWorkspace {
            id: workspace_id.to_owned(),
            name: text(&record, "name").to_owned(),
            folder_path: record.get("folderPath").and_then(Value::as_str).map(str::to_owned),
            scratch: flag("scratch"),
            no_workspace: flag("noWorkspace"),
        })
    }

    fn may_start_in(&self, bot_id: &str, workspace_id: &str) -> bool {
        self.0.upgrade().is_some_and(|runtime| places_host(&runtime, bot_id).approval_for(workspace_id).is_some())
    }

    /// A Bot is told with a turn of its own; a queued turn waits for the one running.
    fn tell(
        &self,
        ending: BotChatEndingDelivery,
    ) -> Pin<Box<dyn Future<Output = Result<CompletionNoticeOutcome, String>> + Send>> {
        let runtime = self.0.upgrade();
        Box::pin(async move {
            let Some(runtime) = runtime else {
                return Ok(CompletionNoticeOutcome::Dropped { reason: "unavailable".to_owned(), gone: false });
            };
            if runtime.bot_store.get(&ending.bot_id).map_err(|error| error.to_string())?.is_none() {
                return Ok(CompletionNoticeOutcome::Dropped { reason: "bot-gone".to_owned(), gone: true });
            }
            let mut input = BotSendInput::new(ending.text);
            input.request_id = Some(ending.request_id);
            input.routine_label = Some(ending.label);
            input.if_not_interrupted = true;
            Ok(match runtime.sessions.try_send(&ending.bot_id, input).await {
                Ok(sent) => CompletionNoticeOutcome::Queued { message_id: sent.submission_id },
                // Paused, interrupted, out of budget or without a model: it stays owed and goes
                // with the next ending or start.
                Err(refused) => CompletionNoticeOutcome::Dropped {
                    reason: refused.reason.map_or("unavailable", BotSessionErrorReason::as_str).to_owned(),
                    gone: false,
                },
            })
        })
    }
}

impl DesktopBotRuntime {
    /// Lets Bots lead chats. The person's Stop, from any surface, stops the chats a Bot started
    /// too; the watchdog's stop of a stalled run announces nothing, so it leaves them running.
    pub fn attach_child_chats(self: &Arc<Self>, chats: &Arc<DesktopChildChats>) {
        if !self.services.attach_child_chats(chats) {
            return;
        }
        chats.connect_bots(Arc::new(BotLeads(Arc::downgrade(self))));
        let chats = Arc::downgrade(chats);
        // Listens for as long as the runtime lives.
        drop(self.live_turn_intents.on_intent(Arc::new(move |bot_id, intent| {
            if intent == BotTurnIntent::Stopping
                && let Some(chats) = chats.upgrade()
            {
                chats.bot_stopped(bot_id);
            }
            Ok(())
        })));
    }
}

fn text<'a>(record: &'a Value, key: &str) -> &'a str {
    record.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn places_host(runtime: &DesktopBotRuntime, bot_id: &str) -> DesktopWorkspaceChatsHost {
    DesktopWorkspaceChatsHost::new(&runtime.tool_ctx, &runtime.services, bot_id)
}

fn existing_bot(runtime: &DesktopBotRuntime, bot_id: &str) -> Result<(), String> {
    let found = runtime.bot_store.get(bot_id).map_err(|error| error.to_string())?;
    found.map(drop).ok_or_else(|| GONE.to_owned())
}

/// What the Bot's settings show: its list and the project workspaces it could add (worktrees come
/// with their repository).
fn places_view(runtime: &DesktopBotRuntime, bot_id: &str) -> Value {
    let places = places_host(runtime, bot_id).places_for_bot();
    let projects: Vec<Value> = workspace_records(&runtime.tool_ctx.stores)
        .into_iter()
        .filter(|record| is_project_workspace(record) && record.get("managedWorktree").is_none_or(Value::is_null))
        .collect();
    let shown = |record: &Value| {
        json!({
            "workspaceId": text(record, "id"), "name": text(record, "name"), "folderPath": text(record, "folderPath"),
        })
    };
    let listed: Vec<Value> = places
        .iter()
        .filter_map(|place| {
            let mut row = shown(projects.iter().find(|record| text(record, "id") == place.workspace_id)?);
            row["approval"] = json!(place.approval);
            Some(row)
        })
        .collect();
    let available: Vec<Value> = projects
        .iter()
        .filter(|record| !places.iter().any(|place| place.workspace_id == text(record, "id")))
        .map(shown)
        .collect();
    json!({
        "places": listed, "available": available, "enabled": workspace_chats_enabled(&runtime.tool_ctx.stores),
    })
}

fn set_places(runtime: &DesktopBotRuntime, bot_id: &str, places: Option<&Value>) -> Result<Value, String> {
    existing_bot(runtime, bot_id)?;
    let places = places.filter(|places| places.is_array()).ok_or("Invalid workspaces.")?;
    // Only project workspaces that exist now are kept; the view leaves out the rest.
    let view = places_view(runtime, bot_id);
    let known = |id: &str| {
        ["places", "available"]
            .iter()
            .filter_map(|list| view[list].as_array())
            .flatten()
            .any(|row| text(row, "workspaceId") == id)
    };
    let kept: Vec<_> = parse_bot_chat_places(places).into_iter().filter(|place| known(&place.workspace_id)).collect();
    runtime.services.chat_place_store.set(bot_id, &kept)?;
    Ok(places_view(runtime, bot_id))
}

/// A chat id: 1 to 128 letters, digits, dots, dashes and underscores.
fn chat_id(value: &Value) -> Result<String, String> {
    let id = text(value, "chatId");
    let valid = (1..=128).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if valid { Ok(id.to_owned()) } else { Err("Invalid chat.".to_owned()) }
}

pub(super) fn register(registry: &mut BotHandlerRegistry, runtime: &Arc<DesktopBotRuntime>) {
    let rt = Arc::clone(runtime);
    registry.register(
        "bots:chatPlaces",
        Arc::new(move |_owner, input| {
            let rt = Arc::clone(&rt);
            Box::pin(blocking(move || {
                let bot_id = extract_bot_id(&input)?;
                existing_bot(&rt, &bot_id)?;
                Ok(from_serde_value(&places_view(&rt, &bot_id)))
            }))
        }),
    );
    let rt = Arc::clone(runtime);
    registry.register(
        "bots:setChatPlaces",
        Arc::new(move |_owner, input| {
            let rt = Arc::clone(&rt);
            Box::pin(blocking(move || {
                let bot_id = extract_bot_id(&input)?;
                set_places(&rt, &bot_id, to_serde_value(&input).get("places")).map(|view| from_serde_value(&view))
            }))
        }),
    );
    let rt = Arc::clone(runtime);
    registry.register(
        "bots:startedChats",
        Arc::new(move |_owner, input| {
            let rt = Arc::clone(&rt);
            Box::pin(async move {
                let bot_id = extract_bot_id(&input)?;
                existing_bot(&rt, &bot_id)?;
                let chats = match rt.services.child_chats() {
                    Some(chats) => chats.bot_started_chats(&bot_id).await?,
                    None => Vec::new(),
                };
                let chats = serde_json::to_value(chats).map_err(|error| error.to_string())?;
                Ok(from_serde_value(&chats))
            })
        }),
    );
    let rt = Arc::clone(runtime);
    registry.register(
        "bots:stopStartedChat",
        Arc::new(move |_owner, input| {
            let rt = Arc::clone(&rt);
            Box::pin(async move {
                let bot_id = extract_bot_id(&input)?;
                let chat_id = chat_id(&to_serde_value(&input))?;
                let chats = rt.services.child_chats().ok_or("This Bot didn't start that chat.")?;
                chats.stop_bot_started_chat(&bot_id, &chat_id).await?;
                Ok(from_serde_value(&json!({ "ok": true })))
            })
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use aiden_chat_orchestration::child_chats::service::{
        ChildChatSendOptions, ChildChatStartOutcome, ChildChatStartRequest, ChildChatWorkspaceMode,
    };
    use aiden_rune_test::Harness;

    /// A Bot whose model answers nowhere, and two project folders.
    fn test_app() -> (tempfile::TempDir, App, String, tokio::runtime::Runtime) {
        let (dir, app, bot) = super::super::tools::tests::test_app_with_bot();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("rt");
        app.services.child_chats.attach_runtime(rt.handle().clone());
        for (id, name) in [("repo", "Repo"), ("other", "Other")] {
            let folder = dir.path().join(id);
            std::fs::create_dir_all(&folder).expect("project folder");
            let record = aiden_json::json!({
                "id": id, "name": name, "folderPath": folder.to_string_lossy().into_owned(), "permission": "ask",
                "createdAt": 1_767_225_600_000.0, "updatedAt": 1_767_225_600_000.0,
            });
            app.services.bots.runtime.tool_ctx.stores.save_workspace(&record, None).expect("save workspace");
        }
        (dir, app, bot.id, rt)
    }

    fn lead_chat(app: &App, bot: &str) -> String {
        super::super::execution_port::canonical_chat_id(&app.services.bots.runtime.app_service, bot)
            .expect("the Bot's own chat")
    }

    /// Runs `work` while the app's own loop answers it.
    fn with_app<T: Send + 'static>(
        h: &mut Harness<App>,
        rt: &tokio::runtime::Runtime,
        work: impl Future<Output = T> + Send + 'static,
    ) -> T {
        let work = rt.spawn(work);
        for _ in 0..1_000 {
            if work.is_finished() {
                break;
            }
            h.update(|app, tx| {
                crate::app::poll(app, 0.0, tx);
            });
            std::thread::park_timeout(std::time::Duration::from_millis(10));
        }
        assert!(work.is_finished(), "the work never settled");
        rt.block_on(work).expect("join")
    }

    fn call(
        h: &mut Harness<App>,
        rt: &tokio::runtime::Runtime,
        channel: &'static str,
        input: Value,
    ) -> Result<Value, String> {
        let bots = Arc::clone(&h.state().services.bots);
        with_app(h, rt, async move { bots.call(channel, input).await })
    }

    fn start_in(
        h: &mut Harness<App>,
        bot: &str,
        rt: &tokio::runtime::Runtime,
        key: &str,
        place: &str,
    ) -> ChildChatStartOutcome {
        let request = ChildChatStartRequest {
            title: "Fix the footer".to_owned(),
            task: "Fix it.".to_owned(),
            model: None,
            place: Some(place.to_owned()),
            workspace: ChildChatWorkspaceMode::Same,
            base_ref: None,
            branch_name: None,
            result_schema: None,
        };
        let chats = Arc::clone(&h.state().services.child_chats.child_chats);
        let (lead, key) = (lead_chat(h.state(), bot), key.to_owned());
        let start = async move { chats.start(&lead, &key, &[request], ChildChatSendOptions::default()).await };
        with_app(h, rt, start).expect("start").remove(0)
    }

    fn started(app: &App, bot: &str, rt: &tokio::runtime::Runtime) -> Value {
        rt.block_on(app.services.bots.call("bots:startedChats", json!({ "botId": bot }))).expect("started chats")
    }

    #[test]
    fn a_bot_starts_chats_only_in_the_workspaces_the_person_listed() {
        let (_dir, app, bot, rt) = test_app();
        let mut h = Harness::mount(app, |_, _| rune::col(), (100.0, 100.0), true);
        let refused = start_in(&mut h, &bot, &rt, "call-1", "repo");
        let ChildChatStartOutcome::Failed { error, .. } = refused else { panic!("started: {refused:?}") };
        assert!(error.contains("You may not start chats in “Repo”"), "{error}");
        assert_eq!(started(h.state(), &bot, &rt), json!([]));

        let input = json!({ "botId": bot, "places": [
            { "workspaceId": "repo", "approval": "always" }, { "workspaceId": "gone", "approval": "ask" },
        ] });
        let view = call(&mut h, &rt, "bots:setChatPlaces", input).expect("save the list");
        assert_eq!(view["places"].as_array().map(Vec::len), Some(1), "an unknown workspace is dropped: {view}");
        assert_eq!(view["places"][0]["approval"], "always");
        assert_eq!(view["available"][0]["workspaceId"], "other");
        let read = call(&mut h, &rt, "bots:chatPlaces", json!({ "botId": bot })).expect("read");
        assert_eq!(read, view);

        start_in(&mut h, &bot, &rt, "call-2", "repo");
        let link = h.state().services.child_chats.links.all().remove(0);
        assert_eq!(link.lead_bot_id.as_deref(), Some(bot.as_str()));
        assert_eq!(link.lead_chat_id, lead_chat(h.state(), &bot));
        let listed = started(h.state(), &bot, &rt);
        assert_eq!(listed[0]["chatId"], link.child_chat_id.as_str());
        assert_eq!(listed[0]["title"], "Fix the footer");

        let refused = start_in(&mut h, &bot, &rt, "call-3", "other");
        assert!(matches!(refused, ChildChatStartOutcome::Failed { .. }));
        assert_eq!(h.state().services.child_chats.links.all().len(), 1);
    }

    #[test]
    fn only_the_bot_that_started_a_chat_can_stop_it_and_an_unknown_bot_is_refused() {
        let (_dir, app, bot, rt) = test_app();
        let mut h = Harness::mount(app, |_, _| rune::col(), (100.0, 100.0), true);
        call(
            &mut h,
            &rt,
            "bots:setChatPlaces",
            json!({ "botId": bot, "places": [{ "workspaceId": "repo", "approval": "ask" }] }),
        )
        .expect("save the list");
        start_in(&mut h, &bot, &rt, "call-1", "repo");
        let chat_id = h.state().services.child_chats.links.all().remove(0).child_chat_id;
        call(&mut h, &rt, "bots:stopStartedChat", json!({ "botId": bot, "chatId": chat_id })).expect("its own chat");
        for other in ["bot-other", "missing"] {
            let refused = call(&mut h, &rt, "bots:stopStartedChat", json!({ "botId": other, "chatId": chat_id }));
            assert_eq!(refused, Err("This Bot didn't start that chat.".to_owned()));
        }
        let gone = call(&mut h, &rt, "bots:setChatPlaces", json!({ "botId": "missing", "places": [] }));
        assert_eq!(gone, Err(GONE.to_owned()));
    }

    #[test]
    fn deleting_a_bot_forgets_its_workspaces_and_keeps_the_chats_it_started() {
        let (_dir, app, bot, rt) = test_app();
        let mut h = Harness::mount(app, |_, _| rune::col(), (100.0, 100.0), true);
        let places = json!({ "botId": bot, "places": [{ "workspaceId": "repo", "approval": "ask" }] });
        call(&mut h, &rt, "bots:setChatPlaces", places).expect("save the list");
        start_in(&mut h, &bot, &rt, "call-1", "repo");
        let sessions = h.state().services.bots.runtime.sessions.clone();
        let gone = bot.clone();
        with_app(&mut h, &rt, async move { sessions.delete_bot(&gone).await }).expect("delete");
        assert!(h.state().services.bots.runtime.services.chat_place_store.list(&bot).is_empty());
        assert_eq!(h.state().services.child_chats.links.all().len(), 1, "the chat and its limits stay");
    }

    #[test]
    fn an_ending_for_a_deleted_bot_is_dropped_for_good() {
        let (_dir, app, bot, rt) = test_app();
        let leads = BotLeads(Arc::downgrade(&app.services.bots.runtime));
        let ending = |bot: &str| BotChatEndingDelivery {
            bot_id: bot.to_owned(),
            lead_chat_id: "chat-lead".to_owned(),
            text: "“Fix the footer” finished.".to_owned(),
            request_id: "ending-1".to_owned(),
            label: "Started chat finished".to_owned(),
        };
        let outcome = rt.block_on(leads.tell(ending("missing"))).expect("tell");
        assert!(matches!(outcome, CompletionNoticeOutcome::Dropped { gone: true, .. }), "{outcome:?}");
        // A paused Bot takes no turn now, so the ending stays owed.
        let by = aiden_bots::pause_store::BotPauseOrigin::Mac;
        rt.block_on(app.services.bots.runtime.sessions.pause(&bot, by)).expect("pause");
        let outcome = rt.block_on(leads.tell(ending(&bot))).expect("tell");
        assert!(matches!(outcome, CompletionNoticeOutcome::Dropped { gone: false, .. }), "{outcome:?}");
    }
}
