//! What a paired phone's chats share with the window's: the hidden folders of No workspace chats,
//! the Agent Slider, each chat's skills and its background jobs.

use std::sync::{Arc, Weak};

use aiden_chat_orchestration::background_jobs::{BackgroundJobView, BackgroundJobs, JobEndReason};
use aiden_remote_host::HostError;
use aiden_remote_host::ports::BackgroundJobsPort;
use aiden_remote_host::state::StateRegistry;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::Capability;
use aiden_remote_server::background_jobs::{BackgroundJobRegistry, RemoteBackgroundJobService};
use aiden_remote_server::catalog::RemoteModels;
use aiden_remote_server::chats::{AgentSlider, AsyncFlagLookup, BotSkillCatalogLookup, ChatSkills, NoWorkspace};
use aiden_remote_server::turn_extensions::RemoteTurnExtensions;
use aiden_skills::host::HostSkills;

use super::DesktopRemoteDeps;
use crate::app::{AppEvent, Services, UiEvent};

/// A phone's turn asks its questions on the phone (`aiden serve`'s extensions). The window shows them
/// too (`remote:approval-changed`), and they are journaled with this computer's runs.
pub(crate) fn turn_extensions(services: &Services) -> Arc<RemoteTurnExtensions> {
    let extensions = RemoteTurnExtensions::new();
    extensions.set_run_records(services.run_records.clone());
    let ui = services.ui.clone();
    extensions.set_question_listener(Arc::new(move |chat_id: &str, prompt_id: &str| {
        ui.send(UiEvent::Turns(crate::turns::Event::RemoteQuestionChanged {
            chat_id: chat_id.to_owned(),
            prompt_id: prompt_id.to_owned(),
        }));
    }));
    extensions
}

/// Whether a live device negotiated `capability`.
fn device_grant(registry: Arc<StateRegistry>, capability: Capability) -> AsyncFlagLookup {
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move { registry.device_has_capability(&device_id, capability).await }) as BoxFut<'static, bool>
    })
}

/// Whether a live device holds `capability`: an opt-in of its own, with no progress handshake.
fn device_opt_in(registry: Arc<StateRegistry>, capability: Capability) -> AsyncFlagLookup {
    Arc::new(move |device_id: &str| {
        let registry = Arc::clone(&registry);
        let device_id = device_id.to_owned();
        Box::pin(async move {
            registry.snapshot().await.is_ok_and(|document| {
                document.devices.iter().any(|device| {
                    device.id == device_id && device.revoked_at.is_none() && device.capabilities.contains(&capability)
                })
            })
        }) as BoxFut<'static, bool>
    })
}

/// `deviceSupportsContinueInNewChat` (revision 64).
pub(super) fn continue_in_new_chat(registry: Arc<StateRegistry>) -> AsyncFlagLookup {
    device_opt_in(registry, Capability::ChatContinueInNewChat)
}

/// `noWorkspace`: the sidebar lists a chat only once it knows the chat's workspace, so a hidden
/// folder made or removed here is announced like any other workspace change.
pub(super) fn no_workspace(deps: &DesktopRemoteDeps) -> NoWorkspace {
    let announce = {
        let ui = deps.ui.clone();
        move || {
            ui.try_send(UiEvent::App(AppEvent::WorkspacesChanged));
        }
    };
    let (reserving, releasing) = (Arc::clone(&deps.workspaces), Arc::clone(&deps.workspaces));
    NoWorkspace {
        target: {
            let announce = announce.clone();
            Arc::new(move |workspace_id: &str| {
                let target = reserving.reserve_no_workspace_chat(workspace_id).map_err(HostError::msg)?;
                if target.workspace_id != workspace_id {
                    announce();
                }
                Ok(target)
            })
        },
        release: Arc::new(move |workspace_id: &str| {
            if let Err(error) = releasing.release_no_workspace_after_chat(workspace_id) {
                eprintln!("aiden remote: could not release a moved chat's hidden folder: {error}");
                return Err(HostError::msg(error));
            }
            announce();
            Ok(())
        }),
    }
}

/// Revision 70: only a device that negotiated the slider keeps its turn's selection as the chat's
/// own, and only while this computer keeps a readable slider.
pub(super) fn agent_slider(registry: Arc<StateRegistry>, models: RemoteModels) -> AgentSlider {
    AgentSlider {
        device_supports: device_opt_in(registry, Capability::ChatAgentSlider),
        host_has: Some(Arc::new(move || models.has_agent_slider())),
    }
}

/// `chat-skills-v1`: the desktop registry's catalog and fresh resolver, a Bot chat's own list and
/// the device's negotiated `skills:invoke` grant.
pub(super) fn chat_skills(
    deps: &DesktopRemoteDeps,
    skills: &Arc<HostSkills>,
    registry: Arc<StateRegistry>,
) -> ChatSkills {
    let catalog = Arc::clone(skills);
    ChatSkills {
        device_supports: Some(device_grant(registry, Capability::SkillsInvoke)),
        catalog: Some(Arc::new(move |workspace_id: &str| {
            let listed = catalog.catalog_without(workspace_id, &crate::turns::skills::WINDOW_SKILL_IDS);
            Box::pin(async move { listed })
        })),
        bot_catalog: deps.bot_skills.clone(),
        resolve: Some(skills.resolver()),
        gate: Arc::clone(&deps.workspace_mutations),
    }
}

/// `botSkillCatalog`, built where the Bots are.
pub type BotSkills = Option<BotSkillCatalogLookup>;

/// The window's jobs. Weak, as a job's end reaches back to the window.
struct WindowJobs(Weak<BackgroundJobs>);

impl BackgroundJobRegistry for WindowJobs {
    fn list(&self, chat_id: &str) -> Vec<BackgroundJobView> {
        self.0.upgrade().map(|jobs| jobs.list(chat_id)).unwrap_or_default()
    }

    fn stop(&self, chat_id: &str, job_id: &str) -> Result<(), String> {
        let jobs = self.0.upgrade().ok_or("Aiden is quitting.")?;
        jobs.stop(chat_id, job_id, JobEndReason::Person).map(drop)
    }
}

/// `backgroundJobs`: listed and stopped from a phone where this computer runs them.
pub(super) fn background_jobs(deps: &DesktopRemoteDeps) -> Option<Arc<dyn BackgroundJobsPort>> {
    let service = RemoteBackgroundJobService::new(Arc::new(WindowJobs(deps.background_jobs.clone())));
    matches!(deps.platform, aiden_core::Platform::MacOs | aiden_core::Platform::Linux)
        .then(|| Arc::new(service) as Arc<dyn BackgroundJobsPort>)
}
