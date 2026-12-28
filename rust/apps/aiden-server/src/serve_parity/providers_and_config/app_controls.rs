//! `aiden app`: the settings in chat for a person who administers this server (`app-controls.ts` of
//! the CLI). No agent can reach them.

use aiden_core::{Clock as _, SystemClock};
use aiden_json::{Object, Value};
use aiden_settings_service::app_controls::{AppControlOperation, app_control_revision};
use aiden_settings_service::app_controls_service::{
    AppControlContext, AppControlHost, AppControlState, AppControlsService, CommitNote, StoredAppOperation,
    operations_to_value, parse_operations,
};
use aiden_web::search::registry::{WebSearchSettings, fresh_web_search_settings, normalize_web_search_settings};
use tokio::runtime::Handle;

use super::super::{aj_to_sj, sj_to_aj};
use crate::daemon_turns::{AidenCliSettings, AppControlPolicy, normalize_aiden_settings};
use crate::serve_parity::state::{JsonStore, acquire_lease};

/// `CLI_APP_CONTROLS`: what `aiden app set` can change.
const CLI_APP_CONTROLS: &[&str] = &["memory.enabled", "webSearch.enabled"];
const DESKTOP_ONLY: &str = "The Aiden server does not apply this setting. Change it in the Aiden Agent desktop app.";
const CHANGED: &str = "Settings changed. Refresh this control.";
const NOTE: &str =
    "Saved. New sessions use the change. Disabling is also checked by existing tools before further work.";

/// The stores behind the controls, read and written from a blocking thread.
struct CliHost {
    settings: JsonStore,
    web_search: JsonStore,
    ledger: JsonStore,
    runtime: Handle,
}

/// `web-search.json` as it applies. This program once wrote `enabled` alone into a file that was not
/// there yet; the rest is then what a new file has.
fn web_search_settings(file: &Value) -> Result<WebSearchSettings, String> {
    let alone = file.as_object().filter(|file| file.len() == 1).and_then(|file| file.get("enabled")?.as_bool());
    match alone {
        Some(enabled) => Ok(WebSearchSettings { enabled, ..fresh_web_search_settings() }),
        None => normalize_web_search_settings(file),
    }
}

fn state_of(settings: &AidenCliSettings, web_search: &WebSearchSettings) -> AppControlState {
    let mut out = Object::new();
    if let Some(enabled) = settings.memory_enabled {
        out.insert("memoryEnabled", enabled.into());
    }
    if let Some(enabled) = settings.skills_enabled {
        out.insert("skillsEnabled", enabled.into());
    }
    if let Some(policy) = settings.app_control_policy {
        let policy = match policy {
            AppControlPolicy::Safe => "safe",
            AppControlPolicy::Ask => "ask",
            AppControlPolicy::Disabled => "disabled",
        };
        out.insert("appControlPolicy", policy.into());
    }
    out.insert("webSearch", web_search.to_value());
    AppControlState { settings: out, ..AppControlState::default() }
}

fn require_revision(state: &AppControlState, operation: &AppControlOperation) -> Result<(), String> {
    if app_control_revision(&state.settings, None, &operation.control) == operation.expected_revision {
        Ok(())
    } else {
        Err(CHANGED.to_owned())
    }
}

/// A receipt as this program once kept it, in a form no other Aiden could read. An old change cannot
/// run again without it: its revision has passed.
fn is_old_receipt(entry: &Value) -> bool {
    entry.as_object().is_some_and(|entry| entry.len() == 2 && entry.contains_key("result"))
        && entry.get("operationId").is_some()
}

impl CliHost {
    fn settings(&self) -> Result<AidenCliSettings, String> {
        self.runtime.block_on(self.settings.load()).map(|file| normalize_aiden_settings(&sj_to_aj(&file)))
    }

    fn web_search(&self) -> Result<WebSearchSettings, String> {
        web_search_settings(&sj_to_aj(&self.runtime.block_on(self.web_search.load())?))
    }
}

impl AppControlHost for CliHost {
    fn read(&self, _workspace_id: Option<&str>) -> Result<AppControlState, String> {
        Ok(state_of(&self.settings()?, &self.web_search()?))
    }

