//! Settings panels and App Proposal cards as paired phones reach them
//! (`main/services/aiden-remote-app-controls.ts` and `aiden-remote-app-proposals.ts`, Remote
//! revisions 32 and 75).

use std::sync::Arc;

use aiden_app_proposals::{ProposalKind, web_search_proposal_uses_custom_endpoint};
use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value};
use aiden_remote_host::app_proposals::{CardAccess, CardAuthority, ProposalHost, RemoteAppProposals};
use aiden_remote_host::ports::AppControlsPort;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_settings_service::app_controls::{app_control_policy, parse_app_control_operation};
use aiden_settings_service::app_controls_service::{AppControlContext, AppControlSnapshot};
use aiden_shared::app_controls::parse_app_control_panels;
use tokio::runtime::Handle;

use super::host::{Host, settings_in_force, text};
use crate::app::App;
use crate::app_controls::DesktopAppControls;

const NO_CHANGE: &str = "This device does not have permission to change this setting.";

fn consented(settings: &Object) -> bool {
    settings.get("remoteAppControlsEnabled") == Some(&Value::Bool(true))
}

/// `remoteAppControls.enabled()`: the person lets paired devices use chat controls right now.
/// Settings that cannot be read allow nothing.
fn offered(stores: &PortableConfigStores) -> bool {
    settings_in_force(stores).is_ok_and(|settings| consented(&settings) && app_control_policy(&settings) != "disabled")
}

/// [`offered`], as the paired devices' progress channel asks it.
pub fn controls_enabled(stores: Arc<PortableConfigStores>) -> Arc<dyn Fn() -> BoxFut<'static, bool> + Send + Sync> {
    Arc::new(move || {
        let enabled = offered(&stores);
        Box::pin(async move { enabled })
    })
}

/// What the Remote server serves paired phones besides the chat itself.
#[derive(Clone)]
pub struct RemoteCards {
    controls: Arc<Panels>,
    proposals: Arc<RemoteAppProposals>,
}

impl RemoteCards {
    /// Serves them from `extensions`.
    pub fn mount(self, extensions: &mut aiden_remote_server::router::RouterExtensions) {
        extensions.app_controls_enabled = true;
        extensions.app_controls = Some(self.controls);
        extensions.app_proposals = Some(self.proposals);
    }
}

impl App {
    /// This app's settings panels and proposal cards for paired phones.
    pub fn remote_cards(&self) -> RemoteCards {
        let proposals = self.app_proposals_service();
        let host = Arc::clone(&proposals.host);
        RemoteCards {
            controls: Arc::new(Panels { controls: self.app_controls_service(), host: Arc::clone(&host) }),
            proposals: RemoteAppProposals::new(Arc::clone(&proposals.service), host),
        }
    }
}

impl ProposalHost for Host {
    fn remote_controls_enabled(&self) -> bool {
        self.settings().is_ok_and(|settings| consented(&settings))
    }

    fn app_control_enabled(&self) -> bool {
        self.settings().is_ok_and(|settings| app_control_policy(&settings) != "disabled")
    }

    fn chat(&self, chat_id: &str) -> HostResult<Option<Object>> {
        self.chats.get(chat_id).map_err(|error| HostError::msg(error.to_string()))
    }

    fn eligible_now(&self, kind: ProposalKind, payload: &Value) -> bool {
        if kind != ProposalKind::SystemWebSearch {
            return true;
        }
        let (Ok(settings), Ok(local)) = (self.stores.settings.load(), self.stores.local.load()) else { return false };
        let current = crate::turns::tools::resolve_web_search_settings(Some(&settings), Some(&local));
        !web_search_proposal_uses_custom_endpoint(payload, &current)
    }
}

/// `remoteAppControls`.
#[derive(Clone)]
struct Panels {
    controls: Arc<DesktopAppControls>,
    host: Arc<Host>,
}

/// A settings panel one of an ordinary chat's messages shows.
struct Panel {
    topic: String,
    workspace_id: Option<String>,
}

fn denied(message: &str) -> HostError {
    HostError::service(ErrorCode::CapabilityDenied, message, 403)
}

impl Panels {
    fn chat_panel(&self, chat_id: &str, panel_id: &str) -> HostResult<Option<Panel>> {
        let Some(chat) = self.host.chat(chat_id)?.filter(|chat| text(chat, "botId").is_none()) else {
            return Ok(None);
        };
        let messages = chat.get("messages").and_then(Value::as_array).into_iter().flatten();
        let panel = messages
            .filter_map(|message| parse_app_control_panels(message.get("appPanels")))
            .flatten()
            .find(|panel| panel.get("id").and_then(Value::as_str) == Some(panel_id));
        let workspace_id = chat.get("workspaceId").and_then(Value::as_str);
        Ok(panel.filter(|panel| panel.get("workspaceId").and_then(Value::as_str) == workspace_id).and_then(|panel| {
            let topic = panel.get("topic")?.as_str()?.to_owned();
            Some(Panel { topic, workspace_id: workspace_id.map(str::to_owned) })
        }))
    }

