//! Disposable acceptance with the native controller owning both private host launches.
use super::*;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde::Deserialize;
use std::{
    path::Path,
    time::{Duration, Instant},
};

struct Shutdown;
impl Drop for Shutdown {
    fn drop(&mut self) {
        shutdown();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Fixture {
    profile_name: String,
    provider_id: String,
    workspace_path: String,
}

fn pump(
    rt: &mut Runtime<UiState>,
    wakes: &mpsc::Receiver<()>,
    deadline: Instant,
    ready: impl Fn(&UiState) -> bool,
) -> Result<(), String> {
    loop {
        rt.frame(0.0);
        if let Some(error) = &rt.state.error {
            return Err(format!("Managed setup chat failed: {error}"));
        }
        if let Some(error) = &rt.state.local_host.error {
            return Err(format!("Managed setup host failed: {error}"));
        }
        if let Some(error) = rt
            .state
            .onboarding
            .as_ref()
            .and_then(|p| p.snapshot.error.as_ref())
        {
            return Err(format!("Managed setup failed: {error}"));
        }
        if ready(&rt.state) && rt.state.pending_actions.is_empty() {
            return Ok(());
        }
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("Managed setup exceeded its 30-second deadline.")?;
        wakes
            .recv_timeout(remaining)
            .map_err(|_| "Managed setup did not publish its next owned state.")?;
    }
}

fn click(rt: &mut Runtime<UiState>, key: &str) -> Result<(), String> {
    rt.frame(0.3);
    rt.update(|_, tx| tx.scroll_into_view(key));
    rt.frame(0.3);
    rt.settle_all();
    rt.frame(0.0);
    let (x, y) = rt
        .find(key)
        .ok_or_else(|| format!("Missing native setup control: {key}"))?;
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    Ok(())
}

fn client() -> Result<Client, String> {
    ACTIVE
        .with(|slot| slot.borrow().as_ref().and_then(|c| c.client.clone()))
        .ok_or_else(|| "No managed HTTPS client.".to_string())
}

pub(super) fn run(path: &str) -> Result<(), String> {
    let home = std::env::var_os("HOME").ok_or("Fixture HOME is required.")?;
    let home = Path::new(&home)
        .canonicalize()
        .map_err(|_| "Fixture HOME is unavailable.")?;
    let manifest = Path::new(path)
        .canonicalize()
        .map_err(|_| "Fixture manifest is unavailable.")?;
    let data = std::fs::read(&manifest).map_err(|_| "Could not read setup fixture.")?;
    let fixture: Fixture = serde_json::from_slice(&data).map_err(|_| "Invalid setup fixture.")?;
    let workspace = Path::new(&fixture.workspace_path)
        .canonicalize()
        .map_err(|_| "Fixture workspace is unavailable.")?;
    if fixture.profile_name != "Rune setup fixture"
        || fixture.provider_id != "setup-process"
        || !manifest.starts_with(&home)
        || !workspace.starts_with(&home)
        || std::fs::read_to_string(home.join(".aiden-rune-setup-fixture"))
            .ok()
            .as_deref()
            != Some("managed-setup-fixture-v1\n")
        || std::fs::read_to_string(workspace.join(".aiden-rune-setup-project"))
            .ok()
            .as_deref()
            != Some("owned-setup-project-v1\n")
    {
        return Err(
            "Managed setup requires the isolated launcher fixture and workspace marker.".into(),
        );
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let _shutdown = Shutdown;
    let (sender, wakes) = mpsc::channel();
    let wake: Waker = Arc::new(move || {
        let _ = sender.send(());
    });
    let mut state = UiState::default();
    // Use the real app's setup hook, including its single automatic managed launch.
    setup(&mut state, wake);
    let mut rt = Runtime::new(
        state,
        crate::ui::view,
        (1200.0, 800.0),
        Env::new(false, 1.0),
    );
    rt.poll = Some(poll);
    pump(&mut rt, &wakes, deadline, |s| {
        s.onboarding.as_ref().is_some_and(|p| {
            p.snapshot.busy == OnboardingBusy::Idle && !p.snapshot.revision.is_empty()
        })
    })?;
    let initial = &rt.state.onboarding.as_ref().unwrap().snapshot;
    if initial.step != OnboardingStep::Profile
        || initial.profile_ready
        || initial.provider_ready
        || !initial.profile_name.is_empty()
    {
        return Err("Fresh setup manufactured profile/provider readiness.".into());
    }
    click(&mut rt, "onboarding-name")?;
    rt.key(KeyEvent {
        key: Key::Text(fixture.profile_name.clone()),
        mods: Mods::default(),
    });
    rt.frame(0.0);
    click(&mut rt, "onboarding-next")?;
    pump(&mut rt, &wakes, deadline, |s| {
        s.onboarding.as_ref().is_some_and(|p| {
            p.snapshot.step == OnboardingStep::Provider
                && p.snapshot.busy == OnboardingBusy::Idle
                && s.local_host
                    .providers
                    .iter()
                    .any(|provider| provider.id == "openai" && provider.supports_api_key)
        })
    })?;
    click(&mut rt, "onboarding-provider-openai")?;
    click(&mut rt, "onboarding-auth-api_key")?;
    pump(&mut rt, &wakes, deadline, |s| {
        s.auth_prompt.is_some()
            && s.auth_flow
                .as_ref()
                .is_some_and(|f| f.provider_id == "openai")
    })?;
    if !rt.state.auth_response.text.is_empty() {
        return Err("Unsubmitted sign-in unexpectedly has an answer.".into());
    }
    click(&mut rt, "cancel-local-auth")?;
    pump(&mut rt, &wakes, deadline, |s| {
        s.auth_flow.is_none()
            && s.onboarding.as_ref().is_some_and(|p| {
                p.snapshot.busy == OnboardingBusy::Idle && !p.snapshot.provider_ready
            })
    })?;
    click(
        &mut rt,
        &format!("onboarding-provider-{}", fixture.provider_id),
    )?;
    click(&mut rt, "onboarding-next")?;
    pump(&mut rt, &wakes, deadline, |s| {
        s.onboarding.as_ref().is_some_and(|p| {
            p.snapshot.step == OnboardingStep::Tour
                && p.snapshot.provider_ready
                && p.snapshot.busy == OnboardingBusy::Idle
        })
    })?;
    click(&mut rt, "onboarding-next")?;
    pump(&mut rt, &wakes, deadline, |s| s.onboarding.is_none())?;
    // Open and cancel the actual native folder dialog, then choose the owned
    // project through the same mounted controls used in the desktop app.
    click(&mut rt, "desktop-workspaces")?;
    click(&mut rt, "desktop-picker-open-folder")?;
    rt.resolve_file_dialog(None)
        .map_err(|_| "Desktop folder cancellation did not reach its native dialog.")?;
    rt.frame(0.0);
    if rt.state.local_host.operation != LocalOperation::Idle {
        return Err("Cancelling the folder picker started a workspace mutation.".into());
    }
    click(&mut rt, "desktop-workspaces")?;
    click(&mut rt, "desktop-picker-open-folder")?;
    rt.resolve_file_dialog(Some(workspace.clone()))
        .map_err(|_| "Desktop folder selection did not reach its native dialog.")?;
    rt.frame(0.0);
    pump(&mut rt, &wakes, deadline, |s| {
        !s.loading
            && s.local_host.operation == LocalOperation::Idle
            && s.selected_workspace.is_some()
    })?;
    let owned = ACTIVE
        .with(|slot| slot.borrow().as_ref().and_then(|c| c.local_host.clone()))
        .ok_or("No owned setup host.")?;
    let status = owned.request("status", serde_json::json!({}))?;
    let matching: Vec<_> = status["workspaces"]
        .as_array()
        .ok_or("Invalid private workspace catalog.")?
        .iter()
        .filter(|w| w["folderPath"].as_str() == workspace.to_str())
        .collect();
    if matching.len() != 1 {
        return Err("Added workspace does not match its exact owned folder.".into());
    }
    let workspace_id = matching[0]["id"]
        .as_str()
        .ok_or("Added workspace has no identity.")?
        .to_owned();
    pump(&mut rt, &wakes, deadline, |s| {
        s.workspaces.iter().any(|w| w.id == workspace_id)
    })?;
    pump(&mut rt, &wakes, deadline, |s| {
        !s.loading
            && s.selected_workspace.as_deref() == Some(&workspace_id)
            && s.workspaces
                .iter()
                .any(|w| w.id == workspace_id && w.path == fixture.workspace_path)
    })?;
    // Both projects have the same basename. Search their real parent path,
    // which the public Remote DTO deliberately never supplies.
    click(&mut rt, "desktop-workspaces")?;
    click(&mut rt, "desktop-workspace-search")?;
    rt.key(KeyEvent {
        key: Key::Text("chosen".into()),
        mods: Mods::default(),
    });
    rt.frame(0.0);
    if rt
        .find(&format!("desktop-workspace-{workspace_id}"))
        .is_none()
        || rt.find("desktop-workspace-workspace_existing").is_some()
    {
        return Err(
            "The mounted workspace picker could not search authoritative local paths.".into(),
        );
    }
    click(&mut rt, "desktop-close-workspaces")?;
    let model = format!("{}\0fixture", fixture.provider_id);
    if !rt.state.models.iter().any(|m| m.id == model) {
        return Err("Synthetic setup model is absent from the native catalog.".into());
    }
    rt.state.dispatch(UiAction::SelectModel(model));
    rt.frame(0.0);
    if !rt.state.chat_visible() {
        return Err("Completed setup did not open the desktop conversation shell.".into());
    }
    rt.frame(0.0);
    click(&mut rt, "new-chat")?;
    click(&mut rt, "composer-input")?;
    rt.key(KeyEvent {
        key: Key::Text("Verify managed setup".into()),
        mods: Mods::default(),
    });
    rt.frame(0.0);
    if rt.state.draft.text != "Verify managed setup" {
        return Err("The mounted desktop composer did not accept the foreground message.".into());
    }
    click(&mut rt, "send")?;
    pump(&mut rt, &wakes, deadline, |s| {
        !s.busy
            && !s.run_state_pending
            && s.messages.iter().any(|m| {
                m.role == "assistant" && m.id != "live-assistant" && m.text == "Setup complete"
            })
    })?;
    let saved = client()?
        .chat(
            rt.state
                .selected_chat
                .as_deref()
                .ok_or("No saved setup conversation.")?,
        )
        .map_err(|e| e.to_string())?;
    if saved.workspace_id != workspace_id
        || saved
            .messages
            .iter()
            .filter(|m| m.role == "user")
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>()
            != ["Verify managed setup"]
    {
        return Err(
            "The saved setup conversation does not belong to the selected owned workspace.".into(),
        );
    }
    let settings_path = host::profile()?.join("agent/aiden.json");
    let settings: Value = serde_json::from_slice(
        &std::fs::read(&settings_path).map_err(|_| "Setup settings were not saved.")?,
    )
    .map_err(|_| "Invalid saved setup settings.")?;
    if settings["profileName"] != fixture.profile_name
        || settings["onboarding"]["outcome"] != "completed"
    {
        return Err("Original profile/completion settings were not persisted.".into());
    }
    let saved_chat_id = rt
        .state
        .selected_chat
        .clone()
        .ok_or("No saved desktop chat.")?;
    let first = client()?;
    rt.state.dispatch(UiAction::StopLocalHost);
    pump(&mut rt, &wakes, deadline, |s| {
        s.local_host.phase == LocalHostPhase::Stopped
    })?;
    if first.server().is_ok() {
        return Err("First owned host survived Stop.".into());
    }
    rt.state.dispatch(UiAction::StartLocalHost);
    pump(&mut rt, &wakes, deadline, |s| {
        s.local_host.phase == LocalHostPhase::Ready
            && s.onboarding.is_none()
            && s.selected_workspace.as_deref() == Some(&workspace_id)
            && s.selected_chat.as_deref() == Some(&saved_chat_id)
            && s.workspaces
                .iter()
                .any(|w| w.id == workspace_id && w.path == fixture.workspace_path)
            && !s.loading
            && !s.run_state_pending
            && s.messages
                .iter()
                .any(|m| m.role == "assistant" && m.text == "Setup complete")
    })?;
    let second = client()?;
    rt.state.dispatch(UiAction::StopLocalHost);
    pump(&mut rt, &wakes, deadline, |s| {
        s.local_host.phase == LocalHostPhase::Stopped
    })?;
    if second.server().is_ok() {
        return Err("Relaunched owned host survived Stop.".into());
    }
    println!(
        "Verified native owned setup, cancelled unsubmitted sign-in, durable completion, workspace chat, saved reply and two stopped host launches."
    );
    Ok(())
}
