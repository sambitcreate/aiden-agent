//! The desktop's Agent Skills host: one registry over `~/.aiden/config.json` (configured skills),
//! the device-local workspace records and filesystem discovery, shared by the tool catalog, the
//! prompt builder, the composer `$` picker, Settings → Skills, and explicit `$skill` turns.
//!
//! Skills are switched on unless `settings.skillsEnabled` is `false`. A workspace with `No Access`
//! still lists its global skills; its workspace skills are not read (the registry passes `None` as
//! the discovery root) and are never offered to the model.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use aiden_artifacts::skill::{
    AIDEN_ARTIFACTS_SKILL_DESCRIPTION, AIDEN_ARTIFACTS_SKILL_ID, AIDEN_ARTIFACTS_SKILL_INSTRUCTIONS,
    AIDEN_ARTIFACTS_SKILL_NAME,
};
use aiden_chat_orchestration::admission::PreparedSkillInvocation;
use aiden_config::PortableConfigStores;
use aiden_design_canvas::canvas_tools::skill::{AIDEN_DESIGN_SKILL_ID, design_canvas_skills};
use aiden_hooks::skill::{
    AIDEN_HOOKS_SKILL_DESCRIPTION, AIDEN_HOOKS_SKILL_ID, AIDEN_HOOKS_SKILL_INSTRUCTIONS, AIDEN_HOOKS_SKILL_NAME,
};
use aiden_json::Value;
use aiden_protocol::{Attachment, ChatRole};
use aiden_settings_service::ConfigStore;
use aiden_settings_service::app_help::aiden_app_skill;
use aiden_shared::skill_provenance::SkillInvocationError;
use aiden_skills::{
    HostSkills, PrepareSkillInvocationForAppendInput, RegisteredSkill, ResolveFreshSkill, SkillHostSources,
    SkillRegistryCandidate, SkillSource, configured_skill_from_value, prepare_skill_invocation_for_append,
    registry_workspace_from_value, skills_enabled_from_settings,
};
use aiden_slash::catalog::SkillCatalogEntry as SlashSkillCatalogEntry;
use aiden_slash::core::SelectedSkillInvocation;

use crate::app_proposals::Window;

/// The skills that come with the app (`listBuiltin` of `skill-registry-main.ts`).
fn builtin_skills(design_mode: bool) -> Vec<SkillRegistryCandidate> {
    let skill = |id: &str, name: &str, description: &str, instructions: &str| {
        SkillRegistryCandidate::new(id, name, description, instructions, SkillSource::Builtin, true)
    };
    let app = aiden_app_skill();
    let mut skills = vec![
        skill("builtin:aiden-app", &app.name, &app.description, &app.instructions),
        skill(
            AIDEN_ARTIFACTS_SKILL_ID,
            AIDEN_ARTIFACTS_SKILL_NAME,
            AIDEN_ARTIFACTS_SKILL_DESCRIPTION,
            &AIDEN_ARTIFACTS_SKILL_INSTRUCTIONS,
        ),
        skill(
            AIDEN_HOOKS_SKILL_ID,
            AIDEN_HOOKS_SKILL_NAME,
            AIDEN_HOOKS_SKILL_DESCRIPTION,
            &AIDEN_HOOKS_SKILL_INSTRUCTIONS,
        ),
    ];
    skills.extend(
        design_canvas_skills(design_mode)
            .iter()
            .map(|design| skill(design.stable_id, design.name, design.description, &design.instructions)),
    );
    skills
}

/// The built-in skills of tools only this computer's window has: a phone never lists them.
pub const WINDOW_SKILL_IDS: [&str; 3] = [AIDEN_ARTIFACTS_SKILL_ID, AIDEN_HOOKS_SKILL_ID, AIDEN_DESIGN_SKILL_ID];

