//! Named states for `--scene` renders and the full-screen goldens. Each scene changes only UI
//! state; nothing is written to the profile.

use aiden_feature_approvals::PendingApproval;
use aiden_protocol::ChatMessage;
use aiden_shared::tool_approval_preview::ToolApprovalPreview;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use aiden_shell::host::SidebarChat;
use aiden_shell_core::route::Route;

use crate::app::App;
use crate::turns::LiveTurn;

/// The chat the scenes open.
pub const SCENE_CHAT: &str = "scene-chat";

fn message(id: &str, role: &str, content: &str, at: f64) -> Option<ChatMessage> {
    aiden_json::from_value(aiden_json::json!({ "id": id, "role": role, "content": content, "createdAt": at })).ok()
}

/// The scenes' chat model: LM Studio's discovered `aiden-e2e-vision`.
const SCENE_PROVIDER: &str = "custom:lmstudio";
const SCENE_MODEL: &str = "aiden-e2e-vision";

/// The chat model the scenes select, listed on its provider as discovery would leave it, so the
/// composer shows the selected model rather than "Model unavailable". A fresh profile (`--scene`
/// over a throwaway `--profile-dir`) has no LM Studio provider yet; the scene lists one in memory
/// so its render matches the golden's.
fn with_model(s: &mut App) {
    let scene_provider = aiden_provider_prefs::types::Provider {
        id: SCENE_PROVIDER.to_owned(),
        kind: "openai".to_owned(),
        label: "LM Studio (local)".to_owned(),
        base_url: "http://127.0.0.1:1234/v1".to_owned(),
        deployment: Some("local".to_owned()),
        ..aiden_provider_prefs::types::Provider::default()
    };
    // Kept across reloads: the launch pi.dev pass rereads the provider list moments after launch.
    s.providers.scene_models = Some((scene_provider.clone(), vec![SCENE_MODEL.to_owned()]));
    if !s.providers.list.iter().any(|p| p.id == SCENE_PROVIDER) {
        s.providers.list.push(scene_provider);
    }
    if let Some(provider) = s.providers.list.iter_mut().find(|p| p.id == SCENE_PROVIDER)
        && !provider.models.iter().any(|m| m == SCENE_MODEL)
    {
        provider.models.push(SCENE_MODEL.to_owned());
    }
    // A scene is a still picture: it waits for the model list.
    aiden_providers::bundled_catalog::shipped_catalog();
    s.providers.models_info =
        Some(crate::providers::model_facts::model_info(&s.services.provider_services, &s.providers.list));
    s.providers.selection.provider_id = SCENE_PROVIDER.to_owned();
    s.providers.selection.model = SCENE_MODEL.to_owned();
}

fn with_chat(s: &mut App) {
    let at = 1_764_000_000_000.0;
    with_model(s);
    let workspace_id =
        s.workspaces.iter().find(|w| !w.no_workspace).map(|w| w.id.clone()).unwrap_or_else(|| "default".to_owned());
    s.sidebar.chats = vec![
        SidebarChat::new(SCENE_CHAT, &workspace_id, "Plan the launch checklist", at),
        SidebarChat::new("scene-older", &workspace_id, "Summarize the notes", at - 86_400_000.0),
    ];
    s.history = vec![Route::Home, Route::Chat { chat_id: SCENE_CHAT.to_owned() }];
    s.history_index = 1;
    s.onboarding_ui.open = false;
    s.sync();
    s.transcript.messages = [
        message("m1", "user", "Help me plan the launch checklist.", at),
        message(
            "m2",
            "assistant",
            "Here is a short checklist:\n\n1. Freeze the release branch.\n2. Run the full test suite.\n3. Write the release notes.",
            at + 1_000.0,
        ),
    ]
    .into_iter()
    .flatten()
    .collect();
    s.bump_transcript_find_rev();
    s.composer_snap.has_messages = true;
    s.composer_snap.ready = true;
}

fn first_launch(s: &mut App) {
    s.onboarding_ui.open = true;
    s.onboarding_ui.state_ready = true;
}

/// Onboarding's second step ("Connect AI"), after the profile step `first-launch` shows.
fn onboarding(s: &mut App) {
    first_launch(s);
    s.onboarding_ui.index = 1;
}

fn chat_history(s: &mut App) {
    with_chat(s);
}

/// The streamed reply so far. It ends on a block boundary so the reveal gate shows it at once
/// (a partial block waits for `STREAMING_REVEAL_MAX_WAIT_MS`, past the golden's settle).
pub const SCENE_STREAMED_TEXT: &str = "Next, check the release notes.\n\n";