    fn commit(
        &self,
        operation: &AppControlOperation,
        _context: &AppControlContext<'_>,
    ) -> Result<Option<CommitNote>, String> {
        let enabled = operation.value.as_bool().ok_or("Control value must be a boolean.")?;
        match operation.control.as_str() {
            "webSearch.enabled" => {
                let settings = self.settings()?;
                let change = |file: &mut serde_json::Value| {
                    let current = web_search_settings(&sj_to_aj(file))?;
                    require_revision(&state_of(&settings, &current), operation)?;
                    *file = aj_to_sj(&WebSearchSettings { enabled, ..current }.to_value());
                    Ok(())
                };
                self.runtime.block_on(self.web_search.update(change))?;
            }
            "memory.enabled" => {
                let web_search = self.web_search()?;
                let change = |file: &mut serde_json::Value| {
                    require_revision(&state_of(&normalize_aiden_settings(&sj_to_aj(file)), &web_search), operation)?;
                    let file = file.as_object_mut().ok_or("aiden.json is not a list of settings.")?;
                    file.insert("memoryEnabled".to_owned(), enabled.into());
                    Ok(())
                };
                self.runtime.block_on(self.settings.update(change))?;
            }
            _ => return Err("This control can only be changed in Aiden Agent.".to_owned()),
        }
        Ok(Some(CommitNote { effective: "next_session".to_owned(), warning: Some(NOTE.to_owned()) }))
    }

    fn load_operations(&self) -> Result<Vec<StoredAppOperation>, String> {
        let mut stored = sj_to_aj(&self.runtime.block_on(self.ledger.load())?);
        if let Some(entries) = stored.as_array_mut() {
            entries.retain(|entry| !is_old_receipt(entry));
        }
        parse_operations(&stored)
            .ok_or_else(|| format!("{} is not a list of changes this version can read.", self.ledger.path().display()))
    }

    fn save_operations(&self, operations: &[StoredAppOperation]) -> Result<(), String> {
        self.runtime.block_on(self.ledger.save(&aj_to_sj(&operations_to_value(operations))))
    }

    fn changed(&self) {}

    fn now(&self) -> i64 {
        SystemClock::new().now_ms()
    }
}

/// `createCliAppControls(agentDir)`: the shared settings service over this server's files.
#[derive(Clone)]
pub struct CliAppControls {
    service: std::sync::Arc<AppControlsService<CliHost>>,
    owner: std::path::PathBuf,
}

/// Someone at this server's own command line.
fn context(human_gesture: bool) -> AppControlContext<'static> {
    AppControlContext {
        actor: "cli",
        workspace_id: None,
        target: "This server",
        human_gesture,
        allowed_controls: Some(CLI_APP_CONTROLS),
        remote: false,
        is_current: &|| true,
        authorize: None,
    }
}

async fn beside_the_runtime<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|error| error.to_string())?
}

impl CliAppControls {
    /// The controls of the server at `agent_dir`. Call it on the runtime.
    pub fn new(agent_dir: &std::path::Path) -> Self {
        let fresh = aj_to_sj(&fresh_web_search_settings().to_value());
        let host = CliHost {
            settings: JsonStore::new(agent_dir.join("aiden.json"), serde_json::json!({})),
            web_search: JsonStore::new(agent_dir.join("web-search.json"), fresh),
            ledger: JsonStore::new(agent_dir.join("app-control-operations.json"), serde_json::json!([])),
            runtime: Handle::current(),
        };
        Self {
            service: std::sync::Arc::new(AppControlsService::new(host)),
            owner: agent_dir.join("app-controls-owner"),
        }
    }

    /// The controls of `topic` as they are now.
    ///
    /// # Errors
    /// The topic is unknown, or the settings cannot be read.
    pub async fn snapshot(&self, topic: &str) -> Result<serde_json::Value, String> {
        let (service, topic) = (std::sync::Arc::clone(&self.service), topic.to_owned());
        beside_the_runtime(move || {
            let mut snapshot = service.snapshot(&topic, &context(false))?;
            for row in snapshot.rows.iter_mut().filter(|row| !CLI_APP_CONTROLS.contains(&row.id)) {
                row.disabled_reason = Some(DESKTOP_ONLY);
            }
            Ok(aj_to_sj(&Value::Object(snapshot.to_object())))
        })
        .await
    }

    /// Runs one change, or returns what the same operation did before.
    ///
    /// # Errors
    /// Why the change was refused, or that it may not have been saved.
    pub async fn apply(&self, input: &serde_json::Value) -> Result<serde_json::Value, String> {
        let (this, input) = (self.clone(), sj_to_aj(input));
        beside_the_runtime(move || {
            let _owner = acquire_lease(&this.owner, None)?;
            this.service.apply(&input, &context(true)).map(|receipt| aj_to_sj(&receipt.to_value()))
        })
        .await
    }
}