/// Constructs the desktop's shared [`HostSkills`] from its stores and launch environment.
pub fn host_skills_from_stores(
    config: &Arc<ConfigStore>,
    stores: &Arc<PortableConfigStores>,
    env: &crate::app::LaunchEnv,
) -> Option<Arc<HostSkills>> {
    let config = Arc::clone(config);
    let workspace_stores = Arc::clone(stores);
    let settings_stores = Arc::clone(stores);
    let sources = SkillHostSources::new(
        move || config.list_skills().unwrap_or_default().iter().filter_map(configured_skill_from_value).collect(),
        move |id| {
            let document = workspace_stores.local.load().ok()?;
            document
                .get("workspaces")
                .and_then(Value::as_array)?
                .iter()
                .find(|workspace| workspace.get("id").and_then(Value::as_str) == Some(id))
                .and_then(registry_workspace_from_value)
        },
        move || {
            let document = settings_stores.settings.load().ok();
            skills_enabled_from_settings(document.as_ref())
        },
    );
    let design_mode = aiden_design_core::feature_flags::design_mode_enabled(&env.env_snapshot);
    let sources = sources.with_clock(env.clock.clone());
    let sources = match env.env_snapshot.get("HOME").filter(|home| !home.is_empty()) {
        Some(home) => sources.with_home(std::path::PathBuf::from(home)),
        None => sources,
    };
    // `aidenConfigDir()`: the global `.aiden` skill root follows `AIDEN_CONFIG_DIR` with the rest
    // of the portable profile.
    let sources = sources.with_aiden_dir(stores.roots().portable.clone()).with_builtin(builtin_skills(design_mode));
    HostSkills::new(sources).ok().map(Arc::new)
}

/// The desktop's skill host, or `None` when the registry cannot be built (no invocation key).
pub fn host_skills(services: &crate::app::Services, env: &crate::app::LaunchEnv) -> Option<Arc<HostSkills>> {
    if let Some(existing) = &services.skills {
        return Some(Arc::clone(existing));
    }
    host_skills_from_stores(&services.config, &services.stores, env)
}

/// `skills:save`: `parseSkill`'s checks, then `ConfigStore::save_skill` + registry invalidation, bracketed by
/// `PortableCredentialSnapshot::mutate_and_sync` (`mutatePortableConfigAndSync`).
pub fn save_skill(app: &mut crate::app::App, skill: &Value) -> Result<Value, String> {
    let skill = aiden_config::guards::parse_skill(skill)?;
    let config = Arc::clone(&app.services.config);
    let saved = app
        .services
        .credential_snapshot
        .mutate_and_sync(|| {
            config.save_skill(&skill).map_err(|e| crate::credential_snapshot::SnapshotMutErr(e.to_string()))
        })
        .map_err(|e| e.0)?;
    if let Some(skills) = &app.services.skills {
        skills.invalidate(None);
    }
    Ok(saved)
}

/// `skills:remove` backed by `ConfigStore::remove_skill` + registry invalidation, bracketed by
/// `PortableCredentialSnapshot::mutate_and_sync` (`mutatePortableConfigAndSync`).
pub fn remove_skill(app: &mut crate::app::App, id: &str) -> Result<(), String> {
    let config = Arc::clone(&app.services.config);
    app.services
        .credential_snapshot
        .mutate_and_sync(|| {
            config.remove_skill(id).map_err(|e| crate::credential_snapshot::SnapshotMutErr(e.to_string()))
        })
        .map_err(|e| e.0)?;
    if let Some(skills) = &app.services.skills {
        skills.invalidate(None);
    }
    Ok(())
}

/// `notifyWorkspaceFilesTouched`: once tools in a workspace pause, its skills are read again and the
/// window hears that its files may have changed.
pub fn workspace_files_notifier(
    skills: Option<Arc<HostSkills>>,
    ui: crate::app::UiSender,
    timers: tokio::runtime::Handle,
) -> aiden_skills::workspace_files_touched::WorkspaceFilesTouched {
    aiden_skills::workspace_files_touched::WorkspaceFilesTouched::new(
        move |workspace_id| {
            if let Some(skills) = &skills {
                skills.invalidate(Some(workspace_id));
            }
        },
        move |workspace_id| {
            let workspace_id = workspace_id.to_owned();
            ui.try_send(crate::app::UiEvent::App(crate::app::AppEvent::WorkspaceFilesTouched { workspace_id }));
        },
        move |delay, notify| {
            timers.spawn(async move {
                tokio::time::sleep(delay).await;
                notify();
            });
        },
    )
}