    /// `target(authority, chatId, panelId)`, for a device its route has just authorized.
    fn target(&self, authority: &CardAuthority, chat_id: &str, panel_id: &str) -> HostResult<Panel> {
        if !(authority.current)() || !self.host.remote_controls_enabled() {
            return Err(denied(
                "Allow paired-device chat controls in Aiden Agent on your computer first, in Settings → Approvals & Automation → Controls in chat.",
            ));
        }
        self.chat_panel(chat_id, panel_id)?
            .filter(|_| (authority.current)())
            .ok_or_else(|| HostError::service(ErrorCode::NotFound, "This settings panel is unavailable.", 404))
    }

    /// The panel as this device may use it.
    fn snapshot(&self, authority: &CardAuthority, panel: &Panel) -> HostResult<AppControlSnapshot> {
        if panel.topic == "memory" && !authority.has(Capability::WorkspaceRead) {
            return Err(denied("Memory controls require workspace read access."));
        }
        let context = AppControlContext {
            actor: &format!("remote:{}", authority.device_id),
            workspace_id: panel.workspace_id.as_deref(),
            target: "Paired computer",
            human_gesture: true,
            allowed_controls: None,
            remote: true,
            is_current: &|| (authority.current)(),
            authorize: None,
        };
        let mut snapshot = self.controls.service.snapshot(&panel.topic, &context).map_err(HostError::msg)?;
        for row in &mut snapshot.rows {
            if !authority.has(Capability::AppControlsRespond)
                || (row.id.starts_with("memory.") && !authority.has(Capability::WorkspaceManage))
            {
                row.disabled_reason = Some(NO_CHANGE);
            }
        }
        Ok(snapshot)
    }

    /// Runs one change. `runtime` asks the device's authority again while it is applied.
    fn change(
        &self,
        authority: &CardAuthority,
        (chat_id, panel_id): (&str, &str),
        body: &Value,
        runtime: &Handle,
    ) -> HostResult<Value> {
        let panel = self.target(authority, chat_id, panel_id)?;
        let snapshot = self.snapshot(authority, &panel)?;
        let allowed: Vec<&str> =
            snapshot.rows.iter().filter(|row| row.disabled_reason.is_none()).map(|row| row.id).collect();
        let authorize = || {
            runtime.block_on((authority.authorize)(CardAccess::Read)).map_err(|error| error.to_string())?;
            let shown = self.chat_panel(chat_id, panel_id).map_err(|error| error.to_string())?;
            if shown.is_some_and(|now| now.workspace_id == panel.workspace_id) && self.host.remote_controls_enabled() {
                Ok(())
            } else {
                Err("This control target is no longer authorized.".to_owned())
            }
        };
        let context = AppControlContext {
            actor: &format!("remote:{}", authority.device_id),
            workspace_id: panel.workspace_id.as_deref(),
            target: "Paired computer",
            human_gesture: true,
            allowed_controls: Some(&allowed),
            remote: true,
            is_current: &|| (authority.current)(),
            authorize: Some(&authorize),
        };
        self.controls.service.apply(body, &context).map(|receipt| receipt.to_value()).map_err(|error| refusal(&error))
    }
}

fn refusal(error: &str) -> HostError {
    let error = error.to_lowercase();
    if ["not authorized", "disabled", "authority changed", "no longer", "permission"]
        .iter()
        .any(|reason| error.contains(reason))
    {
        denied("This control is no longer authorized. Refresh the computer's current permissions.")
    } else {
        HostError::service(
            ErrorCode::RevisionConflict,
            "Control change could not be confirmed. Refresh its current value or check the original operation.",
            409,
        )
    }
}

impl AppControlsPort for Panels {
    fn enabled(&self) -> BoxFut<'_, bool> {
        let enabled = self.offered();
        Box::pin(async move { enabled })
    }

    fn offered(&self) -> bool {
        offered(&self.host.stores)
    }

    fn get(&self, authority: &CardAuthority, chat_id: &str, panel_id: &str) -> HostResult<Value> {
        let panel = self.target(authority, chat_id, panel_id)?;
        self.snapshot(authority, &panel).map(|snapshot| Value::Object(snapshot.to_object()))
    }

    fn apply<'a>(
        &'a self,
        authority: &'a CardAuthority,
        chat_id: &'a str,
        panel_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            if parse_app_control_operation(body).is_err() {
                return Err(HostError::service(
                    ErrorCode::InvalidRequest,
                    "Invalid or unsupported control operation.",
                    400,
                ));
            }
            let (this, authority, body) = (self.clone(), authority.clone(), body.clone());
            let (chat_id, panel_id, runtime) = (chat_id.to_owned(), panel_id.to_owned(), Handle::current());
            tokio::task::spawn_blocking(move || this.change(&authority, (&chat_id, &panel_id), &body, &runtime))
                .await
                .map_err(|error| HostError::msg(error.to_string()))?
        })
    }
}

