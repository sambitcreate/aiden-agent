//! `create_images_studio`: the image workflows, and the run an approval pins.

use std::sync::Arc;

use aiden_approvals::coordinator::AbortSignal;
use aiden_chat_orchestration::app_tools::studio::StudioPort;
use aiden_create_images::ipc_types::{PrepareRunRequest, PrepareRunResponse};
use aiden_create_images::run_types::RunScope;
use aiden_create_images::runtime::CreateImagesServices;
use aiden_create_images::schema::WorkflowDocV1;
use aiden_json::{Object, Value, json};

use super::super::host::unless_stopped;
use super::super::pins::Pinned;
use super::super::review::ToolReviews;
use super::super::turn::AppTurn;
use super::super::window::Window;

/// How many runs or images `list_runs` answers with.
const LISTED: usize = 20;
const NOT_APPROVED: &str = "Running a Create Images Studio workflow requires explicit revision-pinned approval.";
const STOPPED: &str = "Studio action cancelled.";

/// The run a card named.
pub struct StudioPin {
    pub workflow_id: String,
    pub revision: u64,
    pub consent_id: String,
}

/// The app's image runs.
pub struct StudioRuns {
    window: Window,
}

fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn to_value(found: &impl serde::Serialize) -> Result<Value, String> {
    aiden_json::parse(&serde_json::to_string(found).map_err(message)?).map_err(message)
}

fn owner_key(chat_id: &str) -> String {
    format!("chat:{chat_id}")
}

fn workflow(services: &CreateImagesServices, id: &str) -> Result<WorkflowDocV1, String> {
    services.workflows.get(id).map_err(message)?.ok_or_else(|| format!("Workflow {id} was not found."))
}

impl StudioRuns {
    pub fn new(window: Window) -> Self {
        Self { window }
    }

    /// Runs `work` where the studio's runs live, and waits for its answer.
    fn on<T, F>(&self, work: impl FnOnce(Arc<CreateImagesServices>) -> F + Send + 'static) -> Result<T, String>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let (handle, studio) = self.window.call(|s| s.create_images.services())?;
        let (reply, answer) = std::sync::mpsc::channel();
        handle.spawn(async move {
            let done = match studio.ready().await {
                Ok(services) => work(services).await,
                Err(error) => Err(message(error)),
            };
            // The call was stopped: nobody waits.
            drop(reply.send(done));
        });
        answer.recv().map_err(|_| "Images aren’t available.".to_owned())?
    }

    /// Plans the run a card asks about, pins it to the workflow's revision for `turn`, and answers
    /// what the card says. Another action needs no plan.
    pub fn approve(
        &self,
        turn: &AppTurn,
        chat_id: &str,
        call_id: &str,
        args: &Object,
    ) -> Result<Option<String>, String> {
        if args.get("action").and_then(Value::as_str) != Some("run_workflow") {
            return Ok(None);
        }
        let id = args.get("workflowId").and_then(Value::as_str).filter(|id| !id.is_empty());
        let id = id.ok_or("Provide workflowId to run a workflow.")?.to_owned();
        let owner = owner_key(chat_id);
        let (approved, requests) = self.on(move |services| async move {
            let doc = workflow(&services, &id)?;
            let request =
                PrepareRunRequest { workflow_id: doc.id.clone(), revision: doc.revision, scope: RunScope::All };
            match services.coordinator.prepare(&owner, &request).await.map_err(message)? {
                PrepareRunResponse::Plan(plan) => {
                    let approved =
                        StudioPin { workflow_id: doc.id, revision: doc.revision, consent_id: plan.consent_id };
                    Ok((approved, plan.total_requests))
                }
                PrepareRunResponse::Issues(issues) => {
                    Err(issues.iter().map(|issue| issue.message.as_str()).collect::<Vec<_>>().join(" "))
                }
            }
        })?;
        let summary = format!(
            "Run Create Images Studio workflow \"{}\" (revision {}, {requests} provider request(s), estimated cost: \
             unknown — may incur provider charges)",
            approved.workflow_id, approved.revision
        );
        turn.studio.hold(call_id, approved);
        Ok(Some(summary))
    }
}

/// The studio, seen from one chat.
pub struct StudioChat {
    pub reviews: Arc<ToolReviews>,
    pub turn: Arc<AppTurn>,
    pub chat_id: String,
}

impl StudioPort for StudioChat {
    fn workflows(&self) -> Result<Value, String> {
        self.reviews.studio.on(|services| async move { to_value(&services.workflows.list()) })
    }

    fn workflow(&self, workflow_id: &str) -> Result<Value, String> {
        let id = workflow_id.to_owned();
        self.reviews.studio.on(move |services| async move { to_value(&workflow(&services, &id)?) })
    }

    fn runs(&self, workflow_id: Option<&str>) -> Result<Value, String> {
        let id = workflow_id.map(str::to_owned);
        self.reviews.studio.on(move |services| async move {
            match id {
                Some(id) => to_value(&services.coordinator.list_runs(&id, LISTED).map_err(message)?),
                None => to_value(&services.coordinator.generated_attempts(None, LISTED).map_err(message)?),
            }
        })
    }

    fn run(&self, workflow_id: &str, call_id: &str, signal: Option<&AbortSignal>) -> Result<Value, String> {
        let studio = &self.reviews.studio;
        let approved = match self.turn.studio.take(call_id) {
            Pinned::Work(approved) if approved.workflow_id == workflow_id => approved,
            _ => return Err(NOT_APPROVED.to_owned()),
        };
        unless_stopped(signal, STOPPED)?;
        let owner = owner_key(&self.chat_id);
        studio.on(move |services| async move {
            let doc = workflow(&services, &approved.workflow_id)?;
            if doc.revision != approved.revision {
                return Err(format!(
                    "Workflow \"{}\" changed after approval (revision {} !== approved revision {}). Ask for approval \
                     again before running.",
                    doc.id, doc.revision, approved.revision
                ));
            }
            let started = services.coordinator.start(&owner, &approved.consent_id).await.map_err(message)?;
            let run_id = started.map_err(|error| format!("Could not start image workflow: {}.", error.as_str()))?;
            Ok(json!({ "started": true, "runId": run_id, "workflowId": doc.id, "revision": doc.revision as f64 }))
        })
    }
}