/// Projects the workspace's skill catalog into `aiden_slash`'s composer entry shape. The views ask at
/// every frame, so they get what was last read, and the folders are read beside the window.
pub fn catalog_for_workspace(app: &crate::app::App, workspace_id: &str) -> Vec<SlashSkillCatalogEntry> {
    let Some(skills) = &app.services.skills else {
        return Vec::new();
    };
    let known = skills.known_catalog(workspace_id);
    if known.stale {
        let (reader, workspace_id) = (Arc::clone(skills), workspace_id.to_owned());
        let window = Window::new(app.services.ui.clone());
        let read = move || {
            // An idle window stays as it is when the folders hold what it already shows.
            if reader.read_again(&workspace_id) {
                window.post(|_| {});
            }
        };
        drop(std::thread::Builder::new().name("aiden-skills-read".into()).spawn(read));
    }
    known
        .entries
        .into_iter()
        .map(|entry| SlashSkillCatalogEntry {
            invocation_id: entry.invocation_id,
            name: entry.name,
            description: entry.description,
            source: entry.source.as_str(),
            available: entry.available,
            unavailable_reason: entry.unavailable_reason,
        })
        .collect()
}

/// Resolves the selected skill against the workspace where it was chosen (`skillWorkspaceId`),
/// while binding the prepared invocation to the chat's actual workspace (which may be a newly
/// allocated private No workspace folder or worktree, matching `chat-first-message-commit.ts:174`).
struct SelectionWorkspaceResolver {
    inner: Arc<dyn ResolveFreshSkill>,
    selection_workspace_id: String,
}

impl ResolveFreshSkill for SelectionWorkspaceResolver {
    fn resolve_fresh<'life0, 'life1, 'life2, 'async_trait>(
        &'life0 self,
        _workspace_id: &'life1 str,
        invocation_id: &'life2 str,
    ) -> Pin<Box<dyn Future<Output = Result<RegisteredSkill, SkillInvocationError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.resolve_fresh(&self.selection_workspace_id, invocation_id)
    }
}

/// Resolves and formats an explicitly selected `$skill` for the current desktop user append.
pub fn prepare_skill_for_append(
    skills: &HostSkills,
    selected: &SelectedSkillInvocation,
    chat_workspace_id: &str,
    text: &str,
    attachments: &[Attachment],
    user_message_id: &str,
) -> Result<PreparedSkillInvocation, String> {
    let selection_workspace_id =
        if selected.workspace_id.is_empty() { chat_workspace_id.to_owned() } else { selected.workspace_id.clone() };
    let resolver = SelectionWorkspaceResolver { inner: skills.resolver(), selection_workspace_id };
    let input = PrepareSkillInvocationForAppendInput {
        invocation_id: &selected.invocation.invocation_id,
        role: ChatRole::User,
        content: text,
        attachments: (!attachments.is_empty()).then_some(attachments),
        grabbed_elements: None,
        workspace_id: chat_workspace_id,
        user_message_id,
    };
    block_on_local(prepare_skill_invocation_for_append(&input, &resolver)).map_err(|e| e.message)
}