fn streaming(s: &mut App) {
    with_chat(s);
    let at = 1_764_000_000_000.0;
    if let Some(follow_up) = message("m3", "user", "What should we check next?", at + 2_000.0) {
        s.transcript.messages.push(follow_up);
    }
    s.turns.live.insert(
        SCENE_CHAT.to_owned(),
        LiveTurn {
            chat_id: SCENE_CHAT.to_owned(),
            stream_id: Some("scene-stream".to_owned()),
            text: SCENE_STREAMED_TEXT.to_owned(),
            received: true,
            last_text_delta_at: Some(s.now() as f64),
            ..LiveTurn::default()
        },
    );
    s.transcript.streaming_text = Some(SCENE_STREAMED_TEXT.to_owned());
    s.bump_transcript_find_rev();
    s.composer_snap.is_generating = true;
}

fn approval_pending(s: &mut App) {
    streaming(s);
    let mut pending = PendingApproval::new("scene-approval", "run_command", "Run npm test");
    pending.preview = Some(ToolApprovalPreview::Command { command: "npm test".into() });
    pending.scopes = vec![ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Workspace];
    s.approvals.present(pending, 1);
}

fn workspace_picker(s: &mut App) {
    with_model(s);
    s.onboarding_ui.open = false;
    // Matches `seededUuids: true` in `rust/parity/fixtures/desktop/stories/workspace-picker.json`
    // so the composer placeholder (a hash of the draft chat id) stays deterministic.
    s.draft_id = "00000000-0000-4000-8000-000000000001".to_owned();
    s.composer.picker.open = true;
}

fn settings_appearance(s: &mut App) {
    s.onboarding_ui.open = false;
    s.history = vec![Route::Home, Route::Settings { section: Some("appearance".to_owned()) }];
    s.history_index = 1;
    s.settings_ui.section = aiden_settings_core::SettingsSection::Appearance;
}

/// The `inline-visuals.spec.ts` reply: a native visual (the e2e's plan options markup) and an
/// HTML visual drawn inline under the assistant's text.
fn inline_visuals(s: &mut App) {
    const MARKUP: &str = r#"<Visual title="Plan options" state={{plan: "team"}}>
  <Tabs bind="plan" label="Plan" options={[{value:"solo",label:"Solo"},{value:"team",label:"Team"}]} />
  <If test={$plan == "solo"}><Stat label="Price" value={12} format="currency" /></If>
  <If test={$plan == "team"}><Stat label="Price" value={60} format="currency" /></If>
  <Button variant="accent" action={sendPrompt("Start the " + $plan + " plan")}>Choose plan</Button>
</Visual>"#;
    with_chat(s);
    let compiled = aiden_genui_core::aiden_ui::compile::compile_aum(MARKUP, Default::default());
    let (Some(tree), Some(state)) = (compiled.tree, compiled.state) else { return };
    let Ok(tree) = aiden_json::to_value(&tree) else { return };
    let Ok(state) = aiden_json::to_value(&state) else { return };
    if let Ok(reply) = aiden_json::from_value::<ChatMessage>(aiden_json::json!({
        "id": "m3",
        "role": "assistant",
        "content": "Here are your plan options and weekly total.",
        "createdAt": 1_764_000_002_000.0,
        "uiVisuals": [{
            "version": 1, "kind": "ui", "id": "ui-plan", "title": "Plan options", "catalogVersion": 1,
            "tree": tree, "state": state, "fallbackText": compiled.fallback_text
        }],
        "htmlArtifacts": [{
            "version": 1, "kind": "html", "id": "html-weekly", "title": "Weekly total",
            "mimeType": "text/html", "size": 96, "mediaId": "media-weekly"
        }]
    })) {
        s.transcript.messages.push(reply);
        s.bump_transcript_find_rev();
    }
    inline_visual_media(s);
}