#[cfg(test)]
mod tests {
    use aiden_chats::{AppendMeta, NewChat};
    use aiden_feature_settings::SettingsHost as _;
    use aiden_json::json;
    use tempfile::TempDir;

    use super::super::tests::{chat_limit, chat_with_card, run_until, test_app};
    use super::*;

    const PHONE: &[Capability] = &[
        Capability::ChatRead,
        Capability::ChatWrite,
        Capability::WorkspaceRead,
        Capability::WorkspaceManage,
        Capability::AppControlsRead,
        Capability::AppProposalsRead,
        Capability::AppControlsRespond,
    ];

    fn device(capabilities: &[Capability]) -> CardAuthority {
        CardAuthority {
            device_id: "phone".to_owned(),
            capabilities: capabilities.to_vec(),
            current: Arc::new(|| true),
            authorize: Arc::new(|_| Box::pin(async { Ok(()) })),
        }
    }

    fn without(missing: Capability) -> CardAuthority {
        device(&PHONE.iter().copied().filter(|held| *held != missing).collect::<Vec<_>>())
    }

    fn wait<T>(work: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(work)
    }

    fn status(result: HostResult<Value>) -> u16 {
        result.map_or_else(|error| error.as_service_error().status, |_| 200)
    }

    fn allow_phones(s: &mut App) {
        s.save_settings(&json!({ "remoteAppControlsEnabled": true })).unwrap();
    }

    /// Runs a phone's answer beside the window, which the commit needs.
    fn answer(s: &mut App, chat: &str, card: &aiden_app_proposals::ProposalView) -> HostResult<Value> {
        let (cards, chat, id) = (s.remote_cards(), chat.to_owned(), card.id.clone());
        let body = json!({ "decision": "approve", "digest": card.digest.as_str() });
        let phone = std::thread::spawn(move || wait(cards.proposals.respond(&device(PHONE), &chat, &id, body)));
        run_until_finished(s, &phone);
        phone.join().unwrap()
    }

    fn run_until_finished<T>(s: &mut App, work: &std::thread::JoinHandle<T>) {
        let window = s.app_proposals_service().host.window.clone();
        while !work.is_finished() {
            // A task of our own keeps the wait short when the phone needs nothing from the window.
            let (seen, passed) = std::sync::mpsc::channel();
            window.post(move |_| seen.send(()).unwrap());
            run_until(s, |_| passed.try_recv().is_ok());
        }
    }

    #[test]
    fn a_phone_approves_a_spending_card_once_the_person_allows_phones() {
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let (chat, card) = chat_with_card(&mut s);
        assert_eq!(status(wait(s.remote_cards().proposals.get(&device(PHONE), &chat, &card.id))), 403);
        assert_eq!(status(answer(&mut s, &chat, &card)), 403);
        assert_eq!(chat_limit(&s), None);

        allow_phones(&mut s);
        let shown = wait(s.remote_cards().proposals.get(&device(PHONE), &chat, &card.id)).unwrap();
        assert_eq!(shown.get("remoteSupported"), Some(&Value::Bool(true)));
        let settled = answer(&mut s, &chat, &card).unwrap();
        assert_eq!(settled.get("status").and_then(Value::as_str), Some("approved"));
        assert_eq!(chat_limit(&s), Some(12.5));
    }

    #[test]
    fn phones_are_offered_cards_only_while_both_settings_allow_it() {
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let cards = s.remote_cards();
        let watched = controls_enabled(Arc::clone(&s.services.stores));
        let check = |s: &mut App, patch: Value, expected: bool| {
            let before = s.services.progress_events.app_controls_revision();
            s.save_settings(&patch).unwrap();
            assert!(s.services.progress_events.app_controls_revision() > before, "phones read their cards again");
            assert_eq!((cards.controls.offered(), wait(watched())), (expected, expected), "{patch:?}");
        };
        check(&mut s, json!({ "appControlPolicy": "safe" }), false);
        check(&mut s, json!({ "remoteAppControlsEnabled": true }), true);
        check(&mut s, json!({ "appControlPolicy": "disabled" }), false);
        check(&mut s, json!({ "appControlPolicy": "ask" }), true);
        check(&mut s, json!({ "remoteAppControlsEnabled": false }), false);
    }