/// `commitSkillInvocationForAppend`'s preparation for a chat's first message
/// (`chat-first-message-commit.ts`): the skill resolves fresh where the person selected it and is
/// formatted for the saved message in the chat's own workspace.
pub fn prepare_skill_for_first_message(
    skills: &HostSkills,
    request: &aiden_chat_orchestration::first_message_commit::FirstMessageSkillRequest<'_>,
) -> Result<PreparedSkillInvocation, String> {
    let attachments: Vec<Attachment> = request
        .attachments
        .iter()
        .map(|value| aiden_json::from_value_ref::<Attachment>(value).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    let resolver = SelectionWorkspaceResolver {
        inner: skills.resolver(),
        selection_workspace_id: request.selection_workspace_id.to_owned(),
    };
    let input = PrepareSkillInvocationForAppendInput {
        invocation_id: request.invocation_id,
        role: ChatRole::User,
        content: request.content,
        attachments: (!attachments.is_empty()).then_some(attachments.as_slice()),
        grabbed_elements: None,
        workspace_id: request.workspace_id,
        user_message_id: request.user_message_id,
    };
    block_on_local(prepare_skill_invocation_for_append(&input, &resolver)).map_err(|e| e.message)
}

fn block_on_local<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let waker = Waker::noop();
    let mut context = Context::from_waker(waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// The prompt a prepared skill puts in front of the model. Skills may have been switched off since
/// the message was prepared, so the saved switch is read again right before it is used.
pub(crate) fn prepared_prompt_for_generation(
    stores: &PortableConfigStores,
    prepared: &PreparedSkillInvocation,
) -> Result<String, String> {
    if !skills_enabled_from_settings(stores.settings.load().ok().as_ref()) {
        return Err("Skills are disabled in Settings → Skills & Connectors → Skills.".to_owned());
    }
    Ok(prepared.formatted_prompt.clone())
}

/// `reportSkillUsed`'s props: a user skill reports only its source, a bundled one its name too.
pub(crate) fn skill_used_props(event: &aiden_skills::invocation::SkillUsedEvent) -> aiden_json::Object {
    let mut props = aiden_json::Object::new();
    props.insert("source", event.source.into());
    if let Some(skill_id) = &event.skill_id {
        props.insert("skill_id", skill_id.as_str().into());
    }
    props
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_chat_orchestration::{ChatTurnAdmission, ChatTurnAdmissionOptions};
    use aiden_slash::catalog::SkillInvocationV1;

    #[test]
    fn settings_document_drives_the_switch() {
        assert!(skills_enabled_from_settings(None));
        assert!(!skills_enabled_from_settings(Some(&aiden_json::json!({ "settings": { "skillsEnabled": false } }))));
    }

    #[test]
    fn picked_skill_reaches_first_turn_handoff_even_after_private_folder_allocation() {
        let sources = SkillHostSources::new(
            || {
                vec![aiden_skills::ConfiguredSkill {
                    id: "handoff-skill".to_owned(),
                    name: "Handoff skill".to_owned(),
                    description: "Checks handoff".to_owned(),
                    instructions: "HANDOFF_MARKER: Follow the checklist.".to_owned(),
                    enabled: true,
                }]
            },
            |id| {
                Some(aiden_skills::RegistryWorkspace {
                    id: id.to_owned(),
                    folder_path: None,
                    permission: aiden_skills::WorkspacePermission::Ask,
                    disabled_skills: Vec::new(),
                })
            },
            || true,
        );
        let skills = HostSkills::new(sources).expect("host skills");
        let catalog = skills.catalog("default").expect("catalog for selection workspace");
        let entry = catalog.iter().find(|e| e.name == "Handoff skill").expect("catalog entry");

        let selected = SelectedSkillInvocation {
            workspace_id: "default".to_owned(),
            invocation: SkillInvocationV1 {
                invocation_id: entry.invocation_id.clone(),
                display_name: entry.name.clone(),
                source: entry.source.as_str(),
            },
        };

        // Simulate allocating a fresh private folder ("ws-private-1") after picking the skill in "default".
        let prepared = prepare_skill_for_append(&skills, &selected, "ws-private-1", "Run the checklist", &[], "msg-1")
            .expect("prepared skill invocation");
        assert_eq!(prepared.workspace_id, "ws-private-1");
        assert!(prepared.formatted_prompt.contains("HANDOFF_MARKER: Follow the checklist."));
        assert!(prepared.formatted_prompt.contains("Run the checklist"));

        // Switched off after it was prepared, the skill no longer reaches the model.
        let temp = tempfile::tempdir().expect("temp dir");
        let dir = |name: &str| {
            let path = temp.path().join(name);
            std::fs::create_dir_all(&path).expect("profile dir");
            path
        };
        let roots = aiden_config::ConfigRoots { portable: dir("aiden"), user_data: dir("userData"), home: dir("home") };
        let stores = PortableConfigStores::new(roots, aiden_config::StoreHooks::default());
        assert_eq!(stores.ensure_migrated(), aiden_config::Migration::Complete);
        assert_eq!(prepared_prompt_for_generation(&stores, &prepared).as_ref(), Ok(&prepared.formatted_prompt));
        let mut patch = aiden_json::Object::new();
        patch.insert("skillsEnabled", Value::Bool(false));
        stores.patch_settings(patch).expect("settings saved");
        assert_eq!(
            prepared_prompt_for_generation(&stores, &prepared),
            Err("Skills are disabled in Settings → Skills & Connectors → Skills.".to_owned())
        );

        let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
        let lease = admission.try_begin("chat-1", "msg-1", "doc-1", false).expect("lease");
        lease.reserve_skill_preparation().expect("reserve skill");
        lease.prepare_skill_invocation(prepared).expect("prepare skill on lease");
        lease.settle_async_work(false).expect("settle async work");

        let mut handed_prompt = None;
        let ok = admission
            .handoff("chat-1", "msg-1", "doc-1", |skill, release| {
                handed_prompt = skill.map(|s| s.formatted_prompt.clone());
                release.release();
                Ok::<(), String>(())
            })
            .expect("handoff ok");
        assert!(ok);
        let prompt = handed_prompt.expect("prepared skill reaches handoff");
        assert!(prompt.contains("HANDOFF_MARKER: Follow the checklist."));
        assert!(prompt.contains("Run the checklist"));
    }
}