/// A second reply in the `inline-visuals` scene: the native catalog's drawn parts (bar and line
/// charts, a sparkline, a heatmap, an attachment picture and restricted Markdown), for review
/// shots against React's `chart.tsx` and `components.tsx`.
fn inline_visual_media(s: &mut App) {
    use base64::Engine as _;
    const MARKUP: &str = r#"<Visual title="Signups review">
  <Chart kind="bar" data={$data.regions} x="region" series={[{key:"q2",label:"Q2"},{key:"q3",label:"Q3"}]} label="Signups by region" />
  <Chart kind="line" data={$data.weeks} x="week" y="users" height={180} label="Users per week" />
  <Row gap={4}><Sparkline values={[3,5,4,8,9,12]} label="Signups" /><Chart kind="donut" data={$data.plans} x="plan" y="seats" height={160} label="Seats by plan" /></Row>
  <Heatmap rows={$data.activity} x="day" y="hour" value="count" label="Activity" />
  <Image attachment="scene-photo" alt="Signup funnel screenshot" />
  <Markdown>**Notes.** Signups rose in *every* region. See [the full report](https://example.com/report) or [the old one](http://example.com/old).</Markdown>
  <Data name="data">{
    "regions": [{"region":"AMER","q2":2400,"q3":3100},{"region":"EMEA","q2":1800,"q3":2400},{"region":"APAC","q2":900,"q3":1430}],
    "weeks": [{"week":"W1","users":120},{"week":"W2","users":180},{"week":"W3","users":160},{"week":"W4","users":240},{"week":"W5","users":310}],
    "plans": [{"plan":"Solo","seats":40},{"plan":"Team","seats":95},{"plan":"Enterprise","seats":60}],
    "activity": ACTIVITY
  }</Data>
</Visual>"#;
    // Three days by 24 hours of counts for the heatmap.
    let activity: Vec<String> = ["Mon", "Tue", "Wed"]
        .iter()
        .enumerate()
        .flat_map(|(d, day)| {
            (0..24).map(move |h| format!(r#"{{"day":"{h}","hour":"{day}","count":{}}}"#, (h * 7 + d * 5) % 11))
        })
        .collect();
    let markup = MARKUP.replace("ACTIVITY", &format!("[{}]", activity.join(",")));
    let compiled = aiden_genui_core::aiden_ui::compile::compile_aum(&markup, Default::default());
    let Some(tree) = compiled.tree else { return };
    let Ok(tree) = aiden_json::to_value(&tree) else { return };
    let picture = image::RgbaImage::from_fn(96, 64, |x, y| {
        let (x, y) = (x as f32 / 96.0, y as f32 / 64.0);
        image::Rgba([(30.0 + 150.0 * x) as u8, (136.0 + 60.0 * y) as u8, (199.0 - 80.0 * x) as u8, 255])
    });
    let mut png = Vec::new();
    if picture.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).is_err() {
        return;
    }
    let data = base64::engine::general_purpose::STANDARD.encode(&png);
    if let Ok(reply) = aiden_json::from_value::<ChatMessage>(aiden_json::json!({
        "id": "m4",
        "role": "assistant",
        "content": "Here is the signups review.",
        "createdAt": 1_764_000_003_000.0,
        "attachments": [{
            "id": "scene-photo", "name": "funnel.png", "mimeType": "image/png", "kind": "image",
            "size": png.len() as f64, "data": data
        }],
        "uiVisuals": [{
            "version": 1, "kind": "ui", "id": "ui-signups", "title": "Signups review", "catalogVersion": 1,
            "tree": tree, "dataJson": compiled.data_json, "fallbackText": compiled.fallback_text
        }]
    })) {
        s.transcript.messages.push(reply);
        s.bump_transcript_find_rev();
    }
}

/// A scene: seeds the app's state before the first frame.
pub type Scene = fn(&mut App);

/// Every scene.
pub const SCENES: &[(&str, Scene)] = &[
    ("first-launch", first_launch),
    ("chat-history", chat_history),
    ("streaming", streaming),
    ("approval-pending", approval_pending),
    ("workspace-picker", workspace_picker),
    ("settings-appearance", settings_appearance),
    ("onboarding", onboarding),
    ("inline-visuals", inline_visuals),
];

#[cfg(test)]
mod tests {
    use aiden_core::{EnvSnapshot, Platform};
    use tempfile::TempDir;

    use super::{SCENE_MODEL, SCENE_PROVIDER, SCENES};
    use crate::app::App;
    use crate::launch::{bootstrap, launch_env, test_profile};

    /// A `--scene` render's chat model stays listed when the launch pi.dev pass rereads the
    /// provider list, so the composer keeps the scene's model instead of "Model unavailable".
    #[test]
    fn chat_scenes_keep_their_model_across_a_provider_reload() {
        let temp = TempDir::new().unwrap();
        let paths = test_profile(temp.path());
        std::fs::create_dir_all(paths.user_data.join("chats")).unwrap();
        bootstrap(&paths).unwrap();
        let env = launch_env(&EnvSnapshot::default(), Platform::MacOs, (1280.0, 800.0));
        let mut app = App::new(paths, env);
        let scene = SCENES.iter().find(|(name, _)| *name == "chat-history").map(|(_, scene)| *scene).unwrap();
        scene(&mut app);
        app.reload_providers();
        let listed =
            app.providers.list.iter().any(|p| p.id == SCENE_PROVIDER && p.models.iter().any(|m| m == SCENE_MODEL));
        assert!(listed, "the scene's model is still listed after a reload");
        assert_eq!(app.providers.selection.provider_id, SCENE_PROVIDER);
        assert_eq!(app.providers.selection.model, SCENE_MODEL);
        let (all, _) = aiden_feature_models::list::model_entries(&app);
        let info = aiden_feature_models::popover::trigger_info(&all, &all, SCENE_PROVIDER, SCENE_MODEL, None, false);
        assert_ne!(info.label, "Model unavailable");
    }
}