    #[test]
    fn a_web_search_card_follows_the_saved_address() {
        use aiden_web::search::registry::{CredentialMode, ProviderConfig, Selection, fresh_web_search_settings};
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let host = Arc::clone(&s.app_proposals_service().host);
        let eligible = |payload: Value| host.eligible_now(ProposalKind::SystemWebSearch, &payload);
        let (searxng, turn_on) = (json!({ "providerId": "searxng" }), json!({ "enabled": true }));
        assert!(eligible(searxng.clone()) && eligible(turn_on.clone()));
        // Firecrawl always needs an address, so its key is typed on the computer.
        assert!(!eligible(json!({ "providerId": "firecrawl" })));

        // An address saved for a provider that is not in use stops only that provider's card.
        let mut current = fresh_web_search_settings();
        let config = ProviderConfig { endpoint: Some("http://127.0.0.1:8888".to_owned()), ..Default::default() };
        current.provider_config.push(("searxng".to_owned(), config));
        crate::hosts::web_search::persist_web_search(&mut s, &current).unwrap();
        assert!(!eligible(searxng));
        assert!(eligible(turn_on.clone()) && eligible(json!({ "providerId": "brave" })));

        // Once it is in use, a phone cannot turn searching on either.
        current.selection =
            Selection::Fixed { provider_id: "searxng".to_owned(), credential_mode: CredentialMode::Endpoint };
        crate::hosts::web_search::persist_web_search(&mut s, &current).unwrap();
        assert!(!eligible(turn_on));
    }

    /// A chat whose reply shows the settings panel `topic`.
    fn chat_with_panel(s: &App, topic: &str) -> String {
        let chat = s.services.chats.create(NewChat { workspace_id: Some("default".into()), ..Default::default() });
        let chat_id = chat.unwrap().get("id").and_then(Value::as_str).unwrap().to_owned();
        let panel =
            json!({ "version": 1, "id": "panel", "topic": topic, "workspaceId": "default", "fallback": "Settings" });
        let reply = json!({ "role": "assistant", "content": "", "appPanels": [panel] });
        s.services.chats.append_message(&chat_id, &reply, AppendMeta::default()).unwrap();
        chat_id
    }

    fn row(panel: &Value, id: &str) -> Value {
        let rows = panel.get("rows").and_then(Value::as_array).unwrap();
        rows.iter().find(|row| row.get("id").and_then(Value::as_str) == Some(id)).cloned().unwrap()
    }

    #[test]
    fn a_phone_changes_a_setting_only_with_its_grants_and_from_the_chat_that_shows_it() {
        let temp = TempDir::new().unwrap();
        let mut s = test_app(&temp);
        let skills = chat_with_panel(&s, "skills");
        let panels = s.remote_cards().controls;
        assert_eq!(status(panels.get(&device(PHONE), &skills, "panel")), 403, "the person has not allowed phones");
        allow_phones(&mut s);

        let shown = panels.get(&device(PHONE), &skills, "panel").unwrap();
        assert_eq!(shown.get("target").and_then(Value::as_str), Some("Paired computer"));
        let skill = row(&shown, "skills.enabled");
        assert!(skill.get("disabledReason").is_none());
        let off = json!({
            "control": "skills.enabled", "value": false, "operationId": "op-1",
            "expectedRevision": skill.get("revision").cloned().unwrap(),
        });
        assert_eq!(status(panels.get(&device(PHONE), &skills, "other")), 404);
        assert_eq!(status(wait(panels.apply(&device(PHONE), &skills, "panel", &json!({ "control": "x" })))), 400);
        let reader = without(Capability::AppControlsRespond);
        let read_only = panels.get(&reader, &skills, "panel").unwrap();
        assert!(row(&read_only, "skills.enabled").get("disabledReason").is_some());
        assert_eq!(status(wait(panels.apply(&reader, &skills, "panel", &off))), 403);
        // The change asks for the chat again before it runs.
        let refused =
            CardAuthority { authorize: Arc::new(|_| Box::pin(async { Err(denied("no longer")) })), ..device(PHONE) };
        assert_eq!(status(wait(panels.apply(&refused, &skills, "panel", &off))), 403);
        let receipt = wait(panels.apply(&device(PHONE), &skills, "panel", &off)).unwrap();
        assert_eq!(receipt.get("status").and_then(Value::as_str), Some("applied"));
        assert_eq!(
            row(&panels.get(&reader, &skills, "panel").unwrap(), "skills.enabled").get("value"),
            Some(&false.into())
        );

        let memory = chat_with_panel(&s, "memory");
        assert_eq!(status(panels.get(&without(Capability::WorkspaceRead), &memory, "panel")), 403);
        let shown = panels.get(&without(Capability::WorkspaceManage), &memory, "panel").unwrap();
        assert!(row(&shown, "memory.enabled").get("disabledReason").is_some());
    }
}
